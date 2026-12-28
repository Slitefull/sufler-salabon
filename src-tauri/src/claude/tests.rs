use std::cell::RefCell;

use anthropic::{
    transport::mock::MockHttpClient,
    types::{beta::messages::BetaMessage, shared::ErrorType},
};

use super::*;
use crate::material::{Answer, Language, Learned, Lesson};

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
        }],
        learned: Some(Learned {
            language: Language::Ukrainian,
            lesson: Lesson {
                topic: "Мікроекономіка".into(),
                terms: vec!["еластичність".into()],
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
    assert_eq!(body["output_config"]["format"]["type"], "json_schema");
    let question = body["messages"][0]["content"].as_str().unwrap();
    assert!(question.contains("<file name=\"Лекція.pdf\">"));
    assert!(question.ends_with("Prepare the answers in Ukrainian."));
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
