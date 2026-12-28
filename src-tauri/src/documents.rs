//! Pulls plain text out of the files that the prompter learns from.

use encoding_rs::{Encoding, UTF_16BE, UTF_16LE, WINDOWS_1251};

mod office;
mod pdf;
#[cfg(test)]
mod tests;
mod xml;

/// A page with fewer letters holds nothing but a page number or a caption.
const LETTERS_OF_A_PAGE: usize = 10;

#[derive(Debug, PartialEq)]
pub struct Extracted {
    pub text: String,
    /// What the user should know about a file that isn't read in full.
    pub warning: Option<String>,
}

impl From<String> for Extracted {
    fn from(text: String) -> Self {
        Self {
            text,
            warning: None,
        }
    }
}

pub fn extract_text(name: &str, bytes: &[u8]) -> Result<Extracted, String> {
    let extension = name.rsplit_once('.').map_or("", |(_, extension)| extension);
    let extracted = match extension.to_lowercase().as_str() {
        "pdf" => numbered("с.", &pdf::pages(bytes)?),
        "docx" => office::document(bytes)?.into(),
        "pptx" => numbered("слайд", &office::slides(bytes)?),
        "txt" | "md" => plain(bytes)?.into(),
        "doc" | "ppt" => {
            return Err(format!(
                "«{name}» у старому форматі. Збережи його як DOCX, PPTX або PDF."
            ));
        }
        _ => {
            return Err(format!(
                "«{name}» не підходить. Можна PDF, DOCX, PPTX, TXT або MD."
            ));
        }
    };
    if letters(&extracted.text) == 0 {
        return Err(format!(
            "У «{name}» немає тексту, схоже на скан. Потрібен файл, де текст можна виділити."
        ));
    }
    Ok(extracted)
}

fn letters(text: &str) -> usize {
    text.chars().filter(|c| c.is_alphabetic()).count()
}

/// Puts a page mark before each non-empty page, so that answers can name their source.
fn numbered(label: &str, pages: &[String]) -> Extracted {
    if pages.iter().all(|page| letters(page) == 0) {
        return String::new().into();
    }
    let text = pages
        .iter()
        .enumerate()
        .filter(|(_, text)| !text.trim().is_empty())
        .map(|(index, text)| format!("[{label} {}]\n{}", index + 1, text.trim()))
        .collect::<Vec<_>>()
        .join("\n\n");
    let blank = pages
        .iter()
        .filter(|page| letters(page) < LETTERS_OF_A_PAGE)
        .count();
    // A few pictures are nothing special, but many may be scanned pages.
    let warning =
        (blank * 5 >= pages.len()).then(|| format!("без тексту {blank} з {}", pages.len()));
    Extracted { text, warning }
}

/// Text files in Cyrillic are often not in UTF-8, and nothing in them says so.
fn plain(bytes: &[u8]) -> Result<String, String> {
    let marked = Encoding::for_bom(bytes).map(|(encoding, _)| encoding);
    let guesses = [encoding_rs::UTF_8, UTF_16LE, UTF_16BE, WINDOWS_1251];
    marked
        .into_iter()
        .chain(guesses)
        .find_map(|encoding| {
            let (text, _, has_errors) = encoding.decode(bytes);
            let fits = !has_errors && (encoding == encoding_rs::UTF_8 || is_familiar(&text));
            (fits && !text.contains(is_strange)).then(|| text.trim().to_string())
        })
        .ok_or("Незрозуміле кодування файлу. Збережи його заново як UTF-8.".into())
}

/// Characters that text in a wrong encoding has.
fn is_strange(c: char) -> bool {
    c.is_control() && !matches!(c, '\n' | '\r' | '\t' | '\u{c}')
}

/// Nearly all of the text is in Cyrillic or English letters.
fn is_familiar(text: &str) -> bool {
    let strangers = text
        .chars()
        .filter(|c| !matches!(c, '\0'..='\u{ff}' | '\u{400}'..='\u{4ff}' | '\u{2000}'..='\u{22ff}'))
        .count();
    strangers * 20 <= text.chars().count()
}
