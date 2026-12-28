//! Telling in words what the pictures of the material show, because during a call Claude gets only text.

use anthropic::{
    ApiErrorKind, Client, Error,
    types::beta::messages::{
        BetaBase64ImageSource, BetaBase64ImageSourceMediaType, BetaBase64PdfSource,
        BetaContentBlockParam, BetaEffortLevel, BetaFallbacksParam, BetaMessageParam,
        BetaOutputConfig, BetaStopReason, MessageCreateParams,
    },
};
use futures_util::{StreamExt, stream};

use super::{LEARNING_MODEL, explain};
use crate::material::{File, Picture};

const SEEING_TOKENS: i64 = 16_000;
const AT_ONCE: usize = 4;
/// How much of the text around a picture goes along with it, in characters.
const BEFORE: usize = 3_000;
const AFTER: usize = 500;

/// Looks at the pictures that Claude hasn't seen yet. `report` gets each picture's data, what is in it, and how
/// many are done. It gets nothing for a picture that can't be opened.
pub async fn see(
    client: &Client,
    files: &[File],
    report: impl Fn(&str, &str),
    progress: impl Fn(usize, usize),
) -> Result<(), String> {
    let mut unseen: Vec<(&Picture, &str, &str)> = Vec::new();
    for new in files.iter().flat_map(File::unseen) {
        if !unseen.iter().any(|(known, ..)| known.data == new.0.data) {
            unseen.push(new);
        }
    }
    let total = unseen.len();
    let looks: Vec<_> = unseen
        .into_iter()
        .map(|(picture, before, after)| async move {
            (picture, look(client, picture, before, after).await)
        })
        .collect();
    let mut looks = stream::iter(looks).buffer_unordered(AT_ONCE);
    let mut done = 0;
    if total > 0 {
        progress(done, total);
    }
    while let Some((picture, seen)) = looks.next().await {
        if let Some(seen) = seen? {
            report(&picture.data, &seen);
        }
        done += 1;
        progress(done, total);
    }
    Ok(())
}

/// `None` if Claude can't open the picture or won't look at it.
async fn look(
    client: &Client,
    picture: &Picture,
    before: &str,
    after: &str,
) -> Result<Option<String>, String> {
    let shown = if picture.kind == "application/pdf" {
        BetaContentBlockParam::document(BetaBase64PdfSource::new(picture.data.clone()))
    } else {
        let source = BetaBase64ImageSource::builder()
            .media_type(BetaBase64ImageSourceMediaType::from_raw(&picture.kind))
            .data(picture.data.clone())
            .build();
        BetaContentBlockParam::image(source)
    };
    let start = before
        .char_indices()
        .rev()
        .nth(BEFORE - 1)
        .map_or(0, |(at, _)| at);
    let end = after
        .char_indices()
        .nth(AFTER)
        .map_or(after.len(), |(at, _)| at);
    let around = format!(
        "<text_around>\n{}\n(here)\n{}\n</text_around>",
        &before[start..],
        &after[..end]
    );
    let params = MessageCreateParams::new(
        LEARNING_MODEL,
        [BetaMessageParam::user([
            shown,
            BetaContentBlockParam::text(around),
        ])],
        SEEING_TOKENS,
    )
    .system(SEEING_PROMPT)
    .output_config(BetaOutputConfig::new().effort(BetaEffortLevel::Medium))
    .add_beta("server-side-fallback-2026-07-01")
    .fallbacks(BetaFallbacksParam::Default);

    let answer = async {
        let stream = client.beta().messages().create_stream(params);
        let stream = stream.accumulate().await?;
        Ok(stream.final_message().await?)
    };
    let message = match answer.await {
        Ok(message) => message,
        Err(error) if is_about_picture(&error) => return Ok(None),
        Err(error) => return Err(explain(error)),
    };
    if message.stop_reason != Some(BetaStopReason::EndTurn) {
        return Ok(None);
    }
    let text = message.text();
    let text = text.trim();
    Ok(Some(if text == "-" { "" } else { text }.to_string()))
}

fn is_about_picture(error: &Error) -> bool {
    let Error::Api(error) = error else {
        return false;
    };
    let message = error.message().unwrap_or_default().to_lowercase();
    error.kind() == ApiErrorKind::BadRequest
        && (message.contains("image") || message.contains("pdf"))
}

const SEEING_PROMPT: &str = "\
You look at the pictures in a student's course material. The student prepares for an oral exam with \
a program that sees only text, so your words replace the picture: whatever you leave out is lost.

You get one picture, or one page of a document, and the text that the program already has around it. \
The text only helps you to understand the picture. Don't repeat it, and don't add anything from it \
that the picture doesn't show. For a page, write only what is missing or garbled in that text: its \
pictures, diagrams, charts and formulas, or all of the page if it is a scan.

Write everything that the picture states:
- All of its text, numbers and formulas, exactly as they stand. Write formulas in one line with \
ordinary characters.
- A diagram, network, graph or algorithm: what it shows as a whole, then every element with its \
label and parameters, then every connection as \"A → B\" in the direction of the arrow, with its \
label. Follow each line to its end, and don't add connections that aren't drawn. Say what is marked \
on an element, such as tokens in a place.
- A chart: its axes, units, curves and the values that can be read.
- A table: row by row.
- A scanned or photographed page: its text word for word.

Then say in one to three sentences how the thing in the picture works, only as far as the picture \
shows it.

Write in the language of the picture's own text, or of the text around it if it has none. Write \
plain text without Markdown and without any introduction. If there is nothing to tell, because the \
picture is a decoration, a logo or a photo that says nothing about the subject, reply with a single \
\"-\".";
