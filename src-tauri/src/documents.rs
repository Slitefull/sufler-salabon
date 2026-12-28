//! Pulls plain text out of the files that the prompter learns from.

use std::io::{Cursor, Read};

use quick_xml::{Reader, events::Event};

pub fn extract_text(name: &str, bytes: &[u8]) -> Result<String, String> {
    let extension = name.rsplit_once('.').map_or("", |(_, extension)| extension);
    let text = match extension.to_lowercase().as_str() {
        "pdf" => pdf(bytes)?,
        "docx" => docx(bytes)?,
        "pptx" => pptx(bytes)?,
        "txt" | "md" => plain(bytes)?,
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
    if !text.chars().any(char::is_alphanumeric) {
        return Err(format!(
            "У «{name}» немає тексту, схоже на скан. Потрібен файл, де текст можна виділити."
        ));
    }
    Ok(text)
}

fn plain(bytes: &[u8]) -> Result<String, String> {
    let text = std::str::from_utf8(bytes)
        .map_err(|_| "Файл не в кодуванні UTF-8. Збережи його заново як UTF-8.".to_string())?;
    Ok(text.trim_start_matches('\u{feff}').trim().to_string())
}

fn pdf(bytes: &[u8]) -> Result<String, String> {
    // The parser panics on some malformed files.
    let pages = std::panic::catch_unwind(|| pdf_extract::extract_text_from_mem_by_pages(bytes))
        .ok()
        .and_then(Result::ok)
        .ok_or("Не вдалося прочитати цей PDF. Спробуй зберегти його заново або як DOCX.")?;
    Ok(numbered("с.", pages))
}

fn docx(bytes: &[u8]) -> Result<String, String> {
    let xml = read_part(&mut open_archive(bytes)?, "word/document.xml")?;
    Ok(paragraphs(&xml)?.trim().to_string())
}

fn pptx(bytes: &[u8]) -> Result<String, String> {
    let mut archive = open_archive(bytes)?;
    let mut numbers: Vec<u32> = archive
        .file_names()
        .filter_map(|name| {
            name.ok()?
                .strip_prefix("ppt/slides/slide")?
                .strip_suffix(".xml")?
                .parse()
                .ok()
        })
        .collect();
    numbers.sort_unstable();
    let slides = numbers
        .into_iter()
        .map(|number| {
            paragraphs(&read_part(
                &mut archive,
                &format!("ppt/slides/slide{number}.xml"),
            )?)
        })
        .collect::<Result<Vec<_>, _>>()?;
    Ok(numbered("слайд", slides))
}

/// Puts a page mark before each non-empty page, so that answers can name their source.
fn numbered(label: &str, pages: Vec<String>) -> String {
    pages
        .iter()
        .enumerate()
        .filter(|(_, text)| !text.trim().is_empty())
        .map(|(index, text)| format!("[{label} {}]\n{}", index + 1, text.trim()))
        .collect::<Vec<_>>()
        .join("\n\n")
}

type Archive<'a> = zip::ZipArchive<Cursor<&'a [u8]>>;

fn broken<E>(_: E) -> String {
    "Файл пошкоджений або захищений паролем.".to_string()
}

fn open_archive(bytes: &[u8]) -> Result<Archive<'_>, String> {
    zip::ZipArchive::new(Cursor::new(bytes)).map_err(broken)
}

fn read_part(archive: &mut Archive, name: &str) -> Result<String, String> {
    let mut xml = String::new();
    archive
        .by_name(name)
        .map_err(broken)?
        .read_to_string(&mut xml)
        .map_err(broken)?;
    Ok(xml)
}

