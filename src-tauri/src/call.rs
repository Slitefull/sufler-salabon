//! A live call: sound goes to speech recognition, finished phrases go to Claude,
//! and everything that happens is reported to the window.

use std::{
    convert::Infallible,
    sync::{Arc, Mutex},
    time::Duration,
};

use serde::Serialize;
use tokio::{
    task::JoinSet,
    time::{Instant, MissedTickBehavior, interval},
};

use crate::{
    audio::{SAMPLE_RATE, Sound, Source, append_pcm, peak},
    claude::{Prompter, Turn},
    material::Lesson,
    soniox::{self, Heard, Stream, Transcript},
};

#[cfg(test)]
mod tests;

const TICK: Duration = Duration::from_millis(100);
/// The size of one tick in 16-bit samples.
const TICK_BYTES: usize = SAMPLE_RATE as usize / 10 * 2;
/// The pause after the first failure. It gets longer with each one, up to `MAX_FAILURES`.
const RETRY_AFTER: Duration = Duration::from_secs(1);
/// A call that never worked ends after this many. One that did goes on until the user ends it.
const MAX_FAILURES: u32 = 5;
/// A connection that lasted this long was a working one.
const WORKED: Duration = Duration::from_secs(15);

#[derive(Serialize, Clone, Debug, PartialEq)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum Event {
    Listening,
    /// How loud the call is, from 0 to 1.
    Level {
        value: f32,
    },
    /// Something the other person said. It changes until `done`.
    Heard {
        id: u32,
        text: String,
        done: bool,
    },
    /// The answer to phrase `id`. It grows until `done`.
    Answer {
        id: u32,
        text: String,
        done: bool,
    },
    /// Phrase `id` needs no answer.
    NoAnswer {
        id: u32,
    },
    AnswerFailed {
        id: u32,
        reason: String,
    },
    Reconnecting {
        reason: String,
    },
    /// The computer's sound can't be heard for now.
    NoSound {
        reason: String,
    },
    Stopped {
        reason: String,
    },
}

pub trait Report: Fn(Event) + Clone + Send + Sync + 'static {}
impl<T: Fn(Event) + Clone + Send + Sync + 'static> Report for T {}

pub struct Call<R> {
    pub soniox_url: String,
    pub soniox_key: String,
    pub lesson: Lesson,
    pub prompter: Arc<Prompter>,
    pub report: R,
}

impl<R: Report> Call<R> {
    /// Runs until something fails for good. To end the call, drop the future.
    pub async fn run(self, source: Source) {
        let warm_up = self.prompter.warm_up();
        let reason = tokio::select! {
            reason = self.listen(source) => reason,
            Err(reason) = warm_up => reason,
        };
        (self.report)(Event::Stopped { reason });
    }

    /// Keeps a stream of speech going and returns why that is no longer possible.
    async fn listen(&self, mut source: Source) -> String {
        let mut dialogue = Dialogue {
            transcript: Transcript::default(),
            turns: Arc::default(),
            answers: JoinSet::new(),
        };
        let mut worked = false;
        let mut failures = 0;
        loop {
            let started = Instant::now();
            let Err(error) = self.exchange(&mut source, &mut dialogue).await;
            let lasted = started.elapsed() > WORKED;
            let reason = match error {
                soniox::Error::Fatal(reason) => return reason,
                soniox::Error::Refused(reason) if !lasted => return reason,
                soniox::Error::Refused(reason) | soniox::Error::Lost(reason) => reason,
            };
            if lasted {
                worked = true;
                failures = 0;
            }
            failures += 1;
            if failures == MAX_FAILURES && !worked {
                return reason;
            }
            if let Some(heard) = dialogue.transcript.cut_off() {
                self.hear(&mut dialogue, heard);
            }
            (self.report)(Event::Reconnecting { reason });
            tokio::time::sleep(RETRY_AFTER * failures.min(MAX_FAILURES)).await;
        }
    }

