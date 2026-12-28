use std::{cell::RefCell, convert::Infallible};

use anthropic::{
    transport::{Body, mock::MockHttpClient},
    types::messages::Message,
};
use futures_util::{StreamExt, stream};
use serde_json::json;
use tokio::time::Instant;
use tokio_tungstenite::tungstenite::http;

use super::*;
use crate::{
    claude::tests::{material, turn},
    material::Language,
};

async fn reply(text: &str) -> (Result<Option<String>, String>, Vec<String>) {
    let mock = MockHttpClient::new();
    mock.push_message_stream(Message::mock(text));
    let shown = RefCell::new(Vec::new());
    let result = Prompter::new([mock.client(), mock.client()], &material())
        .answer(&[turn(0, "Що таке пропозиція")], |text| {
            shown.borrow_mut().push(text.to_string());
        })
        .await;
    (result, shown.into_inner())
}

#[tokio::test]
async fn a_question_shows_its_prepared_answer() {
    let expected = "Що таке пропозиція? Ось відповідь.\n- Перше\n- Друге\n@ Лекція, с. 1";
    for text in [
        "# Що таке пропозиція?",
        "#Що таке пропозиція",
        "# Що таке пропозиція?\nЦя відповідь є серед підготовлених.",
    ] {
        let (answer, shown) = reply(text).await;
        assert_eq!(answer.unwrap().unwrap(), expected, "{text}");
        assert!(shown.is_empty(), "the code itself is never shown");
    }
}

#[test]
fn only_the_whole_question_chooses_an_answer() {
    let mut material = material();
    let answers = &mut material.learned.as_mut().unwrap().lesson.answers;
    answers[0].question = "Що таке еластичність попиту за ціною?".into();
    answers[1].question = "0-гіпотеза: що це таке?".into();
    let mock = MockHttpClient::new();
    let prompter = Prompter::new([mock.client(), mock.client()], &material);
    let chosen = |reply: &str| match prompter.read(reply) {
        Reply::Prepared(answer) => answer.question.clone(),
        Reply::Unclear => "unclear".into(),
        Reply::Unknown => "unknown".into(),
        Reply::Nothing => "nothing".into(),
        Reply::Written(..) => "written".into(),
    };
    assert_eq!(chosen("# Що таке еластичність попиту за"), "unclear");
    let slip = "# Що таке еластичність попита за ціною?\n";
    assert!(chosen(slip).ends_with("за ціною?"));
    let made_up = "# Що таке еластичність попиту за доходом?\n";
    assert_eq!(chosen(made_up), "unknown");
    assert!(chosen("# 0-гіпотеза: що це таке?\n").starts_with("0-гіпотеза"));
    assert_eq!(chosen("#0\n"), "nothing");
}

/// The beginning of a reply, after which the connection stays open and silent.
fn stuck(text: &str) -> http::Response<Body> {
    let events = [
        json!({ "type": "message_start", "message": Message::mock("") }),
        json!({ "type": "content_block_start", "index": 0,
                "content_block": { "type": "text", "text": "" } }),
        json!({ "type": "content_block_delta", "index": 0,
                "delta": { "type": "text_delta", "text": text } }),
    ];
    let events = events.map(|event| {
        let name = event["type"].as_str().unwrap().to_string();
        Ok::<_, Infallible>(format!("event: {name}\ndata: {event}\n\n"))
    });
    http::Response::builder()
        .header("content-type", "text/event-stream")
        .body(Body::from_stream(
            stream::iter(events).chain(stream::pending()),
        ))
        .unwrap()
}

/// Asks with the time limits of the real client, which the mock's own one would cut to nothing.
async fn ask_in_time(mock: &MockHttpClient) -> (Result<Option<String>, String>, Duration) {
    let client = Client::builder()
        .api_key("test")
        .http_client(mock.clone())
        .build()
        .unwrap();
    let started = Instant::now();
    let answer = Prompter::new([client.clone(), client], &material())
        .answer(&[turn(0, "Що таке попит")], |_| {})
        .await;
    (answer, started.elapsed())
}

