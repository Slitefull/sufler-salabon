//! What the prompter has been given and what it has learned from it.

use std::{
    fs,
    io::{ErrorKind, Write},
    path::Path,
};

use base64::{Engine, prelude::BASE64_STANDARD};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// Enough for several textbooks while still fitting in one request to Claude.
const MAX_CHARS: usize = 1_000_000;
/// Reading a picture costs about 3 cents.
const MAX_PICTURES: usize = 100;
/// Stands in a text where a picture was.
pub const PICTURE: char = '\u{fffc}';

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Default, Debug)]
#[serde(rename_all = "lowercase")]
pub enum Language {
    #[default]
    Ukrainian,
    Russian,
}

impl Language {
    pub fn name(self) -> &'static str {
        match self {
            Self::Ukrainian => "Ukrainian",
            Self::Russian => "Russian",
        }
    }
}

#[derive(Serialize, Deserialize, Clone, PartialEq, Debug)]
pub struct File {
    pub name: String,
    /// Has a `PICTURE` for each of the pictures.
    pub text: String,
    #[serde(default)]
    pub warning: Option<String>,
    #[serde(default)]
    pub pictures: Vec<Picture>,
}

/// A picture, or a page of a PDF that holds more than its text.
#[derive(Serialize, Deserialize, Clone, PartialEq, Debug)]
pub struct Picture {
    /// Such as `image/png`.
    pub kind: String,
    /// In Base64.
    pub data: String,
    /// What Claude saw in it. Missing until Claude has looked, and empty for a mere decoration.
    pub seen: Option<String>,
}

impl Picture {
    /// `None` for a format that Claude doesn't open.
    pub fn new(bytes: &[u8]) -> Option<Self> {
        let kind = match bytes {
            [0x89, b'P', b'N', b'G', ..] => "image/png",
            [0xff, 0xd8, 0xff, ..] => "image/jpeg",
            [b'G', b'I', b'F', b'8', ..] => "image/gif",
            [
                b'R',
                b'I',
                b'F',
                b'F',
                _,
                _,
                _,
                _,
                b'W',
                b'E',
                b'B',
                b'P',
                ..,
            ] => "image/webp",
            [b'%', b'P', b'D', b'F', ..] => "application/pdf",
            _ => return None,
        };
        Some(Self {
            kind: kind.into(),
            data: BASE64_STANDARD.encode(bytes),
            seen: None,
        })
    }
}

impl File {
    /// The text with the pictures told in words.
    pub fn full_text(&self) -> String {
        let mut pictures = self.pictures.iter();
        let mut parts = self.text.split(PICTURE);
        let mut text = parts.next().unwrap_or_default().to_string();
        for part in parts {
            if let Some(seen) = pictures.next().and_then(|picture| picture.seen.as_deref())
                && !seen.is_empty()
            {
                text.push_str(&format!("\n<picture>\n{seen}\n</picture>\n"));
            }
            text.push_str(part);
        }
        text
    }

    /// The pictures that Claude hasn't seen yet, each with the text before and after it.
    pub fn unseen(&self) -> impl Iterator<Item = (&Picture, &str, &str)> {
        let places = self.text.match_indices(PICTURE);
        self.pictures
            .iter()
            .zip(places)
            .filter(|(picture, _)| picture.seen.is_none())
            .map(|(picture, (place, mark))| {
                let (before, after) = self.text.split_at(place);
                (picture, before, &after[mark.len()..])
            })
    }
}

// The comments below reach Claude as descriptions of the fields.
#[derive(Serialize, Deserialize, JsonSchema, Clone, PartialEq, Debug)]
pub struct Answer {
    /// The question, worded the way an examiner would ask it aloud.
    pub question: String,
    /// One sentence that already answers the question and can be read aloud first.
    pub opening: String,
    /// Three or four short points to continue with.
    pub points: Vec<String>,
    /// Where the material says it, such as «Лекція 4, с. 12». Null when the material doesn't state it.
    pub source: Option<String>,
}

impl Answer {
    /// The text format that live answers use too, so that the window has one way to show both.
    pub fn to_text(&self) -> String {
        let mut text = self.opening.clone();
        for point in &self.points {
            text.push_str("\n- ");
            text.push_str(point);
        }
        if let Some(source) = &self.source {
            text.push_str("\n@ ");
            text.push_str(source);
        }
        text
    }
}