    /// One stream of speech. Returns when it is lost.
    async fn exchange(
        &self,
        source: &mut Source,
        dialogue: &mut Dialogue,
    ) -> Result<Infallible, soniox::Error> {
        // What was played without a connection is too old by now.
        while source.sound.try_recv().is_ok() {}
        let mut speech = Stream::open(
            &self.soniox_url,
            &self.soniox_key,
            SAMPLE_RATE,
            Some(&self.lesson),
        )
        .await?;
        (self.report)(Event::Listening);

        let mut pcm = Vec::new();
        let mut level = 0.0_f32;
        let mut quiet_ticks = 0;
        let mut tick = interval(TICK);
        tick.set_missed_tick_behavior(MissedTickBehavior::Skip);

        loop {
            let step = tokio::select! {
                sound = source.sound.recv() => {
                    match sound {
                        Some(Sound::Samples(samples)) => {
                            level = level.max(peak(&samples));
                            append_pcm(&mut pcm, &samples);
                        }
                        // The stream goes on with silence, which ends the phrase that was heard.
                        Some(Sound::Failed(reason)) => (self.report)(Event::NoSound { reason }),
                        Some(Sound::Restored) => (self.report)(Event::Listening),
                        None => return Err(soniox::Error::Fatal("Звук перестав надходити.".into())),
                    }
                    Ok(())
                }
                response = speech.next() => response.map(|response| {
                    for heard in dialogue.transcript.feed(response) {
                        self.hear(dialogue, heard);
                    }
                }),
                _ = tick.tick() => {
                    (self.report)(Event::Level { value: std::mem::take(&mut level) });
                    // The system sends nothing while nothing plays, but the end of a phrase
                    // is only noticed if silence arrives.
                    quiet_ticks = if pcm.is_empty() { quiet_ticks + 1 } else { 0 };
                    if quiet_ticks >= 2 {
                        pcm.extend_from_slice(&[0; TICK_BYTES]);
                    }
                    match speech.check().await {
                        Ok(()) if !pcm.is_empty() => {
                            speech.send_audio(&std::mem::take(&mut pcm)).await
                        }
                        checked => checked,
                    }
                }
                Some(_) = dialogue.answers.join_next() => Ok(()),
            };
            match step {
                // Meanwhile the sound waits in the source.
                Err(soniox::Error::Lost(reason)) if speech.can_resume() => {
                    (self.report)(Event::Reconnecting { reason });
                    speech.resume().await?;
                    (self.report)(Event::Listening);
                }
                step => step?,
            }
        }
    }

    fn hear(&self, dialogue: &mut Dialogue, heard: Heard) {
        (self.report)(Event::Heard {
            id: heard.id,
            text: heard.text.clone(),
            done: heard.done,
        });
        if heard.done {
            self.answer(dialogue, heard.id, heard.text);
        }
    }

    /// Answers in the background, so that listening goes on.
    fn answer(&self, dialogue: &mut Dialogue, id: u32, heard: String) {
        let turns = dialogue.turns.clone();
        turns.lock().unwrap().push(Turn {
            id,
            heard,
            answer: None,
        });
        let so_far = turns.lock().unwrap().clone();
        let prompter = self.prompter.clone();
        let report = self.report.clone();
        dialogue.answers.spawn(async move {
            let show = |text: &str| {
                report(Event::Answer {
                    id,
                    text: text.to_string(),
                    done: false,
                });
            };
            let result = prompter.answer(&so_far, show).await;
            report(match result {
                Ok(Some(text)) => {
                    if let Some(turn) = turns.lock().unwrap().iter_mut().find(|t| t.id == id) {
                        turn.answer = Some(text.clone());
                    }
                    Event::Answer {
                        id,
                        text,
                        done: true,
                    }
                }
                Ok(None) => Event::NoAnswer { id },
                Err(reason) => Event::AnswerFailed { id, reason },
            });
        });
    }
}

/// What has to survive a reconnection.
struct Dialogue {
    transcript: Transcript,
    turns: Arc<Mutex<Vec<Turn>>>,
    /// Unfinished answers stop when this is dropped.
    answers: JoinSet<()>,
}
