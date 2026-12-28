//! Preparing the answers from the files, before a call.

use anthropic::{
    Client,
    types::beta::messages::{
        BetaEffortLevel, BetaFallbacksParam, BetaJsonOutputFormat, BetaMessageParam,
        BetaOutputConfig, BetaStopReason, MessageCreateParams,
    },
};

use super::{LEARNING_MODEL, explain, files};
use crate::material::{Lesson, Material};

const LEARNING_TOKENS: i64 = 100_000;

/// Reads all files and prepares answers. `progress` gets the number of answers written so far.
pub async fn learn(
    client: &Client,
    material: &Material,
    progress: impl Fn(usize),
) -> Result<Lesson, String> {
    let request = format!(
        "{}\n\nPrepare the answers in {}.",
        files(material),
        material.language.name()
    );
    let params = MessageCreateParams::new(
        LEARNING_MODEL,
        [BetaMessageParam::user(request)],
        LEARNING_TOKENS,
    )
    .system(LEARNING_PROMPT)
    .output_config(
        BetaOutputConfig::new()
            .effort(BetaEffortLevel::High)
            .format(BetaJsonOutputFormat::for_type::<Lesson>()),
    )
    // If the safety filters decline a harmless subject, another model takes over.
    .add_beta("server-side-fallback-2026-07-01")
    .fallbacks(BetaFallbacksParam::Default);

    let mut stream = client
        .beta()
        .messages()
        .create_stream(params)
        .accumulate()
        .await
        .map_err(|e| explain(e.into()))?;
    let mut json = String::new();
    let mut written = 0;
    while let Some(event) = stream.try_next().await.map_err(|e| explain(e.into()))? {
        let Some(text) = event.text_delta() else {
            continue;
        };
        json.push_str(text);
        let count = json.matches("\"question\"").count();
        if count > written {
            written = count;
            progress(written);
        }
    }

    let message = stream
        .final_message()
        .await
        .map_err(|e| explain(e.into()))?;
    match message.stop_reason {
        Some(BetaStopReason::Refusal) => {
            return Err("Claude відмовився працювати з цим матеріалом.".into());
        }
        Some(BetaStopReason::MaxTokens) => {
            return Err("Питань забагато для одного разу. Розділи матеріал на частини.".into());
        }
        _ => {}
    }
    let mut lesson: Lesson = message
        .parse_output()
        .map_err(|_| "Claude повернув зіпсовану відповідь. Спробуй ще раз.".to_string())?;
    if lesson.answers.is_empty() {
        return Err("У цих файлах не знайшлося, про що питати.".into());
    }
    // Live answers find their parts by lines.
    let answers = lesson.answers.iter_mut().flat_map(|answer| {
        let parts = [&mut answer.question, &mut answer.opening];
        parts.into_iter().chain(&mut answer.points)
    });
    for text in answers.chain(&mut lesson.effects) {
        *text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    }
    Ok(lesson)
}

const LEARNING_PROMPT: &str = "\
You prepare a student for an oral university exam. The student will practise on a call with a friend \
who asks the questions, and will glance at your answers while talking. So an answer must be correct \
and easy to say aloud.

Which questions to answer:
- If the files contain a list of questions, answer every one of them in the order of the list. \
Then add at least 20 more that an examiner is likely to ask: follow-up questions to the list, \
definitions of its terms, comparisons, and whatever else is in the material.
- If there is no list, cover the whole material: definitions, classifications, formulas, causes and \
effects, comparisons, names and dates.
- Up to 80 answers in all, and more only if the list itself is longer.
- If the files hold solved tasks, models or schemes, the examiner will ask about each of them too: \
what every part of it is for, how it works step by step, why it is built this way and not in \
another, which methods or formulas suit it and which don't, and what changes if a condition \
changes. Name the task in the question by its number or title, as the examiner would.

What a picture shows is told in words between <picture> and </picture>. The student and the examiner \
see the picture itself, so speak of it as of the scheme or model, and never of its description.

What affects what:
During the call a quicker program answers \"what happens if\" from the effects that you list, because \
it can't trace a scheme itself. So every line of them has to be complete and exactly right. Take \
the schemes, networks and models that have connected parts, and in each of them every queue, \
resource, limit and rate. Trace along the connections what happens when it is full, busy, stopped, \
faster or slower: which parts feel it, in what order, and where the effect stops and why. Name also \
the parts that one could wrongly expect to be affected, and say why they aren't. One case a line, \
up to 35 words, beginning with the task or scheme by its number or title. Up to 25 lines for one \
scheme and 60 in all. If the files have no such schemes, leave the list empty.

How to answer:
- Take the facts from the files. What they don't state, answer from your own knowledge of the \
subject, in the context of the files: within their topic and course, in their terms and notation. \
Every answer is a full one and never says that the files don't cover something. Its source is null \
then. Never invent a source.
- Write plain text without Markdown. Write formulas with ordinary characters.
- A point is one short thought, up to 15 words, and doesn't repeat the opening.
- Name the source by the file name without its extension, plus the page or slide if the text has \
such marks in square brackets.";
