//! Word and PowerPoint files are archives of XML parts that name each other in lists of relations.

use std::io::{Cursor, Read};

use quick_xml::{Reader, events::Event};

use super::xml::{attribute, broken, text_of};

/// Far more than the text of any real document. A small archive can unpack to gigabytes.
const MAX_PART: u64 = 100_000_000;

/// The text of a Word file, with its footnotes and diagrams at the end.
pub fn document(bytes: &[u8]) -> Result<String, String> {
    let mut file = File::open(bytes)?;
    let main = file.main_part()?;
    let mut text = file.text(&main)?;
    for relation in file.relations(&main)? {
        let heading = match &*relation.kind {
            "footnotes" | "endnotes" => "Виноски:\n",
            "diagramData" => "",
            _ => continue,
        };
        add(&mut text, heading, &file.text(&relation.target)?);
    }
    Ok(text.trim().to_string())
}

/// The text of each slide in the order of the show, with its diagrams and the speaker's notes.
pub fn slides(bytes: &[u8]) -> Result<Vec<String>, String> {
    let mut file = File::open(bytes)?;
    let main = file.main_part()?;
    let parts = file.relations(&main)?;
    slide_ids(&file.read(&main)?)?
        .into_iter()
        .filter_map(|id| parts.iter().find(|part| part.id == id))
        .map(|slide| {
            let mut text = file.text(&slide.target)?;
            for relation in file.relations(&slide.target)? {
                let heading = match &*relation.kind {
                    "notesSlide" => "Нотатки до слайда:\n",
                    "diagramData" => "",
                    _ => continue,
                };
                add(&mut text, heading, &file.text(&relation.target)?);
            }
            Ok(text)
        })
        .collect()
}

fn add(text: &mut String, heading: &str, more: &str) {
    let more = more.trim();
    if !more.is_empty() {
        text.push('\n');
        text.push_str(heading);
        text.push_str(more);
    }
}

fn slide_ids(presentation: &str) -> Result<Vec<String>, String> {
    let mut reader = Reader::from_str(presentation);
    let mut ids = Vec::new();
    loop {
        match reader.read_event().map_err(broken)? {
            Event::Start(tag) | Event::Empty(tag) if tag.local_name().as_ref() == "sldId" => {
                // It has a plain `id` as well.
                let id = tag.attributes().flatten().find(|attribute| {
                    attribute.key.prefix().is_some() && attribute.key.local_name().as_ref() == "id"
                });
                ids.extend(id.map(|id| id.value.into_owned()));
            }
            Event::Eof => return Ok(ids),
            _ => {}
        }
    }
}

struct Relation {
    id: String,
    /// The last word of its type, such as `slide`.
    kind: String,
    target: String,
}

struct File<'a>(zip::ZipArchive<Cursor<&'a [u8]>>);

impl<'a> File<'a> {
    fn open(bytes: &'a [u8]) -> Result<Self, String> {
        zip::ZipArchive::new(Cursor::new(bytes))
            .map(Self)
            .map_err(broken)
    }

    fn read(&mut self, name: &str) -> Result<String, String> {
        let mut xml = String::new();
        self.0
            .by_name(name)
            .map_err(broken)?
            .take(MAX_PART)
            .read_to_string(&mut xml)
            .map_err(broken)?;
        if xml.len() as u64 == MAX_PART {
            return Err("Файл завеликий.".into());
        }
        Ok(xml)
    }

    fn text(&mut self, name: &str) -> Result<String, String> {
        text_of(&self.read(name)?)
    }

    fn main_part(&mut self) -> Result<String, String> {
        self.relations("")?
            .into_iter()
            .find(|relation| relation.kind == "officeDocument")
            .map(|relation| relation.target)
            .ok_or_else(|| broken(()))
    }

    /// What a part refers to, or the whole file if the name is empty.
    fn relations(&mut self, part: &str) -> Result<Vec<Relation>, String> {
        let (folder, name) = part.rsplit_once('/').unwrap_or(("", part));
        let list = format!("{folder}/_rels/{name}.rels");
        let list = list.trim_start_matches('/');
        // A part that refers to nothing has no list.
        if self.0.index_for_name(list).is_none() {
            return Ok(Vec::new());
        }
        let xml = self.read(list)?;
        let mut reader = Reader::from_str(&xml);
        let mut relations = Vec::new();
        loop {
            match reader.read_event().map_err(broken)? {
                Event::Start(tag) | Event::Empty(tag)
                    if tag.local_name().as_ref() == "Relationship"
                        && attribute(&tag, "TargetMode").as_deref() != Some("External") =>
                {
                    let get = |name| attribute(&tag, name).unwrap_or_default();
                    let kind = get("Type");
                    relations.push(Relation {
                        id: get("Id"),
                        kind: kind.rsplit('/').next().unwrap_or_default().to_string(),
                        target: resolve(folder, &get("Target")),
                    });
                }
                Event::Eof => return Ok(relations),
                _ => {}
            }
        }
    }
}

/// The full name of a part that is given relative to a folder.
fn resolve(folder: &str, target: &str) -> String {
    let mut path: Vec<&str> = match target.strip_prefix('/') {
        Some(_) => Vec::new(),
        None => folder.split('/').collect(),
    };
    for step in target.split('/') {
        if step == ".." {
            path.pop();
        } else {
            path.push(step);
        }
    }
    path.retain(|step| !matches!(*step, "" | "."));
    path.join("/")
}