#[derive(Serialize, Deserialize, JsonSchema, Clone, PartialEq, Debug)]
pub struct Lesson {
    /// The subject of the material in a few words.
    pub topic: String,
    /// Up to 100 names, terms and abbreviations from the material that speech recognition could mishear.
    pub terms: Vec<String>,
    /// What affects what in the schemes and models of the material, one case a line.
    #[serde(default)]
    #[schemars(!default)]
    pub effects: Vec<String>,
    pub answers: Vec<Answer>,
}

#[derive(Serialize, Deserialize, Clone, PartialEq, Debug)]
pub struct Learned {
    pub language: Language,
    pub lesson: Lesson,
}

#[derive(Serialize, Deserialize, Clone, PartialEq, Default, Debug)]
pub struct Material {
    pub language: Language,
    pub files: Vec<File>,
    /// Cleared when the files change, because the answers no longer match them.
    pub learned: Option<Learned>,
}

impl Material {
    /// Starts empty if there is nothing readable, and then says what happened to the old material.
    pub fn load(path: &Path) -> (Self, Option<String>) {
        let reason = match fs::read(path) {
            Ok(bytes) => match serde_json::from_slice(&bytes) {
                Ok(material) => return (material, None),
                Err(_) => "файл пошкоджений".to_string(),
            },
            Err(error) if error.kind() == ErrorKind::NotFound => return (Self::default(), None),
            Err(error) => error.to_string(),
        };
        // The next save would write over it, and the answers were paid for.
        let aside = path.with_extension("broken.json");
        let kept = match fs::rename(path, &aside) {
            Ok(()) => format!(" Старий файл збережено тут: {}", aside.display()),
            Err(_) => String::new(),
        };
        let problem = format!("Не вдалося прочитати збережений матеріал: {reason}.{kept}");
        (Self::default(), Some(problem))
    }

    pub fn save(&self, path: &Path) -> Result<(), String> {
        let failed = |e: std::io::Error| format!("Не вдалося зберегти матеріал: {e}");
        if let Some(folder) = path.parent() {
            fs::create_dir_all(folder).map_err(failed)?;
        }
        let bytes = serde_json::to_vec(self).map_err(|e| e.to_string())?;
        // Written aside first, so that a crash can't leave half a file.
        let draft = path.with_extension("tmp");
        let mut file = fs::File::create(&draft).map_err(failed)?;
        file.write_all(&bytes).map_err(failed)?;
        file.sync_all().map_err(failed)?;
        drop(file);
        fs::rename(&draft, path).map_err(failed)
    }

    /// Adds a file, or replaces the one with the same name.
    pub fn add(&mut self, mut file: File) -> Result<(), String> {
        let (old, others): (Vec<_>, Vec<_>) =
            (self.files.iter()).partition(|existing| existing.name == file.name);
        let room = others
            .iter()
            .map(|other| other.pictures.len())
            .sum::<usize>();
        let room = MAX_PICTURES.saturating_sub(room);
        if file.pictures.len() > room {
            file.warning = Some(format!(
                "малюнків забагато, прочитаю перші {room} з {}",
                file.pictures.len()
            ));
            file.pictures.truncate(room);
        }
        // What Claude has seen once needn't be paid for again.
        for picture in &mut file.pictures {
            let mut known = old.iter().flat_map(|old| &old.pictures);
            let known = known.find(|known| known.data == picture.data);
            picture.seen = known.and_then(|known| known.seen.clone());
        }
        let others: usize = others
            .iter()
            .map(|existing| existing.full_text().chars().count())
            .sum();
        if others + file.text.chars().count() > MAX_CHARS {
            return Err(format!(
                "«{}» не вміщується: разом файли мають бути до {MAX_CHARS} символів.",
                file.name
            ));
        }
        match self
            .files
            .iter_mut()
            .find(|existing| existing.name == file.name)
        {
            Some(existing) if *existing == file => return Ok(()),
            Some(existing) => *existing = file,
            None => self.files.push(file),
        }
        self.learned = None;
        Ok(())
    }

    /// Keeps what Claude saw in a picture, wherever that picture is.
    pub fn see(&mut self, data: &str, seen: &str) {
        for picture in self.files.iter_mut().flat_map(|file| &mut file.pictures) {
            if picture.data == data {
                picture.seen = Some(seen.into());
            }
        }
    }

