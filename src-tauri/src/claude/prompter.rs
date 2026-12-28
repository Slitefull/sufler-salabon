//! Answering during a call.

use std::{collections::HashSet, time::Duration};

use anthropic::{
    Client, Error,
    streaming::MessageStream,
    types::messages::{
        CacheControlEphemeral, CacheControlEphemeralTtl, EffortLevel, MessageCreateParams,
        MessageParam, OutputConfig, StopReason, TextBlockParam, ThinkingConfigParam,
    },
};
use futures_util::{FutureExt, future};

use super::{
    explain,
    prompt::{TALK, WRITTEN, answering_prompt, conversation},
    title,
};
use crate::material::{Answer, Material};

#[cfg(test)]
mod tests;

/// During a call the first words have to appear quickly.
const ANSWERING_MODEL: &str = "claude-haiku-5-5";
const ANSWERING_TOKENS: i64 = 4_000;
/// Answers usually begin within a second, but now and then one takes six or more. After this long
/// the same question is asked again, and the reply that begins first is shown.
const ASK_AGAIN_AFTER: Duration = Duration::from_millis(1_500);
/// How alike, in percent, a line has to be to the question of a prepared answer.
const COPIED: usize = 90;

/// What one side said and what the prompter suggested.
#[derive(Clone, Debug)]
pub struct Turn {
    pub id: u32,
    pub heard: String,
    pub answer: Option<String>,
}

/// Answers questions about one material during a call.
pub struct Prompter {
    /// The second one has a connection of its own, for when the first one is stuck.
    clients: [Client; 2],
    system: TextBlockParam,
    answers: Vec<Answer>,
    /// The names that a source in a new answer can begin with.
    sources: Vec<String>,
}

impl Prompter {
    pub fn new(clients: [Client; 2], material: &Material) -> Self {
        // Prepared answers can be shown as they are only while they are in the chosen language.
        let answers = match &material.learned {
            Some(learned) if learned.language == material.language => {
                learned.lesson.answers.clone()
            }
            _ => Vec::new(),
        };
        let cache = CacheControlEphemeral::new().ttl(CacheControlEphemeralTtl::OneHour);
        let system = TextBlockParam::new(answering_prompt(material, &answers)).cache_control(cache);
        // If not one prepared answer has a source, the files hold only questions.
        let has_facts = answers.is_empty() || answers.iter().any(|answer| answer.source.is_some());
        let sources = if has_facts {
            material.files.iter().map(title).map(String::from).collect()
        } else {
            Vec::new()
        };
        Self {
            clients,
            system,
            answers,
            sources,
        }
    }

    /// Loads the material into Claude's cache, so that the first question isn't slower than the rest.
    pub async fn warm_up(&self) -> Result<(), String> {
        self.clients[0]
            .messages()
            .create(self.params("...".into(), 0))
            .await
            .map(|_| ())
            .map_err(|e| explain(e.into()))
    }

    /// Answers the last turn, or returns `None` if it needs no answer.
    /// `show` gets the whole text so far each time it grows.
    pub async fn answer(
        &self,
        turns: &[Turn],
        show: impl Fn(&str),
    ) -> Result<Option<String>, String> {
        let question = conversation(turns);
        if let Some(answer) = self.attempt(&question, &show).await? {
            return Ok(answer);
        }
        // Claude named a prepared answer that doesn't exist, so none of them fits.
        let question = format!(
            "{question}\n\nNo line of the list covers this. Start with `{WRITTEN}` and write the \
             answer yourself."
        );
        self.attempt(&question, &show)
            .await?
            .ok_or_else(|| "Claude нічого не відповів.".into())
    }

    /// Asks once. The outer `None` means that the reply was no use.
    async fn attempt(
        &self,
        question: &str,
        show: impl Fn(&str),
    ) -> Result<Option<Option<String>>, String> {
        let again = async {
            tokio::time::sleep(ASK_AGAIN_AFTER).await;
            self.ask(&self.clients[1], question.to_string()).await
        };
        let first = self.ask(&self.clients[0], question.to_string());
        let ((mut stream, mut text), _) = future::select_ok([first.boxed(), again.boxed()])
            .await
            .map_err(explain)?;
        loop {
            match self.read(&text) {
                Reply::Nothing => return Ok(Some(None)),
                Reply::Prepared(answer) => return Ok(Some(Some(answer.to_text()))),
                Reply::Unknown => return Ok(None),
                Reply::Written(answer, _) if !answer.is_empty() => show(answer),
                Reply::Written(..) | Reply::Unclear => {}
            }
            let Some(delta) = next_text(&mut stream).await.map_err(explain)? else {
                break;
            };
            text.push_str(&delta);
        }

        let message = stream
            .final_message()
            .await
            .map_err(|e| explain(e.into()))?;
        match message.stop_reason {
            Some(StopReason::Refusal) => {
                return Err("Claude відмовився відповідати на це.".into());
            }
            Some(StopReason::MaxTokens) => return Err("Відповідь обірвалася.".into()),
            _ => {}
        }
        // The line break shows that the first line is complete.
        text.push('\n');
        Ok(match self.read(&text) {
            Reply::Nothing => Some(None),
            Reply::Prepared(answer) => Some(Some(answer.to_text())),
            Reply::Written("", _) | Reply::Unknown | Reply::Unclear => None,
            Reply::Written(answer, Some(source)) if self.is_source(source) => {
                Some(Some(format!("{answer}\n@ {source}")))
            }
            Reply::Written(answer, _) => Some(Some(answer.to_string())),
        })
    }

