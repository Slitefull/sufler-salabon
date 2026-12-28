use std::io::{Cursor, Write};

use base64::{Engine, prelude::BASE64_STANDARD};
use pdf_extract::{Dictionary, Document, Object, Stream, dictionary};
use zip::write::SimpleFileOptions;

use super::*;

/// An Office file. Each part comes with its relations as pairs of a kind and a target, and their
/// ids are `r0`, `r1` and so on.
type Part<'a> = (&'a str, String, &'a [(&'a str, &'a str)]);

fn archive(parts: &[Part]) -> Vec<u8> {
    let mut writer = zip::ZipWriter::new(Cursor::new(Vec::new()));
    let mut add = |name: &str, content: &str| {
        writer
            .start_file(name, SimpleFileOptions::default())
            .unwrap();
        writer.write_all(content.as_bytes()).unwrap();
    };
    let relations = |relations: &[(&str, &str)]| {
        let list: String = relations
            .iter()
            .enumerate()
            .map(|(n, (kind, target))| {
                format!(r#"<Relationship Id="r{n}" Type="http://x/{kind}" Target="{target}"/>"#)
            })
            .collect();
        format!("<Relationships>{list}</Relationships>")
    };
    add("_rels/.rels", &relations(&[("officeDocument", parts[0].0)]));
    for (name, content, related) in parts {
        add(name, content);
        if !related.is_empty() {
            let (folder, file) = name.rsplit_once('/').unwrap();
            add(&format!("{folder}/_rels/{file}.rels"), &relations(related));
        }
    }
    writer.finish().unwrap().into_inner()
}

fn word(body: &str) -> String {
    let xml = format!("<w:document><w:body>{body}</w:body></w:document>");
    let file = archive(&[("word/document.xml", xml, &[])]);
    read("Лекція.DOCX", &file).unwrap().text
}

#[test]
fn reads_word_paragraphs_with_entities() {
    let text = word(
        r#"
        <w:p><w:pPr><w:tabs><w:tab w:val="left"/></w:tabs></w:pPr>
            <w:r><w:t>Попит </w:t></w:r><w:r><w:t>&amp; пропозиція</w:t></w:r></w:p>
        <w:p><w:r><w:t>Ціна &lt; 5&#8372;</w:t><w:br/><w:t>далі</w:t></w:r></w:p>
        <w:p><w:r><w:t>економіко</w:t><w:noBreakHyphen/><w:t>математичний </w:t>
            <w:sym w:font="Symbol" w:char="F061"/><w:sym w:font="Symbol" w:char="F0A3"/></w:r></w:p>"#,
    );
    assert_eq!(
        text,
        "Попит & пропозиція\nЦіна < 5₴\nдалі\nекономіко-математичний α≤"
    );
}

#[test]
fn reads_each_word_only_once() {
    let text = word(
        "<w:p><w:r><mc:AlternateContent>
            <mc:Choice><w:p><w:r><w:t>напис</w:t></w:r></w:p></mc:Choice>
            <mc:Fallback><w:p><w:r><w:t>напис</w:t></w:r></w:p></mc:Fallback>
        </mc:AlternateContent></w:r></w:p>
        <w:moveFrom><w:r><w:t>речення</w:t></w:r></w:moveFrom>
        <w:moveTo><w:r><w:t>речення</w:t></w:r></w:moveTo>",
    );
    assert_eq!(text.matches("напис").count(), 1);
    assert_eq!(text.matches("речення").count(), 1);
}

#[test]
fn keeps_table_rows_together() {
    let cell = |text| format!("<w:tc><w:p><w:r><w:t>{text}</w:t></w:r></w:p></w:tc>");
    let row = |a, b| format!("<w:tr>{}{}</w:tr>", cell(a), cell(b));
    let table = format!("<w:tbl>{}{}</w:tbl>", row("рік", "ВВП"), row("2024", "7"));
    assert_eq!(word(&table), "рік\tВВП\n2024\t7");
}

#[test]
fn formulas_keep_their_meaning() {
    let r = |text: &str| format!("<m:r><m:t>{text}</m:t></m:r>");
    let formula = |inside: String| {
        let text = word(&format!(
            "<w:p><w:r><w:t>Формула: </w:t></w:r><m:oMath>{inside}</m:oMath></w:p>"
        ));
        text.strip_prefix("Формула: ").unwrap().to_string()
    };
    let fraction = |settings: &str, top: &str, bottom: &str| {
        format!(
            "<m:f><m:fPr>{settings}</m:fPr><m:num>{}</m:num><m:den>{}</m:den></m:f>",
            r(top),
            r(bottom)
        )
    };
    assert_eq!(
        formula(r("P(A)=") + &fraction("", "m", "n+1")),
        "P(A)=m/(n+1)"
    );
    let binomial = fraction(r#"<m:type m:val="noBar"/>"#, "n", "k");
    assert_eq!(
        formula(format!("<m:d><m:dPr/><m:e>{binomial}</m:e></m:d>")),
        "(n над k)"
    );
    let power = format!(
        "<m:sSup><m:e>{}</m:e><m:sup>{}</m:sup></m:sSup>",
        r("2"),
        r("10")
    );
    assert_eq!(formula(power + &r("=1024")), "2^10=1024");
    let root = format!(
        r#"<m:rad><m:radPr><m:degHide m:val="1"/></m:radPr><m:deg/><m:e>{}</m:e></m:rad>"#,
        fraction("", "2h", "g")
    );
    assert_eq!(formula(r("t=") + &root), "t=√((2h)/g)");
    let sum = format!(
        r#"<m:nary><m:naryPr><m:chr m:val="∑"/></m:naryPr>
           <m:sub>{}</m:sub><m:sup>{}</m:sup><m:e>{}</m:e></m:nary>"#,
        r("i=1"),
        r("n"),
        r("x")
    );
    assert_eq!(formula(sum), "∑_(i=1)^n x");
}

#[test]
fn reads_notes_and_a_main_part_with_another_name() {
    let paragraph = |text| format!("<w:document><w:p><w:t>{text}</w:t></w:p></w:document>");
    let file = archive(&[
        (
            "word/document2.xml",
            paragraph("текст"),
            &[("footnotes", "footnotes.xml"), ("styles", "styles.xml")],
        ),
        ("word/footnotes.xml", paragraph("виноска"), &[]),
    ]);
    assert_eq!(
        read("a.docx", &file).unwrap().text,
        "текст\n\nВиноски:\nвиноска"
    );
}

#[test]
fn reads_slides_in_the_order_of_the_show() {
    let slide = |text| {
        format!(
            r#"<p:sld><a:p><a:t>{text}</a:t></a:p>
               <a:p><a:fld type="slidenum"><a:t>77</a:t></a:fld></a:p></p:sld>"#
        )
    };
    let show = r#"<p:presentation><p:sldIdLst>
        <p:sldId id="256" r:id="r1"/><p:sldId id="257" r:id="r0"/>
    </p:sldIdLst></p:presentation>"#;
    let file = archive(&[
        (
            "ppt/presentation.xml",
            show.into(),
            &[
                ("slide", "slides/slide1.xml"),
                ("slide", "/ppt/slides/slide2.xml"),
            ],
        ),
        ("ppt/slides/slide1.xml", slide("показаний другим"), &[]),
        (
            "ppt/slides/slide2.xml",
            slide("показаний першим"),
            &[
                ("notesSlide", "../notesSlides/notesSlide1.xml"),
                ("diagramData", "../diagrams/data1.xml"),
            ],
        ),
        ("ppt/notesSlides/notesSlide1.xml", slide("сказати це"), &[]),
        ("ppt/diagrams/data1.xml", slide("схема"), &[]),
    ]);
    let slides = read("a.pptx", &file).unwrap();
    let lines: Vec<_> = slides
        .text
        .lines()
        .filter(|line| !line.is_empty())
        .collect();
    assert_eq!(
        lines,
        [
            "[слайд 1]",
            "показаний першим",
            "Нотатки до слайда:",
            "сказати це",
            "схема",
            "[слайд 2]",
            "показаний другим"
        ]
    );
    assert_eq!(slides.warning, None);
}

#[test]
fn page_numbers_skip_empty_pages_without_shifting() {
    let pages = |texts: &[&str]| {
        let page = |text: &&str| Content {
            text: text.to_string(),
            ..Content::default()
        };
        numbered("с.", texts.iter().map(page).collect()).text
    };
    assert_eq!(
        pages(&["перша сторінка", " \n", "третя сторінка"]).trim(),
        "[с. 1]\nперша сторінка\n\n[с. 3]\nтретя сторінка"
    );
    assert_eq!(pages(&["1", "2"]), "", "nothing but page numbers");
}

#[test]
fn keeps_the_place_of_a_picture() {
    let with = |body: &str, picture: &str| {
        let relations = [("image", "media/1.gif"), ("image", "media/2.svg")];
        let document = format!("<w:document>{body}</w:document>");
        let file = archive(&[
            ("word/document.xml", document, &relations),
            ("word/media/1.gif", picture.into(), &[]),
        ]);
        read("a.docx", &file).unwrap()
    };
    // The entity is the mark of a picture, and the vector copy of a picture isn't a second one.
    let body = r#"<w:p><w:t>4 завдання &#xfffc;</w:t></w:p>
        <w:p><w:drawing><a:blip r:embed="r0"><asvg:svgBlip r:embed="r1"/></a:blip></w:drawing></w:p>
        <w:p><w:pict><v:imagedata r:id="r0" o:title="x"/></w:pict><w:t>далі</w:t></w:p>"#;
    let gif = "GIF89a picture";
    let mut file = with(body, gif);
    let lines: Vec<_> = file.text.lines().map(str::trim).collect();
    assert_eq!(lines, ["4 завдання", "\u{fffc}", "\u{fffc}далі"]);
    let picture = Picture::new(gif.as_bytes()).unwrap();
    assert_eq!(picture.kind, "image/gif");
    assert_eq!(file.pictures, [picture.clone(), picture]);
    assert_eq!(file.warning, None);

    // What Claude saw stands where the picture was.
    file.pictures[0].seen = Some("P1 → T1".into());
    let text = file.full_text();
    let words: Vec<_> = text.split_whitespace().collect();
    assert_eq!(
        words.join(" "),
        "4 завдання <picture> P1 → T1 </picture> далі"
    );
    let (_, before, after) = file.unseen().next().unwrap();
    assert!(before.contains("4 завдання") && after == "далі");

    let only_picture = with(r#"<w:p><a:blip r:embed="r0"/></w:p>"#, gif);
    assert_eq!(only_picture.text, "\u{fffc}");
    let old_format = with(body, "WMF");
    let made_of_shapes = with("<w:p><w:t>схема</w:t><wps:cxnSp/></w:p>", gif);
    for file in [old_format, made_of_shapes] {
        assert!(file.pictures.is_empty());
        assert!(file.warning.unwrap().contains("збережи файл як PDF"));
    }
}

/// A PDF whose pages say their number, and a picture on the second one.
fn pdf_with_picture(pixels: Vec<u8>, width: i64) -> Vec<u8> {
    let mut document = Document::with_version("1.5");
    let parent = document.new_object_id();
    let font = document.add_object(dictionary! {
        "Type" => "Font", "Subtype" => "Type1", "BaseFont" => "Helvetica",
    });
    let picture = document.add_object(Stream::new(
        dictionary! {
            "Type" => "XObject", "Subtype" => "Image", "Width" => width, "Height" => 100,
            "ColorSpace" => "DeviceRGB", "BitsPerComponent" => 8,
        },
        pixels,
    ));
    let pages: Vec<Object> = ["first page text", "second page text", "third page text"]
        .iter()
        .enumerate()
        .map(|(index, text)| {
            let picture_command = if index == 1 { "/Im0 Do" } else { "" };
            let content = format!("BT /F0 12 Tf 50 700 Td ({text}) Tj ET {picture_command}");
            let content = document.add_object(Stream::new(Dictionary::new(), content.into()));
            let page = document.add_object(dictionary! {
                "Type" => "Page", "Parent" => parent, "Contents" => content,
                "MediaBox" => vec![0.into(), 0.into(), 595.into(), 842.into()],
                "Resources" => dictionary! {
                    "Font" => dictionary! { "F0" => font },
                    "XObject" => dictionary! { "Im0" => picture },
                },
            });
            page.into()
        })
        .collect();
    let count = pages.len() as i64;
    document.objects.insert(
        parent,
        dictionary! { "Type" => "Pages", "Kids" => pages, "Count" => count }.into(),
    );
    let catalog = document.add_object(dictionary! { "Type" => "Catalog", "Pages" => parent });
    document.trailer.set("Root", catalog);
    let mut bytes = Vec::new();
    document.save_to(&mut bytes).unwrap();
    bytes
}

#[test]
fn a_picture_does_not_break_a_pdf() {
    // These pixels read as a command that lacks its numbers.
    let pixels = b"w w w w w w ".to_vec();
    let file = read("a.pdf", &pdf_with_picture(pixels.clone(), 200)).unwrap();
    let text = &file.text;
    for part in ["[с. 1]", "first", "[с. 2]", "second", "[с. 3]", "third"] {
        assert!(text.contains(part), "{part} in {text}");
    }

    // The page with the picture goes along, and nothing of the other pages.
    assert_eq!(file.pictures.len(), 1);
    let (_, before, after) = file.unseen().next().unwrap();
    assert!(before.contains("second") && after.contains("third"));
    let page = BASE64_STANDARD.decode(&file.pictures[0].data).unwrap();
    let page = pdf::pages(&page).unwrap();
    assert_eq!(page.len(), 1);
    assert!(page[0].text.contains("second"));
    assert_eq!(page[0].pictures.len(), 1);

    let icon = read("a.pdf", &pdf_with_picture(pixels, 20)).unwrap();
    assert!(icon.pictures.is_empty());
}

#[test]
fn explains_what_is_wrong_with_a_file() {
    let error = |name, bytes: &[u8]| read(name, bytes).unwrap_err();
    assert!(error("a.doc", b"").contains("старому форматі"));
    assert!(error("a.png", b"").contains("не підходить"));
    assert!(error("без розширення", b"").contains("не підходить"));
    assert!(error("a.txt", b" \n ").contains("ні тексту, ні малюнків"));
    assert!(error("a.txt", &[0xff, 0x00, 0x01, 0x9f, 0x02]).contains("UTF-8"));
    assert!(error("a.docx", b"not a zip").contains("пошкоджений"));
    assert!(error("a.pdf", b"not a pdf").contains("PDF"));
    let deep = "<a>".repeat(100_000);
    assert!(error("a.docx", &archive(&[("a.xml", deep, &[])])).contains("пошкоджений"));
}

#[test]
fn reads_text_in_any_usual_encoding() {
    let expected = "Їжак № 5 – «це» ґава.\nHello";
    let utf16 = |to_bytes: fn(u16) -> [u8; 2]| -> Vec<u8> {
        expected.encode_utf16().flat_map(to_bytes).collect()
    };
    let little = utf16(u16::to_le_bytes);
    for bytes in [
        expected.as_bytes().to_vec(),
        format!("\u{feff}{expected}").into_bytes(),
        WINDOWS_1251.encode(expected).0.into_owned(),
        [vec![0xff, 0xfe], little.clone()].concat(),
        little,
        utf16(u16::to_be_bytes),
    ] {
        assert_eq!(read("a.txt", &bytes).unwrap().text, expected);
    }
}
