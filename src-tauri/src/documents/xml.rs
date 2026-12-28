//! The text of a Word or PowerPoint part. Both keep it in `t` elements inside `p` paragraphs.
//! Formulas are written out in one line, because without their structure `m/n` becomes `mn`.

use quick_xml::{
    Reader, XmlVersion,
    events::{BytesStart, Event},
};

use crate::material::PICTURE;

/// Deeper than any real document, and safe for the stack.
const MAX_DEPTH: usize = 250;

pub fn broken<E>(_: E) -> String {
    "Файл пошкоджений або захищений паролем.".to_string()
}

pub fn attribute(tag: &BytesStart, name: &str) -> Option<String> {
    tag.attributes()
        .flatten()
        .find(|attribute| attribute.key.local_name().as_ref() == name)
        .and_then(|attribute| {
            let value = attribute.normalized_value(XmlVersion::Implicit1_0).ok()?;
            Some(value.into_owned())
        })
}

/// A picture stands in the text as the name of its relation between two `PICTURE`s. The name is
/// empty for a drawing made of shapes, which has no picture to show.
pub fn text_of(xml: &str) -> Result<String, String> {
    Ok(joined(&children(&mut Reader::from_str(xml), false, 0)?))
}

#[derive(Default)]
struct Element {
    name: String,
    text: String,
    /// The `val` of a setting, such as the kind of a fraction.
    value: Option<String>,
    /// The settings in an element whose name ends in `Pr`.
    settings: Vec<Element>,
}

fn joined(elements: &[Element]) -> String {
    elements.iter().map(|element| &*element.text).collect()
}

/// Reads up to the end of the element that has just begun.
fn children(
    reader: &mut Reader<&[u8]>,
    is_text: bool,
    depth: usize,
) -> Result<Vec<Element>, String> {
    if depth > MAX_DEPTH {
        return Err(broken(()));
    }
    let mut found = Vec::new();
    let add_text = |found: &mut Vec<Element>, text: String| {
        found.push(Element {
            text: text.replace(PICTURE, ""),
            ..Element::default()
        });
    };
    loop {
        match reader.read_event().map_err(broken)? {
            Event::Start(tag) => {
                let is_text = tag.local_name().as_ref() == "t";
                let inside = children(reader, is_text, depth + 1)?;
                found.push(element(&tag, inside));
            }
            Event::Empty(tag) => found.push(element(&tag, Vec::new())),
            Event::Text(part) if is_text => {
                add_text(&mut found, part.xml10_content().into_owned());
            }
            Event::GeneralRef(entity) if is_text => {
                if let Some(character) = entity.resolve_char_ref().map_err(broken)? {
                    add_text(&mut found, character.to_string());
                } else if let Some(known) = quick_xml::escape::resolve_xml_entity(&entity) {
                    add_text(&mut found, known.to_string());
                }
            }
            Event::End(_) | Event::Eof => return Ok(found),
            _ => {}
        }
    }
}

fn element(tag: &BytesStart, inside: Vec<Element>) -> Element {
    let name = tag.local_name().as_ref().to_string();
    let is_settings = name.ends_with("Pr");
    Element {
        text: if is_settings {
            String::new()
        } else {
            written(tag, &name, &inside)
        },
        value: attribute(tag, "val"),
        settings: if is_settings { inside } else { Vec::new() },
        name,
    }
}

