use std::cell::RefCell;

use anthropic::{
    transport::mock::MockHttpClient,
    types::{beta::messages::BetaMessage, shared::ErrorType},
};

use super::*;
use crate::material::{Answer, Language, Learned, Lesson, Picture};

pub fn material() -> Material {
    let answer = |question: &str| Answer {
        question: question.into(),
        opening: format!("{question} Ось відповідь."),
        points: vec!["Перше".into(), "Друге".into()],
        source: Some("Лекція, с. 1".into()),
    };
    Material {
        language: Language::Ukrainian,
        files: vec![File {
            name: "Лекція.pdf".into(),
            text: "[с. 1]\nПопит залежить від ціни.".into(),
            warning: None,
            pictures: Vec::new(),
        }],
        learned: Some(Learned {
            language: Language::Ukrainian,
            lesson: Lesson {
                topic: "Мікроекономіка".into(),
                terms: vec!["еластичність".into()],
                effects: vec!["Схема 1: черга 2 повна, K1 цього не відчуває.".into()],
                answers: vec![answer("Що таке попит?"), answer("Що таке пропозиція?")],
            },
        }),
    }
}

pub fn turn(id: u32, heard: &str) -> Turn {
    Turn {
        id,
        heard: heard.into(),
        answer: None,
    }
}

#[tokio::test]
async fn learning_counts_answers_as_they_arrive() {
    let lesson = material().learned.unwrap().lesson;
    let mock = MockHttpClient::new();
    mock.push_message_stream(BetaMessage::mock(serde_json::to_string(&lesson).unwrap()));
    let counts = RefCell::new(Vec::new());
    let learned = learn(&mock.client(), &material(), |count| {
        counts.borrow_mut().push(count);
    })
    .await
    .unwrap();
    assert_eq!(learned, lesson);
    assert_eq!(counts.into_inner(), [1, 2]);

    let request = mock.requests()[0].clone();
    assert_eq!(
        request.header("anthropic-beta"),
        Some("server-side-fallback-2026-07-01")
    );
    let body = request.json();
    assert_eq!(body["fallbacks"], "default");
    assert_eq!(body["output_config"]["effort"], "high");
    let format = &body["output_config"]["format"];
    assert_eq!(format["type"], "json_schema");
    let required = format["schema"]["required"].as_array().unwrap();
    assert!(required.contains(&"effects".into()));
    let question = body["messages"][0]["content"].as_str().unwrap();
    assert!(question.contains("<file name=\"Лекція.pdf\">"));
    assert!(question.ends_with("Prepare the answers in Ukrainian."));
}

#[tokio::test]
async fn pictures_are_told_in_words() {
    let picture = |bytes: &[u8]| Picture::new(bytes).unwrap();
    let mut file = material().files.remove(0);
    file.text = "4 завдання\n\u{fffc}\n\u{fffc}\u{fffc}\u{fffc}".into();
    file.pictures = vec![
        picture(b"\x89PNG scheme"),
        picture(b"%PDF page"),
        picture(b"\x89PNG scheme"),
        picture(b"GIF89a broken"),
    ];
    let mock = MockHttpClient::new();
    mock.push_message_stream(BetaMessage::mock("P1 → T1\n"));
    mock.push_message_stream(BetaMessage::mock("-"));
    mock.push_api_error(400, ErrorType::InvalidRequest, "Could not process image");
    let seen = RefCell::new(Vec::new());
    let counts = RefCell::new(Vec::new());
    see(
        &mock.client(),
        &[file.clone()],
        |data, words| {
            seen.borrow_mut()
                .push((data.to_string(), words.to_string()))
        },
        |done, total| counts.borrow_mut().push((done, total)),
    )
    .await
    .unwrap();
    let data = |index: usize| file.pictures[index].data.clone();
    assert_eq!(
        seen.into_inner(),
        [(data(0), "P1 → T1".into()), (data(1), String::new())]
    );
    assert_eq!(counts.into_inner(), [(0, 3), (1, 3), (2, 3), (3, 3)]);

    let requests: Vec<_> = mock
        .requests()
        .iter()
        .map(|request| request.json())
        .collect();
    let shown = |index: usize| requests[index]["messages"][0]["content"].clone();
    assert_eq!(shown(0)[0]["type"], "image");
    assert_eq!(shown(0)[0]["source"]["media_type"], "image/png");
    assert_eq!(shown(0)[0]["source"]["data"], data(0));
    assert!(
        shown(0)[1]["text"]
            .as_str()
            .unwrap()
            .contains("4 завдання\n\n(here)")
    );
    assert_eq!(shown(1)[0]["type"], "document");

    // Without money the rest would fail too.
    let mock = MockHttpClient::new();
    for _ in 0..3 {
        mock.push_api_error(
            400,
            ErrorType::InvalidRequest,
            "Your credit balance is too low",
        );
    }
    let failed = see(&mock.client(), &[file], |_, _| {}, |_, _| {}).await;
    assert_eq!(failed.unwrap_err(), "На рахунку Claude скінчилися гроші.");
}

#[tokio::test]
async fn failures_are_explained() {
    let explained = async |status: u16, kind: ErrorType, message| {
        let mock = MockHttpClient::new();
        for _ in 0..5 {
            mock.push_api_error(status, kind.clone(), message);
        }
        check_key(&mock.client()).await.unwrap_err()
    };
    assert_eq!(
        explained(401, ErrorType::Authentication, "invalid x-api-key").await,
        "Claude не приймає цей ключ."
    );
    assert_eq!(
        explained(
            400,
            ErrorType::InvalidRequest,
            "Your credit balance is too low to access the Anthropic API"
        )
        .await,
        "На рахунку Claude скінчилися гроші."
    );
}