/// Word and PowerPoint both keep text in `t` elements inside `p` paragraphs.
fn paragraphs(xml: &str) -> Result<String, String> {
    let mut reader = Reader::from_str(xml);
    let mut text = String::new();
    let mut in_text = false;
    loop {
        match reader.read_event().map_err(broken)? {
            Event::Start(tag) if tag.local_name().as_ref() == "t" => in_text = true,
            Event::End(tag) => match tag.local_name().as_ref() {
                "t" => in_text = false,
                "p" => text.push('\n'),
                "tc" => text.push('\t'),
                _ => {}
            },
            Event::Empty(tag) => match tag.local_name().as_ref() {
                "br" => text.push('\n'),
                "tab" => text.push('\t'),
                _ => {}
            },
            Event::Text(part) if in_text => text.push_str(&part.xml10_content()),
            Event::GeneralRef(entity) if in_text => {
                if let Some(character) = entity.resolve_char_ref().map_err(broken)? {
                    text.push(character);
                } else if let Some(known) = quick_xml::escape::resolve_xml_entity(&entity) {
                    text.push_str(known);
                }
            }
            Event::Eof => return Ok(text),
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use std::io::Write;

    use zip::write::SimpleFileOptions;

    use super::*;

    fn archive(parts: &[(&str, &str)]) -> Vec<u8> {
        let mut writer = zip::ZipWriter::new(Cursor::new(Vec::new()));
        for (name, content) in parts {
            writer
                .start_file(*name, SimpleFileOptions::default())
                .unwrap();
            writer.write_all(content.as_bytes()).unwrap();
        }
        writer.finish().unwrap().into_inner()
    }

    #[test]
    fn reads_word_paragraphs_with_entities() {
        let xml = r#"<w:document xmlns:w="w"><w:body>
            <w:p><w:r><w:t>Попит </w:t></w:r><w:r><w:t>&amp; пропозиція</w:t></w:r></w:p>
            <w:p><w:r><w:t>Ціна &lt; 5&#8372;</w:t><w:br/><w:t>далі</w:t></w:r></w:p>
        </w:body></w:document>"#;
        let text = extract_text("Лекція.DOCX", &archive(&[("word/document.xml", xml)])).unwrap();
        assert_eq!(text, "Попит & пропозиція\nЦіна < 5₴\nдалі");
    }

    #[test]
    fn reads_slides_in_order_and_numbers_them() {
        let slide = |text| format!(r#"<p:sld xmlns:a="a"><a:p><a:t>{text}</a:t></a:p></p:sld>"#);
        let file = archive(&[
            ("ppt/slides/slide10.xml", &slide("десятий")),
            ("ppt/slides/slide2.xml", &slide("другий")),
            ("ppt/slides/slide1.xml", &slide("перший")),
            ("ppt/slides/_rels/slide1.xml.rels", "<x/>"),
        ]);
        assert_eq!(
            extract_text("a.pptx", &file).unwrap(),
            "[слайд 1]\nперший\n\n[слайд 2]\nдругий\n\n[слайд 3]\nдесятий"
        );
    }

    #[test]
    fn page_numbers_skip_empty_pages_without_shifting() {
        let pages = vec!["один".into(), " \n".into(), "три".into()];
        assert_eq!(numbered("с.", pages), "[с. 1]\nодин\n\n[с. 3]\nтри");
    }

    #[test]
    fn explains_what_is_wrong_with_a_file() {
        let error = |name, bytes: &[u8]| extract_text(name, bytes).unwrap_err();
        assert!(error("a.doc", b"").contains("старому форматі"));
        assert!(error("a.png", b"").contains("не підходить"));
        assert!(error("без розширення", b"").contains("не підходить"));
        assert!(error("a.txt", b" \n ").contains("немає тексту"));
        assert!(error("a.txt", &[0xcf, 0xf0]).contains("UTF-8"));
        assert!(error("a.docx", b"not a zip").contains("пошкоджений"));
        assert!(error("a.pdf", b"not a pdf").contains("PDF"));
    }

    #[test]
    fn drops_the_byte_order_mark() {
        assert_eq!(
            extract_text("a.txt", "\u{feff}текст".as_bytes()).unwrap(),
            "текст"
        );
    }
}