fn written(tag: &BytesStart, name: &str, inside: &[Element]) -> String {
    let has = |name: &str| inside.iter().any(|element| element.name == name);
    let get = |name: &str| {
        let found = inside.iter().find(|element| element.name == name);
        found.map_or("", |element| element.text.trim())
    };
    let every = |name: &str, separator: &str| {
        let found = inside.iter().filter(|element| element.name == name);
        found
            .map(|element| element.text.trim())
            .collect::<Vec<_>>()
            .join(separator)
    };
    let setting = |name: &str, default: &str| {
        let mut settings = inside.iter().flat_map(|element| &element.settings);
        let found = settings.find(|setting| setting.name == name);
        found.map_or(default.to_string(), |setting| {
            setting.value.clone().unwrap_or_default()
        })
    };
    let picture = |name: &str| {
        format!(
            "{PICTURE}{}{PICTURE}",
            attribute(tag, name).unwrap_or_default()
        )
    };
    let below = |name| index('_', get(name));
    let above = |name| index('^', get(name));

    match name {
        // The same text for older programs, text that was moved away, and the slide number.
        "Fallback" | "moveFrom" | "fld" => String::new(),
        "p" => joined(inside) + "\n",
        "tc" => format!("{}\t", joined(inside).trim_end()),
        "tr" => format!("{}\n", joined(inside).trim_end()),
        "br" | "cr" => "\n".into(),
        "tab" | "ptab" => "\t".into(),
        "noBreakHyphen" => "-".into(),
        "blip" => picture("embed"),
        "imagedata" => picture("id"),
        // Arrows and charts.
        "cxnSp" | "chart" => picture("-"),
        "wsp" if has("cNvCnPr") => picture("-"),
        "sym" => symbol(tag).map(String::from).unwrap_or_default(),

        "f" if has("num") => {
            let (top, bottom) = (get("num"), get("den"));
            if setting("type", "bar") == "noBar" {
                format!("{top} над {bottom}")
            } else {
                format!("{}/{}", grouped(top), grouped(bottom))
            }
        }
        "sSup" => get("e").to_string() + &above("sup"),
        "sSub" => get("e").to_string() + &below("sub"),
        "sSubSup" => get("e").to_string() + &below("sub") + &above("sup"),
        "sPre" => below("sub") + &above("sup") + get("e"),
        "limLow" => get("e").to_string() + &below("lim"),
        "limUpp" => get("e").to_string() + &above("lim"),
        "rad" if get("deg").is_empty() => format!("√{}", grouped(get("e"))),
        "rad" => format!("√[{}]{}", get("deg"), grouped(get("e"))),
        "nary" => {
            let sign = setting("chr", "∫");
            format!("{sign}{}{} {}", below("sub"), above("sup"), get("e"))
        }
        "func" => format!("{} {}", get("fName"), get("e")),
        "d" if has("e") => {
            let inside = every("e", &setting("sepChr", "|"));
            format!(
                "{}{inside}{}",
                setting("begChr", "("),
                setting("endChr", ")")
            )
        }
        "acc" => get("e").to_string() + &setting("chr", "\u{302}"),
        "bar" if setting("pos", "bot") == "top" => get("e").to_string() + "\u{305}",
        "eqArr" => every("e", "; "),
        "mr" => every("e", ", "),
        "m" if has("mr") => format!("[{}]", every("mr", "; ")),
        _ => joined(inside),
    }
}

fn index(sign: char, text: &str) -> String {
    if text.is_empty() {
        String::new()
    } else {
        format!("{sign}{}", grouped(text))
    }
}

/// Brackets show where a part of a formula ends.
fn grouped(text: &str) -> String {
    if text.chars().count() <= 1 || text.chars().all(|c| c.is_ascii_digit()) {
        text.to_string()
    } else {
        format!("({text})")
    }
}

/// A character that is given by its place in a font. In the Symbol font these are Greek letters
/// and signs.
fn symbol(tag: &BytesStart) -> Option<char> {
    const CAPITAL: &str = "ΑΒΧΔΕΦΓΗΙϑΚΛΜΝΟΠΘΡΣΤΥςΩΞΨΖ";
    const SMALL: &str = "αβχδεφγηιϕκλμνοπθρστυϖωξψζ";
    const SIGNS: [(u32, char); 36] = [
        (0x22, '∀'),
        (0x24, '∃'),
        (0x2d, '−'),
        (0x5e, '⊥'),
        (0xa3, '≤'),
        (0xa5, '∞'),
        (0xab, '↔'),
        (0xac, '←'),
        (0xae, '→'),
        (0xb0, '°'),
        (0xb1, '±'),
        (0xb3, '≥'),
        (0xb4, '×'),
        (0xb5, '∝'),
        (0xb6, '∂'),
        (0xb7, '•'),
        (0xb8, '÷'),
        (0xb9, '≠'),
        (0xba, '≡'),
        (0xbb, '≈'),
        (0xc6, '∅'),
        (0xc7, '∩'),
        (0xc8, '∪'),
        (0xcc, '⊂'),
        (0xcd, '⊆'),
        (0xce, '∈'),
        (0xcf, '∉'),
        (0xd1, '∇'),
        (0xd5, '∏'),
        (0xd6, '√'),
        (0xd7, '⋅'),
        (0xd9, '∧'),
        (0xda, '∨'),
        (0xde, '⇒'),
        (0xe5, '∑'),
        (0xf2, '∫'),
    ];
    let code = u32::from_str_radix(&attribute(tag, "char")?, 16).ok()?;
    if attribute(tag, "font").as_deref() != Some("Symbol") {
        // Other fonts have pictures in the private area.
        return char::from_u32(code).filter(|c| !matches!(c, '\u{e000}'..='\u{f8ff}'));
    }
    let code = code & 0xff;
    match code {
        0x41..=0x5a => CAPITAL.chars().nth(code as usize - 0x41),
        0x61..=0x7a => SMALL.chars().nth(code as usize - 0x61),
        _ => SIGNS
            .iter()
            .find(|(place, _)| *place == code)
            .map(|(_, sign)| *sign)
            .or(char::from_u32(code).filter(char::is_ascii)),
    }
}