    pub fn remove(&mut self, name: &str) {
        self.files.retain(|file| file.name != name);
        self.learned = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(name: &str, text: &str) -> File {
        File {
            name: name.into(),
            text: text.into(),
            warning: None,
            pictures: Vec::new(),
        }
    }

    fn learned() -> Material {
        Material {
            language: Language::Russian,
            files: vec![file("a.txt", "один")],
            learned: Some(Learned {
                language: Language::Ukrainian,
                lesson: Lesson {
                    topic: "Економіка".into(),
                    terms: vec!["ВВП".into()],
                    effects: Vec::new(),
                    answers: vec![],
                },
            }),
        }
    }

    #[test]
    fn changed_files_have_to_be_learned_again() {
        let mut material = learned();
        material.add(file("a.txt", "один")).unwrap();
        assert!(material.learned.is_some(), "the same file changes nothing");

        material.add(file("a.txt", "два")).unwrap();
        assert_eq!(material.files, [file("a.txt", "два")]);
        assert!(material.learned.is_none());

        let mut material = learned();
        material.remove("a.txt");
        assert!(material.files.is_empty() && material.learned.is_none());
    }

    #[test]
    fn answers_of_an_older_version_stay() {
        let mut saved = serde_json::to_value(learned()).unwrap();
        let lesson = saved["learned"]["lesson"].as_object_mut().unwrap();
        lesson.remove("effects").unwrap();
        assert_eq!(
            serde_json::from_value::<Material>(saved).unwrap(),
            learned()
        );
    }

    #[test]
    fn a_picture_is_seen_once() {
        let picture = |data: &str| Picture {
            kind: "image/png".into(),
            data: data.into(),
            seen: None,
        };
        let drawn = |text: &str, pictures: &[&str]| File {
            pictures: pictures.iter().map(|data| picture(data)).collect(),
            ..file("a.docx", text)
        };
        let mut material = Material::default();
        material
            .add(drawn("\u{fffc} і \u{fffc}", &["x", "y"]))
            .unwrap();
        material.see("x", "мережа");
        material.learned = learned().learned;
        material
            .add(drawn("\u{fffc} і \u{fffc}", &["x", "y"]))
            .unwrap();
        assert!(material.learned.is_some(), "the same file changes nothing");

        material
            .add(drawn("\u{fffc} та \u{fffc}", &["z", "x"]))
            .unwrap();
        assert!(material.learned.is_none());
        let unseen = material.files[0].unseen();
        let unseen: Vec<_> = unseen.map(|(picture, ..)| &*picture.data).collect();
        assert_eq!(unseen, ["z"]);
        assert!(
            material.files[0]
                .full_text()
                .contains("та \n<picture>\nмережа")
        );

        let many = vec!["x"; MAX_PICTURES + 1];
        material.add(drawn("багато", &many)).unwrap();
        assert_eq!(material.files[0].pictures.len(), MAX_PICTURES);
        let warning = material.files[0].warning.as_deref();
        assert_eq!(warning, Some("малюнків забагато, прочитаю перші 100 з 101"));
    }

    #[test]
    fn refuses_more_text_than_fits() {
        let mut material = Material::default();
        material
            .add(file("a.txt", &"а".repeat(MAX_CHARS - 1)))
            .unwrap();
        let error = material.add(file("b.txt", "бб")).unwrap_err();
        assert!(error.contains("b.txt"));
        assert_eq!(material.files.len(), 1);
        material.add(file("a.txt", "коротше")).unwrap();
    }

    #[test]
    fn survives_a_restart() {
        let folder = std::env::temp_dir().join(format!("sufler-material-{}", std::process::id()));
        let path = folder.join("material.json");
        assert_eq!(Material::load(&path), (Material::default(), None));
        learned().save(&path).unwrap();
        assert_eq!(Material::load(&path), (learned(), None));

        // What can't be read isn't written over.
        fs::write(&path, "{").unwrap();
        let (material, problem) = Material::load(&path);
        assert_eq!(material, Material::default());
        assert!(problem.unwrap().contains("material.broken.json"));
        material.save(&path).unwrap();
        let old = fs::read_to_string(folder.join("material.broken.json"));
        assert_eq!(old.unwrap(), "{");
        fs::remove_dir_all(folder).unwrap();
    }

    #[test]
    fn answers_name_their_source() {
        let mut answer = Answer {
            question: "Що таке попит?".into(),
            opening: "Попит - це готовність купити.".into(),
            points: vec!["Залежить від ціни".into()],
            source: Some("Лекція 1".into()),
        };
        assert_eq!(
            answer.to_text(),
            "Попит - це готовність купити.\n- Залежить від ціни\n@ Лекція 1"
        );
        answer.source = None;
        assert!(answer.to_text().ends_with("\n- Залежить від ціни"));
    }
}
