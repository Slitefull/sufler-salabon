use std::cell::RefCell;

use anthropic::{transport::mock::MockHttpClient, types::messages::Message};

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
fn a_few_words_are_enough_to_choose_an_answer() {
    let mut material = material();
    let answers = &mut material.learned.as_mut().unwrap().lesson.answers;
    answers[0].question = "Як оцінюють точність алгоритму імітації?".into();
    answers[1].question = "Як оцінюють складність алгоритму імітації?".into();
    let mock = MockHttpClient::new();
    let prompter = Prompter::new([mock.client(), mock.client()], &material);
    let chosen = |reply: &str| match prompter.read(reply) {
        Reply::Prepared(answer) => Some(answer.question.clone()),
        _ => None,
    };
    assert_eq!(chosen("# Як оцінюють"), None);
    assert_eq!(chosen("# Як оцінюють скл"), None);
    assert!(
        chosen("# Як оцінюють складність ал")
            .unwrap()
            .contains("складність")
    );
    let slip = "# Як оцінюють точність алгоритма імітації?\n";
    assert!(chosen(slip).unwrap().contains("точність"));
    let made_up = "# Як оцінюють швидкість алгоритму імітації?\n";
    assert_eq!(chosen(made_up), None);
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
    assert!(prompter.system.text.contains("Медиана"));
}
