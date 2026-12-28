//! Word and PowerPoint files are archives of XML parts that name each other in lists of relations.

use std::io::{Cursor, Read};

use quick_xml::{Reader, events::Event};

use super::{
    Content,
    xml::{attribute, broken, text_of},
};
use crate::material::{PICTURE, Picture};

/// Far more than the text of any real document. A small archive can unpack to gigabytes.
const MAX_PART: u64 = 100_000_000;

/// A Word file, with its footnotes and diagrams at the end.
pub fn document(bytes: &[u8]) -> Result<Content, String> {
    let mut file = File::open(bytes)?;
    let main = file.main_part()?;
    file.content(&main)
}

/// The slides in the order of the show, each with its diagrams and the speaker's notes.
pub fn slides(bytes: &[u8]) -> Result<Vec<Content>, String> {
    let mut file = File::open(bytes)?;
    let main = file.main_part()?;
    let parts = file.relations(&main)?;
    slide_ids(&file.read(&main)?)?
        .into_iter()
        .filter_map(|id| parts.iter().find(|part| part.id == id))
        .map(|slide| file.content(&slide.target))
        .collect()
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

    fn read_bytes(&mut self, name: &str) -> Result<Vec<u8>, String> {
        let mut bytes = Vec::new();
        self.0
            .by_name(name)
            .map_err(broken)?
            .take(MAX_PART)
            .read_to_end(&mut bytes)
            .map_err(broken)?;
        if bytes.len() as u64 == MAX_PART {
            return Err("Файл завеликий.".into());
        }
        Ok(bytes)
    }

    fn read(&mut self, name: &str) -> Result<String, String> {
        String::from_utf8(self.read_bytes(name)?).map_err(broken)
    }

    /// The text and pictures of a part, and of what is shown together with it.
    fn content(&mut self, part: &str) -> Result<Content, String> {
        let relations = self.relations(part)?;
        let mut content = self.text(part, &relations)?;
        for relation in &relations {
            let heading = match &*relation.kind {
                "footnotes" | "endnotes" => "Виноски:\n",
                "notesSlide" => "Нотатки до слайда:\n",
                "diagramData" => "",
                _ => continue,
            };
            content.add(heading, self.text(&relation.target, &[])?);
        }
        Ok(content)
    }

    fn text(&mut self, part: &str, relations: &[Relation]) -> Result<Content, String> {
        let mut content = Content::default();
        let text = text_of(&self.read(part)?)?;
        // Every other piece is the name of a picture.
        for (index, piece) in text.split(PICTURE).enumerate() {
            if index % 2 == 0 {
                content.text.push_str(piece);
                continue;
            }
            let relation = relations.iter().find(|relation| relation.id == piece);
            let bytes = relation.and_then(|relation| self.read_bytes(&relation.target).ok());
            match bytes.and_then(|bytes| Picture::new(&bytes)) {
                Some(picture) => {
                    content.text.push(PICTURE);
                    content.pictures.push(picture);
                }
                None => content.is_partial = true,
            }
        }
        Ok(content)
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