#[tokio::test(start_paused = true)]
async fn a_reply_that_gets_stuck_is_asked_for_again() {
    for beginning in ["#", "#new\nПопит – це"] {
        let mock = MockHttpClient::new();
        mock.push_response(stuck(beginning));
        mock.push_message_stream(Message::mock("#new\nПовна відповідь."));
        let (answer, time) = ask_in_time(&mock).await;
        assert_eq!(answer.unwrap().unwrap(), "Повна відповідь.");
        assert!(time < LONGEST_PAUSE + Duration::from_secs(3), "{time:?}");
    }
}

#[tokio::test(start_paused = true)]
async fn a_busy_service_is_not_waited_for() {
    let mock = MockHttpClient::new();
    for _ in 0..4 {
        let error = json!({ "type": "error",
            "error": { "type": "rate_limit_error", "message": "slow down" } });
        mock.push_response(
            http::Response::builder()
                .status(429)
                .header("retry-after", "45")
                .body(Body::from(error.to_string()))
                .unwrap(),
        );
    }
    let (answer, time) = ask_in_time(&mock).await;
    assert!(answer.unwrap_err().contains("Забагато запитів"));
    assert!(time < BEGINS_WITHIN, "{time:?}");
}

#[tokio::test]
async fn a_line_of_code_is_not_a_source() {
    let expected = "Анотація стоїть перед методом:\n@Override\npublic String name()\n@ Лекція";
    let (answer, shown) = reply(&format!("#new\n{expected}")).await;
    assert_eq!(answer.unwrap().unwrap(), expected);
    assert!(shown.iter().all(|text| expected.starts_with(text)));
}

#[tokio::test]
async fn an_empty_answer_is_asked_for_only_twice() {
    let mock = MockHttpClient::new();
    mock.push_message_stream(Message::mock("#new"));
    mock.push_message_stream(Message::mock("#new"));
    let answer = Prompter::new([mock.client(), mock.client()], &material())
        .answer(&[turn(0, "Що таке попит")], |_| {})
        .await;
    assert!(answer.is_err());
}

#[tokio::test]
async fn a_made_up_choice_gets_a_written_answer() {
    let mock = MockHttpClient::new();
    mock.push_message_stream(Message::mock("# Що таке попит на працю?"));
    mock.push_message_stream(Message::mock("#new\nЦе потреба фірм у працівниках."));
    let answer = Prompter::new([mock.client(), mock.client()], &material())
        .answer(&[turn(0, "А на працю?")], |_| {})
        .await;
    assert_eq!(answer.unwrap().unwrap(), "Це потреба фірм у працівниках.");
    assert_eq!(mock.requests().len(), 2);
}

#[tokio::test]
async fn small_talk_gets_a_plain_reply() {
    let expected = "Привіт! Так, я готовий, починаймо.";
    for code in ["#new talk", "`#new talk`"] {
        let (answer, shown) = reply(&format!("{code}\n{expected}")).await;
        assert_eq!(answer.unwrap().unwrap(), expected);
        assert!(shown.iter().all(|text| expected.starts_with(text)));
    }
}

#[tokio::test]
async fn zero_means_no_answer() {
    assert_eq!(reply("#0").await.0, Ok(None));
}

#[tokio::test]
async fn a_written_answer_grows_on_screen() {
    let expected = "Це бажання купити.\n- Перше\n@ Лекція";
    for text in [format!("#new\n{expected}"), expected.to_string()] {
        let (answer, shown) = reply(&text).await;
        assert_eq!(answer.unwrap().unwrap(), expected);
        assert!(shown.len() > 1);
        assert!(
            shown
                .iter()
                .all(|text| expected.starts_with(text.trim_end()))
        );
        assert!(shown.windows(2).all(|pair| pair[1].starts_with(&pair[0])));
    }
}

