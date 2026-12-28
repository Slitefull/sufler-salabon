use std::{
    collections::{HashMap, HashSet},
    hash::Hash,
    panic::{AssertUnwindSafe, catch_unwind},
};

use pdf_extract::{
    Dictionary, Document, Object, ObjectId, PlainTextOutput,
    content::{Content as Commands, Operation},
    dictionary, output_doc_page,
};

use super::{Content, LETTERS_OF_A_PAGE, letters};
use crate::material::{PICTURE, Picture};

/// In pixels. Smaller pictures are icons and marks.
const SMALL_PICTURE: i64 = 100 * 100;
/// Curves and slanted lines. Tables and underlines have none of them.
const STROKES_OF_A_DRAWING: usize = 8;
/// What stands on so many pages is a logo or a background.
const REPEATED: usize = 3;
/// More than a page number takes.
const COMMANDS_OF_A_PAGE: usize = 40;
/// Pictures inside pictures. A broken file can have one inside itself.
const MAX_DEPTH: usize = 10;

/// The text of every page, and the page itself where the text doesn't tell all.
pub fn pages(bytes: &[u8]) -> Result<Vec<Content>, String> {
    const BROKEN: &str = "Не вдалося прочитати цей PDF. Спробуй зберегти його заново або як DOCX.";
    let mut document = tolerant(|| Document::load_mem(bytes).ok()).ok_or(BROKEN)?;
    if document.is_encrypted() {
        tolerant(|| document.decrypt("").ok()).ok_or("Цей PDF захищений паролем.")?;
    }
    let pages = document.get_pages();
    let mut known = HashMap::new();
    let drawings: Vec<_> = pages
        .values()
        .map(|page| {
            tolerant(|| Some(Drawing::of(&document, *page, &mut known))).unwrap_or_default()
        })
        .collect();
    let pictures = counted(drawings.iter().flat_map(|drawing| &drawing.pictures));
    // A template draws its logo on every page.
    let strokes = counted(drawings.iter().map(|drawing| &drawing.strokes));
    let usual = strokes.iter().max_by_key(|(_, pages)| **pages);
    let usual = usual.map_or(
        0,
        |(strokes, pages)| if *pages < REPEATED { 0 } else { **strokes },
    );

    let mut without_pictures = document.clone();
    remove_pictures(&mut without_pictures);
    let mut is_read = false;
    let mut contents = Vec::new();
    for (number, drawing) in pages.into_keys().zip(&drawings) {
        let text = tolerant(|| {
            let mut text = String::new();
            let output = &mut PlainTextOutput::new(&mut text);
            output_doc_page(&without_pictures, output, number).ok()?;
            Some(text)
        });
        is_read |= text.is_some();
        let mut content = Content {
            text: text.unwrap_or_default().replace(PICTURE, ""),
            ..Content::default()
        };
        let has_figure = drawing.strokes.abs_diff(usual) >= STROKES_OF_A_DRAWING
            || (drawing.pictures.iter()).any(|picture| pictures[picture] < REPEATED);
        let is_scan = drawing.is_full && letters(&content.text) < LETTERS_OF_A_PAGE;
        if (has_figure || is_scan)
            && let Some(page) = tolerant(|| alone(&document, drawing.page.clone()))
            && let Some(picture) = Picture::new(&page)
        {
            is_read = true;
            content.text.push(PICTURE);
            content.pictures.push(picture);
        }
        contents.push(content);
    }
    if is_read {
        Ok(contents)
    } else {
        Err(BROKEN.into())
    }
}

/// The parser panics on some malformed files.
fn tolerant<T>(parse: impl FnOnce() -> Option<T>) -> Option<T> {
    catch_unwind(AssertUnwindSafe(parse)).ok().flatten()
}

/// The parser takes the pixels of a picture for commands, and some of them break the page.
fn remove_pictures(document: &mut Document) {
    for object in document.objects.values_mut() {
        if let Object::Stream(stream) = object
            && kind(&stream.dict) == b"Image"
        {
            stream.dict.remove(b"Filter");
            stream.content.clear();
        }
    }
}

fn kind(dictionary: &Dictionary) -> &[u8] {
    let kind = dictionary.get(b"Subtype").and_then(Object::as_name);
    kind.unwrap_or_default()
}

fn counted<T: Eq + Hash>(items: impl Iterator<Item = T>) -> HashMap<T, usize> {
    let mut counts = HashMap::new();
    for item in items {
        *counts.entry(item).or_default() += 1;
    }
    counts
}

/// What a page shows besides its text.
#[derive(Clone, Default)]
struct Drawing {
    /// All that is needed to draw the page.
    page: Dictionary,
    /// Those that aren't too small.
    pictures: HashSet<ObjectId>,
    /// Curves and slanted lines.
    strokes: usize,
    /// There is more on the page than a page number.
    is_full: bool,
}

/// What is in the parts of drawings that have been looked at. Many pages can share a part.
type Known = HashMap<ObjectId, Drawing>;

impl Drawing {
    fn of(document: &Document, id: ObjectId, known: &mut Known) -> Self {
        let commands = document.get_page_content(id).unwrap_or_default();
        let commands = decoded(&commands);
        let page = page(document, id, &commands);
        let resources = part(document, &page, b"Resources").unwrap_or_default();
        let mut drawing = Self::made_by(&commands, document, &resources, known, 0);
        drawing.is_full |= drawing.strokes > 0 || commands.len() >= COMMANDS_OF_A_PAGE;
        drawing.page = page;
        drawing
    }

