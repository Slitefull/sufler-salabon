//! Pulls text and pictures out of the files that the prompter learns from.

use encoding_rs::{Encoding, UTF_16BE, UTF_16LE, WINDOWS_1251};

use crate::material::{File, PICTURE, Picture};

mod office;
mod pdf;
#[cfg(test)]
mod tests;
mod xml;

/// A page with fewer letters holds nothing but a page number or a caption.
const LETTERS_OF_A_PAGE: usize = 10;

/// A document or a part of it.
#[derive(Debug, Default)]
struct Content {
    /// Has a `PICTURE` for each of the pictures.
    text: String,
    pictures: Vec<Picture>,
    /// There are drawings or pictures that can't be shown to Claude.
    is_partial: bool,
}

impl Content {
    fn add(&mut self, heading: &str, more: Self) {
        self.is_partial |= more.is_partial;
        let text = more.text.trim();
        if !text.is_empty() {
            self.text.push('\n');
            self.text.push_str(heading);
            self.text.push_str(text);
            self.pictures.extend(more.pictures);
        }
    }
}

pub fn read(name: &str, bytes: &[u8]) -> Result<File, String> {
    let extension = name.rsplit_once('.').map_or("", |(_, extension)| extension);
    let content = match extension.to_lowercase().as_str() {
        "pdf" => numbered("с.", pdf::pages(bytes)?),
        "docx" => office::document(bytes)?,
        "pptx" => numbered("слайд", office::slides(bytes)?),
        "txt" | "md" => Content {
            text: plain(bytes)?.replace(PICTURE, ""),
            ..Content::default()
        },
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
    if letters(&content.text) == 0 && content.pictures.is_empty() {
        return Err(format!("У «{name}» не знайшлося ні тексту, ні малюнків."));
    }
    Ok(File {
        name: name.into(),
        text: content.text.trim().into(),
        warning: content
            .is_partial
            .then(|| "частину схем не видно, збережи файл як PDF".into()),
        pictures: content.pictures,
    })
}

fn letters(text: &str) -> usize {
    text.chars().filter(|c| c.is_alphabetic()).count()
}

/// Puts a page mark before each page that isn't empty, so that answers can name their source.
fn numbered(label: &str, pages: Vec<Content>) -> Content {
    let mut all = Content::default();
    if pages
        .iter()
        .all(|page| letters(&page.text) == 0 && page.pictures.is_empty())
    {
        return all;
    }
    for (index, page) in pages.into_iter().enumerate() {
        all.add(&format!("\n[{label} {}]\n", index + 1), page);
    }
    all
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
