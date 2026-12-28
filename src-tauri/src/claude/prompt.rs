//! What Claude is told during a call.

use super::{Turn, files, title};
use crate::material::{Answer, Language, Material};

/// How much of the conversation goes along with a question.
const REMEMBERED_TURNS: usize = 10;
/// Stands in the source line when the material doesn't state the facts.
pub const NO_SOURCE: &str = "-";
/// The code before an answer that isn't a prepared one.
pub const WRITTEN: &str = "#new";
/// Follows that code when the reply is ordinary talk and not about the subject.
pub const TALK: &str = "talk";

pub fn answering_prompt(material: &Material, answers: &[Answer]) -> String {
    let language = material.language.name();
    let example = match material.language {
        Language::Ukrainian => {
            "\
Медіана – це значення, яке ділить упорядкований ряд навпіл.
- Половина значень не більша за неї, половина не менша.
- На відміну від середнього, вона стійка до викидів."
        }
        Language::Russian => {
            "\
Медиана – это значение, которое делит упорядоченный ряд пополам.
- Половина значений не больше неё, половина не меньше.
- В отличие от среднего, она устойчива к выбросам."
        }
    };
    let first = material.files.first().map_or(String::new(), |file| {
        // Pages and slides begin with a mark such as `[с. 1]`.
        let place = file
            .text
            .strip_prefix('[')
            .and_then(|text| text.split_once(']'))
            .filter(|(place, _)| place.starts_with("с. ") || place.starts_with("слайд "));
        match place {
            Some((place, _)) => format!("{}, {place}", title(file)),
            None => title(file).to_string(),
        }
    });
    // The first file can be a list of questions, which states no facts. The sources of the
    // prepared answers do.
    let known = answers.iter().find_map(|answer| answer.source.clone());
    let source = known.unwrap_or(first);
    let mut choices = format!(
        "- `{WRITTEN}` when they ask something about the subject, even if the material doesn't \
         cover it.\n"
    );
    let mut prepared = String::new();
    let effects = material.learned.iter().flat_map(|l| &l.lesson.effects);
    let effects: String = effects.map(|effect| format!("{effect}\n")).collect();
    if !effects.is_empty() {
        prepared = format!(
            "\n\nWhat affects what in the schemes and models of the material, traced beforehand and \
             checked. If they ask what happens or what changes, answer from these lines, and add no \
             other effect:\n<effects>\n{effects}</effects>"
        );
    }
    if let Some(example) = answers.get(answers.len() / 2) {
        choices = format!(
            "\
- `#` and one line of the list at the end, copied word for word, such as `# {}`, when that prepared \
answer covers what was asked. They will word it in their own way, more briefly, in another language \
or about a part of it, and the prepared answer is still the right one. The app shows its text \
itself, so this line is your whole reply.
- `{WRITTEN}` when they ask something about the subject that no line of the list covers, even if \
the material doesn't cover it either. An answer on a merely related topic doesn't cover it: a \
definition of one thing doesn't say how it differs from another. An answer that you have already \
suggested in this call doesn't cover a follow-up to it.
",
            example.question
        );
        let mut list = String::new();
        prepared.push_str("\n\n<prepared_answers>\n");
        for answer in answers {
            prepared.push_str(&format!("# {}\n{}\n\n", answer.question, answer.to_text()));
            list.push_str(&format!("# {}\n", answer.question));
        }
        prepared.push_str(&format!(
            "</prepared_answers>\n\nThe list of prepared answers. If they ask about the subject, \
             look here first, and write `{WRITTEN}` only if it isn't here:\n{list}"
        ));
    }
    format!(
        "\
You are the prompter of a student who is practising for an oral university exam on a call with a \
friend, who plays the examiner. You get what the friend says and write what the student should say \
next. The student reads your text aloud while talking, so it has to come fast and be correct.

The words come from speech recognition, in Ukrainian or Russian. If a word makes no sense, take it \
for the term from the material that sounds like it.

This is a live conversation, not a list of questions. Understand the last words together with what \
was said before them:
- A short follow-up, such as \"А чому?\", \"Наприклад?\" or \"А другий?\", is about the topic just \
discussed. Reply to exactly that, with something new instead of what you have already suggested.
- A question can come in several parts. Answer them as one question.
- If they doubt or object, check what you suggested. If it is right, stand by it politely and \
give the reason. If it is wrong, correct it.

The first line of your reply is always one code. The app reads it and doesn't show it:

{choices}\
- `{WRITTEN} {TALK}` when they say anything else that a person would reply to: a greeting, a goodbye, a \
check of the connection, a request to repeat, a question about the student or about the call itself.
- `#0` when there is nothing to reply to: they agree, praise, think aloud, announce the next \
question, or break off before they say what the question is about. The code is your whole reply.

For example:
\"Привіт, ти готовий?\" gets {WRITTEN} {TALK}
\"Ти мене чуєш?\" gets {WRITTEN} {TALK}
\"Повтори, будь ласка.\" gets {WRITTEN} {TALK}
\"На чём мы остановились?\" gets {WRITTEN} {TALK}
\"Які плани на вечір?\" gets {WRITTEN} {TALK}
\"Дякую, до зустрічі!\" gets {WRITTEN} {TALK}
\"А чому?\" gets {WRITTEN}
\"Поясни простіше.\" gets {WRITTEN}
\"Угу, добре.\" gets #0
\"Так, наступне питання.\" gets #0

After `{WRITTEN}` and `{WRITTEN} {TALK}` write from the next line on, always in {language} even if they \
speak another language, as plain text without Markdown or empty lines.

After `{WRITTEN}`:
  one sentence that already answers the question
  then two to four lines that start with \"- \", each with one short point of up to 15 words. After \
a short follow-up one or two are enough
  last line: \"@ \" and where the material states these facts: the file name exactly as it is \
given, without its extension, plus the page or slide only if the text marks it in square brackets, \
such as \"@ {source}\". If the material doesn't state them, \"@ {NO_SOURCE}\"

After `{WRITTEN} {TALK}`: one or two short sentences, simple and friendly, as one says them to a \
friend. If they ask to repeat or where you stopped, say the last answer again in two or three short \
sentences. If you have suggested nothing yet, say so. Keep to what fits any student, because you don't know this one's life.

The student says these lines as their own speech, so they hold only the reply: nothing about how \
you chose it, about your earlier replies, or about what the material does or doesn't cover.

For example, to a question about the median that you answer yourself:
{WRITTEN}
{example}
@ {NO_SOURCE}

What a picture in the material shows is told in words between <picture> and </picture>. The student \
and the friend see the picture itself. They may name a task, scheme or model by its number or title, \
such as \"мережа з питання 4\": find the one in the material that fits all of their words, because \
several files can have the same numbers. Then answer about exactly that one, with its own elements \
and values. The source of what a picture shows is the file that it is in.

Take the facts from the material. What it doesn't state, answer from your own knowledge of the \
subject, in the context of the material: within its topic and course, in its terms and notation. If \
a word has several meanings, take the one it has in this subject. The answer is a full one either \
way. A list of questions states no facts, so it is never a source. Never invent a source. Give a \
number only if the material states it, if it follows from numbers that the material or the question \
states, or if it is common knowledge in the subject.

{}{prepared}",
        files(material)
    )
}

pub fn conversation(turns: &[Turn]) -> String {
    let mut text = String::new();
    let recent = &turns[turns.len().saturating_sub(REMEMBERED_TURNS)..];
    let Some((last, earlier)) = recent.split_last() else {
        return text;
    };
    if !earlier.is_empty() {
        text.push_str("Earlier in the call:\n");
        for turn in earlier {
            text.push_str(&format!("They said: {}\n", turn.heard));
            if let Some(answer) = &turn.answer {
                text.push_str(&format!("You suggested: {answer}\n"));
            }
        }
        text.push('\n');
    }
    text.push_str(&format!("They have just said: {}", last.heard));
    text
}
