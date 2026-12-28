use std::panic::{AssertUnwindSafe, catch_unwind};

use pdf_extract::{Document, Object, PlainTextOutput, output_doc_page};

/// The text of every page. A page that can't be read is empty.
pub fn pages(bytes: &[u8]) -> Result<Vec<String>, String> {
    const BROKEN: &str = "Не вдалося прочитати цей PDF. Спробуй зберегти його заново або як DOCX.";
    let mut document = tolerant(|| Document::load_mem(bytes).ok()).ok_or(BROKEN)?;
    if document.is_encrypted() {
        tolerant(|| document.decrypt("").ok()).ok_or("Цей PDF захищений паролем.")?;
    }
    remove_pictures(&mut document);

    let pages: Vec<_> = document
        .get_pages()
        .into_keys()
        .map(|number| {
            tolerant(|| {
                let mut text = String::new();
                output_doc_page(&document, &mut PlainTextOutput::new(&mut text), number).ok()?;
                Some(text)
            })
        })
        .collect();
    if pages.iter().all(Option::is_none) {
        return Err(BROKEN.into());
    }
    Ok(pages.into_iter().map(Option::unwrap_or_default).collect())
}

/// The parser panics on some malformed files.
fn tolerant<T>(parse: impl FnOnce() -> Option<T>) -> Option<T> {
    catch_unwind(AssertUnwindSafe(parse)).ok().flatten()
}

/// The parser takes the pixels of a picture for commands, and some of them break the page.
fn remove_pictures(document: &mut Document) {
    for object in document.objects.values_mut() {
        if let Object::Stream(stream) = object
            && stream
                .dict
                .get(b"Subtype")
                .and_then(Object::as_name)
                .is_ok_and(|kind| kind == b"Image")
        {
            stream.dict.remove(b"Filter");
            stream.content.clear();
        }
    }
}