    /// Makes sense of a reply that may still be growing.
    fn read<'a>(&'a self, reply: &'a str) -> Reply<'a> {
        // Now and then the code comes in the quotes that the instructions have it in.
        let quote = |c: char| c == '`' || c.is_whitespace();
        let reply = reply.trim_start_matches(quote);
        let Some(code) = reply.strip_prefix('#') else {
            return split_source(reply);
        };
        if let Some(answer) = reply.strip_prefix(WRITTEN) {
            let answer = answer.trim_start_matches(quote);
            if TALK.starts_with(answer) {
                return Reply::Unclear;
            }
            let answer = answer.strip_prefix(TALK).unwrap_or(answer);
            return split_source(answer.trim_start_matches(quote));
        }
        if code.trim_start().starts_with('0') {
            return Reply::Nothing;
        }
        let (line, complete) = match code.split_once('\n') {
            Some((line, _)) => (line, true),
            None => (code, false),
        };
        let line = simplified(line);
        let mut same = self
            .answers
            .iter()
            .filter(|answer| simplified(&answer.question).starts_with(&line));
        match (same.next(), same.next()) {
            // A few words are enough, and the rest needn't be waited for.
            (Some(answer), None) if complete || line.split(' ').count() > 3 => {
                Reply::Prepared(answer)
            }
            _ if complete => self.copied(&line).map_or(Reply::Unknown, Reply::Prepared),
            _ => Reply::Unclear,
        }
    }

    /// Finds a question that was copied with a slip of a letter or two. A line that is only alike
    /// isn't enough: "Що таке базова мережа" is close to "Що таке маркування мережі".
    fn copied(&self, line: &str) -> Option<&Answer> {
        let wanted = triples(line);
        let likeness = |answer: &Answer| {
            let found = triples(&simplified(&answer.question));
            let shared = wanted.intersection(&found).count();
            200 * shared / (wanted.len() + found.len()).max(1)
        };
        self.answers
            .iter()
            .map(|answer| (likeness(answer), answer))
            .max_by_key(|(likeness, _)| *likeness)
            .filter(|(likeness, _)| *likeness >= COPIED)
            .map(|(_, answer)| answer)
    }

    /// Now and then Claude makes a source up, and then it names no file.
    fn is_source(&self, source: &str) -> bool {
        self.sources.iter().any(|title| source.starts_with(title))
    }

    /// Sends the question and waits for the first words of the reply.
    async fn ask(
        &self,
        client: &Client,
        question: String,
    ) -> Result<(MessageStream, String), Error> {
        let mut stream = client
            .messages()
            .create_stream(self.params(question, ANSWERING_TOKENS))
            .accumulate()
            .await?;
        let text = next_text(&mut stream).await?.unwrap_or_default();
        Ok((stream, text))
    }

    // The cache only works if the warm-up and the questions share every setting but the length.
    fn params(&self, question: String, max_tokens: i64) -> MessageCreateParams {
        MessageCreateParams::new(ANSWERING_MODEL, [MessageParam::user(question)], max_tokens)
            .system([self.system.clone()])
            // Thinking doubles the wait and makes these answers no better.
            .thinking(ThinkingConfigParam::disabled())
            .output_config(OutputConfig::new().effort(EffortLevel::Low))
    }
}

async fn next_text(stream: &mut MessageStream) -> Result<Option<String>, Error> {
    while let Some(event) = stream.try_next().await? {
        if let Some(text) = event.text_delta() {
            return Ok(Some(text.to_string()));
        }
    }
    Ok(None)
}

enum Reply<'a> {
    /// Too short to tell yet.
    Unclear,
    /// Nothing was asked.
    Nothing,
    Prepared(&'a Answer),
    /// A prepared answer that doesn't exist.
    Unknown,
    /// A new answer and its source.
    Written(&'a str, Option<&'a str>),
}

/// Takes the source line off an answer. It comes last, so it can be cut short while it is being
/// written.
fn split_source(written: &str) -> Reply<'_> {
    match written.split_once("\n@") {
        Some((answer, source)) => Reply::Written(answer.trim_end(), Some(source.trim())),
        None => Reply::Written(written.trim_end(), None),
    }
}

/// Only letters and digits, and one letter for those that differ between Ukrainian and Russian.
fn simplified(text: &str) -> String {
    let letters: String = text
        .to_lowercase()
        .chars()
        .filter(|c| !matches!(c, 'ь' | 'ъ' | '\'' | '’' | 'ʼ'))
        .map(|c| match c {
            'і' | 'ї' | 'ы' | 'й' => 'и',
            'є' | 'э' | 'ё' => 'е',
            'ґ' => 'г',
            c if c.is_alphanumeric() => c,
            _ => ' ',
        })
        .collect();
    letters.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn triples(text: &str) -> HashSet<[char; 3]> {
    let letters: Vec<char> = text.chars().collect();
    letters
        .windows(3)
        .map(|three| [three[0], three[1], three[2]])
        .collect()
}