#[tokio::test]
async fn only_a_real_source_is_shown() {
    let ask = async |material: &Material, source: &str| {
        let mock = MockHttpClient::new();
        let text = format!("#new\nЦе бажання купити.\n- Перше\n@ {source}");
        mock.push_message_stream(Message::mock(text));
        let shown = RefCell::new(Vec::new());
        let answer = Prompter::new([mock.client(), mock.client()], material)
            .answer(&[turn(0, "Що таке попит")], |text| {
                shown.borrow_mut().push(text.to_string());
            })
            .await;
        assert!(shown.into_inner().iter().all(|text| !text.contains('@')));
        answer.unwrap().unwrap()
    };
    let mut material = material();
    let alone = "Це бажання купити.\n- Перше";
    assert_eq!(
        ask(&material, "Лекція, с. 1").await,
        format!("{alone}\n@ Лекція, с. 1")
    );
    assert_eq!(ask(&material, "-").await, alone);
    assert_eq!(ask(&material, "Підручник, с. 7").await, alone);

    for answer in &mut material.learned.as_mut().unwrap().lesson.answers {
        answer.source = None;
    }
    assert_eq!(ask(&material, "Лекція, с. 1").await, alone);
}

#[tokio::test]
async fn a_slow_question_is_asked_again() {
    let mock = MockHttpClient::new();
    mock.push_stall();
    mock.push_message_stream(Message::mock("# Що таке попит?"));
    // The mock's own client would give up on the stalled request at once and repeat it.
    let client = Client::builder()
        .api_key("test")
        .max_retries(0)
        .http_client(mock.clone())
        .build()
        .unwrap();
    let prompter = Prompter::new([client.clone(), client], &material());
    let turns = [turn(0, "Що таке попит")];
    let answer = tokio::time::timeout(ASK_AGAIN_AFTER * 3, prompter.answer(&turns, |_| {}))
        .await
        .expect("the second request answers");
    assert!(answer.unwrap().unwrap().starts_with("Що таке попит?"));
    let requests = mock.requests();
    assert_eq!(requests.len(), 2);
    assert_eq!(requests[0].json(), requests[1].json());
}

#[tokio::test]
async fn warm_up_and_questions_share_the_cached_part() {
    let mock = MockHttpClient::new();
    mock.push_message(Message::mock(""));
    mock.push_message_stream(Message::mock("# Що таке попит?"));
    let prompter = Prompter::new([mock.client(), mock.client()], &material());
    prompter.warm_up().await.unwrap();
    let mut turns = vec![turn(0, "Привіт"), turn(1, "Що таке попит")];
    turns[0].answer = Some("Вітаю".into());
    prompter.answer(&turns, |_| {}).await.unwrap();

    let requests = mock.requests();
    let (warm_up, question) = (requests[0].json(), requests[1].json());
    assert_eq!(warm_up["max_tokens"], 0);
    assert!(warm_up.get("stream").is_none_or(|stream| stream == false));
    for field in ["model", "system", "output_config", "thinking"] {
        assert_eq!(warm_up[field], question[field], "{field}");
    }
    let system = &question["system"][0];
    assert_eq!(system["cache_control"]["ttl"], "1h");
    let prompt = system["text"].as_str().unwrap();
    assert!(prompt.contains("Попит залежить від ціни"));
    assert!(prompt.contains("# Що таке пропозиція?"));
    let effects = "<effects>\nСхема 1: черга 2 повна, K1 цього не відчуває.\n</effects>";
    assert!(prompt.contains(effects));
    assert_eq!(
        question["messages"][0]["content"],
        "Earlier in the call:\nThey said: Привіт\nYou suggested: Вітаю\n\n\
         They have just said: Що таке попит"
    );
}

#[test]
fn answers_in_another_language_are_written_anew() {
    let mut material = material();
    material.language = Language::Russian;
    let mock = MockHttpClient::new();
    let prompter = Prompter::new([mock.client(), mock.client()], &material);
    assert!(prompter.answers.is_empty());
    assert!(prompter.system.text.contains("in Russian"));
    assert!(!prompter.system.text.contains("prepared"));
    // Facts serve in any language.
    assert!(prompter.system.text.contains("<effects>"));
    assert!(prompter.system.text.contains("Медиана"));
}