    fn made_by(
        commands: &[Operation],
        document: &Document,
        resources: &Dictionary,
        known: &mut Known,
        depth: usize,
    ) -> Self {
        let mut drawing = Self {
            strokes: strokes(commands),
            ..Self::default()
        };
        if depth == MAX_DEPTH {
            return drawing;
        }
        let parts = part(document, resources, b"XObject").unwrap_or_default();
        for id in used(commands).filter_map(|name| parts.get(name).ok()?.as_reference().ok()) {
            let Ok(Object::Stream(stream)) = document.get_object(id) else {
                continue;
            };
            drawing.is_full = true;
            if kind(&stream.dict) == b"Image" {
                let side = |key: &[u8]| stream.dict.get(key).and_then(Object::as_i64).unwrap_or(0);
                if side(b"Width") * side(b"Height") >= SMALL_PICTURE {
                    drawing.pictures.insert(id);
                }
                continue;
            }
            let inside = known.get(&id).cloned().unwrap_or_else(|| {
                let commands = decoded(&stream.decompressed_content().unwrap_or_default());
                let own = part(document, &stream.dict, b"Resources");
                let resources = own.as_ref().unwrap_or(resources);
                Self::made_by(&commands, document, resources, known, depth + 1)
            });
            drawing.strokes += inside.strokes;
            drawing.pictures.extend(&inside.pictures);
            known.insert(id, inside);
        }
        drawing
    }
}

fn decoded(commands: &[u8]) -> Vec<Operation> {
    Commands::decode(commands).map_or(Vec::new(), |found| found.operations)
}

/// The names of the pictures and drawings that these commands show.
fn used(commands: &[Operation]) -> impl Iterator<Item = &[u8]> {
    commands
        .iter()
        .filter(|command| command.operator == "Do")
        .filter_map(|command| command.operands.first()?.as_name().ok())
}

fn part(document: &Document, dictionary: &Dictionary, key: &[u8]) -> Option<Dictionary> {
    let (_, found) = document.dereference(dictionary.get(key).ok()?).ok()?;
    found.as_dict().ok().cloned()
}

/// A page with what it takes from the groups that it is in, and without what leads to other pages.
fn page(document: &Document, id: ObjectId, commands: &[Operation]) -> Dictionary {
    let mut page = dictionary! { "Type" => "Page" };
    let mut next = document.get_dictionary(id).ok();
    // A broken file can have a group inside itself.
    for _ in 0..50 {
        let Some(level) = next else { break };
        for key in [
            "Contents",
            "Resources",
            "MediaBox",
            "CropBox",
            "Rotate",
            "Group",
            "UserUnit",
        ] {
            if !page.has(key.as_bytes())
                && let Ok(found) = level.get(key.as_bytes())
            {
                page.set(key, found.clone());
            }
        }
        let parent = level.get(b"Parent").and_then(Object::as_reference);
        next = parent.and_then(|id| document.get_dictionary(id)).ok();
    }
    // Often all pages share one list of all the pictures in the file.
    if let Some(mut resources) = part(document, &page, b"Resources") {
        if let Some(pictures) = part(document, &resources, b"XObject") {
            let mut needed = Dictionary::new();
            for name in used(commands) {
                if let Ok(picture) = pictures.get(name) {
                    needed.set(name, picture.clone());
                }
            }
            resources.set("XObject", needed);
        }
        page.set("Resources", resources);
    }
    page
}

/// A document of one page.
fn alone(document: &Document, mut page: Dictionary) -> Option<Vec<u8>> {
    let mut alone = Document::with_version("1.7");
    alone.max_id = document.max_id;
    let mut waiting: Vec<&Object> = page.iter().map(|(_, object)| object).collect();
    while let Some(object) = waiting.pop() {
        match object {
            Object::Reference(id) if !alone.objects.contains_key(id) => {
                if let Ok(found) = document.get_object(*id) {
                    alone.objects.insert(*id, found.clone());
                    waiting.push(found);
                }
            }
            Object::Array(objects) => waiting.extend(objects),
            Object::Dictionary(dictionary) => waiting.extend(dictionary.iter().map(|(_, o)| o)),
            Object::Stream(stream) => waiting.extend(stream.dict.iter().map(|(_, o)| o)),
            _ => {}
        }
    }
    let group = alone.new_object_id();
    page.set("Parent", group);
    let page = alone.add_object(page);
    let kids = vec![page.into()];
    let pages = dictionary! { "Type" => "Pages", "Kids" => kids, "Count" => 1 };
    alone.objects.insert(group, pages.into());
    let root = alone.add_object(dictionary! { "Type" => "Catalog", "Pages" => group });
    alone.trailer.set("Root", root);
    let mut bytes = Vec::new();
    alone.save_to(&mut bytes).ok()?;
    Some(bytes)
}

fn strokes(commands: &[Operation]) -> usize {
    let mut at = (0.0, 0.0);
    let mut count = 0;
    for command in commands {
        let numbers: Vec<f32> = command.operands.iter().flat_map(Object::as_float).collect();
        let [.., x, y] = numbers[..] else { continue };
        match &*command.operator {
            "m" => at = (x, y),
            "l" => {
                count += usize::from((x - at.0).abs() > 1.0 && (y - at.1).abs() > 1.0);
                at = (x, y);
            }
            "c" | "v" | "y" => {
                count += 1;
                at = (x, y);
            }
            _ => {}
        }
    }
    count
}
