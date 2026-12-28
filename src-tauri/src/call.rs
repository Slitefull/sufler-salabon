//! A live call: sound goes to speech recognition, finished phrases go to Claude,
//! and everything that happens is reported to the window.

use std::{
    sync::{Arc, Mutex},
    time::Duration,
};

use serde::Serialize;
use tokio::{
    task::JoinSet,
    time::{Instant, MissedTickBehavior, interval},
};

use crate::{
    audio::{Sound, Source, append_pcm, peak},
    claude::{Prompter, Turn},
    material::Lesson,
    soniox::{self, Stream, Transcript},
};

const TICK: Duration = Duration::from_millis(100);
const RETRY_AFTER: Duration = Duration::from_secs(1);
const MAX_FAILURES: u32 = 5;
/// A connection that lasted this long was a working one.
const WORKED: Duration = Duration::from_secs(30);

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
    pub async fn run(self, open: impl Fn() -> Result<Source, String> + Clone + Send + 'static) {
        let warm_up = self.prompter.warm_up();
        let reason = tokio::select! {
            reason = self.listen(open) => reason,
            Err(reason) = warm_up => reason,
        };
        (self.report)(Event::Stopped { reason });
    }

    /// Keeps a session going and returns why that is no longer possible.
    async fn listen(
        &self,
        open: impl Fn() -> Result<Source, String> + Clone + Send + 'static,
    ) -> String {
        let mut dialogue = Dialogue {
            transcript: Transcript::default(),
            turns: Arc::default(),
            answers: JoinSet::new(),
        };
        let mut failures = 0;
        loop {
            let started = Instant::now();
            let reason = match self.session(open.clone(), &mut dialogue).await {
                soniox::Error::Fatal(reason) => return reason,
                soniox::Error::Lost(reason) => reason,
            };
            if started.elapsed() > WORKED {
                failures = 0;
            }
            failures += 1;
            if failures == MAX_FAILURES {
                return reason;
            }
            (self.report)(Event::Reconnecting { reason });
            tokio::time::sleep(RETRY_AFTER).await;
        }
    }

    /// One sound stream with one connection. Returns when either breaks.
    async fn session(
        &self,
        open: impl Fn() -> Result<Source, String> + Send + 'static,
        dialogue: &mut Dialogue,
    ) -> soniox::Error {
        match self.exchange(open, dialogue).await {
            Ok(never) => match never {},
            Err(error) => error,
        }
    }

    async fn exchange(
        &self,
        open: impl Fn() -> Result<Source, String> + Send + 'static,
        dialogue: &mut Dialogue,
    ) -> Result<std::convert::Infallible, soniox::Error> {
        let mut source = tokio::task::spawn_blocking(open)
            .await
            .map_err(|e| soniox::Error::Fatal(e.to_string()))?
            .map_err(soniox::Error::Lost)?;
        let mut speech = Stream::open(
            &self.soniox_url,
            &self.soniox_key,
            source.sample_rate,
            Some(&self.lesson),
        )
        .await?;
        (self.report)(Event::Listening);

        let silence = vec![0; silence_bytes(source.sample_rate)];
        let mut pcm = Vec::new();
        let mut level = 0.0_f32;
        let mut quiet_ticks = 0;
        let mut tick = interval(TICK);
        tick.set_missed_tick_behavior(MissedTickBehavior::Skip);

        loop {
            let step = tokio::select! {
                sound = source.sound.recv() => match sound {
                    Some(Sound::Samples(samples)) => {
                        level = level.max(peak(&samples));
                        append_pcm(&mut pcm, &samples);
                        Ok(())
                    }
                    Some(Sound::Failed(reason)) => return Err(soniox::Error::Lost(reason)),
                    None => return Err(soniox::Error::Lost("Звук перестав надходити.".into())),
                },
                response = speech.next() => response.map(|response| {
                    for heard in dialogue.transcript.feed(response) {
                        (self.report)(Event::Heard {
                            id: heard.id,
                            text: heard.text.clone(),
                            done: heard.done,
                        });
                        if heard.done {
                            self.answer(dialogue, heard.id, heard.text);
                        }
                    }
                }),
                _ = tick.tick() => {
                    (self.report)(Event::Level { value: std::mem::take(&mut level) });
                    // The system sends nothing while nothing plays, but the end of a phrase
                    // is only noticed if silence arrives.
                    quiet_ticks = if pcm.is_empty() { quiet_ticks + 1 } else { 0 };
                    if quiet_ticks >= 2 {
                        pcm.extend_from_slice(&silence);
                    }
                    match speech.check().await {
                        Ok(()) if !pcm.is_empty() => {
                            speech.send_audio(std::mem::take(&mut pcm)).await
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

/// The size of one tick of silence in 16-bit samples.
fn silence_bytes(sample_rate: u32) -> usize {
    (f64::from(sample_rate) * TICK.as_secs_f64()) as usize * 2
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc;

    use anthropic::{
        transport::mock::MockHttpClient,
        types::{messages::Message as Reply, shared::ErrorType},
    };
    use futures_util::{SinkExt, StreamExt};
    use serde_json::{Value, json};
    use tokio::{
        net::{TcpListener, TcpStream},
        sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel},
        time::timeout,
    };
    use tokio_tungstenite::{
        WebSocketStream,
        tungstenite::{
            Message,
            handshake::server::{Request, Response},
        },
    };

    use super::*;
    use crate::claude::tests::material;

    /// Stands in for Soniox on this computer.
    struct Server(TcpListener);

    impl Server {
        async fn start() -> (Self, String) {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let url = format!("ws://{}", listener.local_addr().unwrap());
            (Self(listener), url)
        }

        /// Accepts a connection and returns it with its key and first message.
        async fn accept(&self) -> (WebSocketStream<TcpStream>, String, Value) {
            let (stream, _) = self.0.accept().await.unwrap();
            let mut key = String::new();
            let mut socket = tokio_tungstenite::accept_hdr_async(
                stream,
                |request: &Request, reply: Response| {
                    key = request.headers()["authorization"].to_str().unwrap().into();
                    Ok(reply)
                },
            )
            .await
            .unwrap();
            let first = socket.next().await.unwrap().unwrap().into_text().unwrap();
            (socket, key, serde_json::from_str(&first).unwrap())
        }
    }

    async fn say(socket: &mut WebSocketStream<TcpStream>, tokens: &[(&str, bool)]) {
        let tokens: Vec<_> = tokens
            .iter()
            .map(|(text, is_final)| json!({ "text": text, "is_final": is_final }))
            .collect();
        let message = json!({ "tokens": tokens }).to_string();
        socket.send(Message::text(message)).await.unwrap();
    }

    fn call(url: String, mock: &MockHttpClient) -> (Call<impl Report>, UnboundedReceiver<Event>) {
        let (sender, events) = unbounded_channel();
        let material = material();
        let call = Call {
            soniox_url: url,
            soniox_key: "secret".into(),
            lesson: material.learned.clone().unwrap().lesson,
            prompter: Arc::new(Prompter::new([mock.client(), mock.client()], &material)),
            report: move |event| {
                let _ = sender.send(event);
            },
        };
        (call, events)
    }

    type Player = Arc<Mutex<Option<UnboundedSender<Sound>>>>;

    /// A sound source that plays what the test sends.
    fn source() -> (
        impl Fn() -> Result<Source, String> + Clone + Send + 'static,
        Player,
    ) {
        let player = Arc::new(Mutex::new(None));
        let open = {
            let player = player.clone();
            move || {
                let (sender, sound) = unbounded_channel();
                *player.lock().unwrap() = Some(sender);
                Ok(Source {
                    sample_rate: 16_000,
                    sound,
                    _open: mpsc::channel().0,
                })
            }
        };
        (open, player)
    }

    async fn next_event(events: &mut UnboundedReceiver<Event>) -> Event {
        loop {
            let event = timeout(Duration::from_secs(5), events.recv())
                .await
                .expect("an event in time")
                .expect("the call is running");
            if !matches!(event, Event::Level { .. }) {
                return event;
            }
        }
    }

    fn heard(id: u32, text: &str, done: bool) -> Event {
        Event::Heard {
            id,
            text: text.into(),
            done,
        }
    }

    #[tokio::test]
    async fn a_question_gets_its_prepared_answer() {
        let (server, url) = Server::start().await;
        let mock = MockHttpClient::new();
        mock.push_message(Reply::mock(""));
        mock.push_message_stream(Reply::mock("#0"));
        mock.push_message_stream(Reply::mock("# Що таке попит?"));
        let (call, mut events) = call(url, &mock);
        let (open, player) = source();
        let running = tokio::spawn(call.run(open));

        let (mut socket, key, start) = server.accept().await;
        assert_eq!(key, "Bearer secret");
        assert_eq!(start["sample_rate"], 16_000);
        assert_eq!(start["context"]["terms"], json!(["еластичність"]));
        assert_eq!(next_event(&mut events).await, Event::Listening);

        // Sound arrives as 16-bit samples, and silence is filled in when nothing plays.
        let samples = Sound::Samples(vec![1.0; 1_600]);
        let sent = player.lock().unwrap().as_ref().unwrap().send(samples);
        assert!(sent.is_ok());
        let loud = [0xff, 0x7f].repeat(1_600);
        let mut frames = Vec::new();
        while frames.len() < 4 {
            if let Message::Binary(frame) = socket.next().await.unwrap().unwrap() {
                frames.push(frame.to_vec());
            }
        }
        assert!(frames.contains(&loud));
        assert_eq!(frames.last().unwrap(), &vec![0; 3_200]);

        say(&mut socket, &[("Привіт", true), ("<end>", true)]).await;
        assert_eq!(next_event(&mut events).await, heard(0, "Привіт", true));
        assert_eq!(next_event(&mut events).await, Event::NoAnswer { id: 0 });

        say(&mut socket, &[("Що таке", false)]).await;
        assert_eq!(next_event(&mut events).await, heard(1, "Що таке", false));
        say(&mut socket, &[("Що таке попит?", true), ("<end>", true)]).await;
        assert_eq!(
            next_event(&mut events).await,
            heard(1, "Що таке попит?", true)
        );
        assert_eq!(
            next_event(&mut events).await,
            Event::Answer {
                id: 1,
                text: "Що таке попит? Ось відповідь.\n- Перше\n- Друге\n@ Лекція, с. 1".into(),
                done: true
            }
        );

        running.abort();
        let closed = timeout(Duration::from_secs(5), async {
            while let Some(Ok(_)) = socket.next().await {}
        });
        closed.await.expect("ending the call closes the connection");
        assert!(player.lock().unwrap().as_ref().unwrap().is_closed());
    }

    #[tokio::test]
    async fn a_lost_connection_is_opened_again() {
        let (server, url) = Server::start().await;
        let mock = MockHttpClient::new();
        mock.push_message(Reply::mock(""));
        mock.push_message_stream(Reply::mock("#0"));
        let (call, mut events) = call(url, &mock);
        let running = tokio::spawn(call.run(source().0));

        let (socket, _, _) = server.accept().await;
        assert_eq!(next_event(&mut events).await, Event::Listening);
        drop(socket);
        assert!(matches!(
            next_event(&mut events).await,
            Event::Reconnecting { .. }
        ));

        let (mut socket, _, _) = server.accept().await;
        assert_eq!(next_event(&mut events).await, Event::Listening);
        say(&mut socket, &[("Далі", true), ("<end>", true)]).await;
        assert_eq!(next_event(&mut events).await, heard(0, "Далі", true));
        running.abort();
    }

    #[tokio::test]
    async fn a_question_survives_a_dropped_connection() {
        let (server, url) = Server::start().await;
        let mock = MockHttpClient::new();
        mock.push_message(Reply::mock(""));
        mock.push_message_stream(Reply::mock("#0"));
        let (call, mut events) = call(url.clone(), &mock);
        let running = tokio::spawn(call.run(source().0));

        let (mut socket, _, _) = server.accept().await;
        assert_eq!(next_event(&mut events).await, Event::Listening);
        let offer = json!({ "type": "reconnect", "reconnect_token": "t", "reconnect_url": url });
        let offer = Message::text(offer.to_string());
        socket.send(offer).await.unwrap();
        say(&mut socket, &[("Що таке", true)]).await;
        assert_eq!(next_event(&mut events).await, heard(0, "Що таке", false));
        drop(socket);
        assert!(matches!(
            next_event(&mut events).await,
            Event::Reconnecting { .. }
        ));

        let (mut socket, key, first) = server.accept().await;
        assert_eq!(key, "Bearer secret");
        assert_eq!(first["type"], "reconnect");
        let taken = json!({ "type": "reconnected", "reconnect_token": "u", "last_request": 0 });
        let taken = Message::text(taken.to_string());
        socket.send(taken).await.unwrap();
        assert_eq!(next_event(&mut events).await, Event::Listening);
        say(&mut socket, &[(" попит?", true), ("<end>", true)]).await;
        assert_eq!(
            next_event(&mut events).await,
            heard(0, "Що таке попит?", true)
        );
        running.abort();
    }

    #[tokio::test]
    async fn a_rejected_key_ends_the_call() {
        let (server, url) = Server::start().await;
        let mock = MockHttpClient::new();
        mock.push_message(Reply::mock(""));
        let (call, mut events) = call(url, &mock);
        tokio::spawn(call.run(source().0));

        let (mut socket, _, _) = server.accept().await;
        assert_eq!(next_event(&mut events).await, Event::Listening);
        let error = json!({ "error_code": 401, "error_message": "bad key" }).to_string();
        socket.send(Message::text(error)).await.unwrap();
        assert_eq!(
            next_event(&mut events).await,
            Event::Stopped {
                reason: "Soniox не приймає цей ключ.".into()
            }
        );
    }

    #[tokio::test]
    async fn a_call_without_answers_ends_at_once() {
        let (_server, url) = Server::start().await;
        let mock = MockHttpClient::new();
        mock.push_api_error(401, ErrorType::Authentication, "invalid x-api-key");
        let (call, mut events) = call(url, &mock);
        tokio::spawn(call.run(source().0));
        assert_eq!(
            next_event(&mut events).await,
            Event::Stopped {
                reason: "Claude не приймає цей ключ.".into()
            }
        );
    }
}
