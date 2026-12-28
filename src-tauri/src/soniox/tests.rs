use tokio::net::TcpListener;

use super::*;

fn response(tokens: &[(&str, bool)]) -> Response {
    let tokens: Vec<_> = tokens
        .iter()
        .map(|(text, is_final)| json!({ "text": text, "is_final": is_final }))
        .collect();
    serde_json::from_value(json!({ "tokens": tokens, "total_audio_proc_ms": 5 })).unwrap()
}

fn heard(id: u32, text: &str, done: bool) -> Heard {
    Heard {
        id,
        text: text.into(),
        done,
    }
}

#[test]
fn builds_an_utterance_from_changing_guesses() {
    let mut transcript = Transcript::default();
    assert_eq!(
        transcript.feed(response(&[("Що", false), (" та", false)])),
        [heard(0, "Що та", false)]
    );
    assert_eq!(
        transcript.feed(response(&[("Що", true), (" таке", false)])),
        [heard(0, "Що таке", false)]
    );
    assert_eq!(
        transcript.feed(response(&[(" таке", true), (" попит?", true)])),
        [heard(0, "Що таке попит?", false)]
    );
    assert_eq!(
        transcript.feed(response(&[("<end>", true)])),
        [heard(0, "Що таке попит?", true)]
    );
}

#[test]
fn one_response_can_end_an_utterance_and_start_the_next() {
    let mut transcript = Transcript::default();
    assert_eq!(
        transcript.feed(response(&[
            ("Так.", true),
            ("<end>", true),
            (" А", true),
            (" чому", false)
        ])),
        [heard(0, "Так.", true), heard(1, "А чому", false)]
    );
}

#[test]
fn silence_and_repeats_report_nothing() {
    let mut transcript = Transcript::default();
    assert_eq!(transcript.feed(response(&[("<end>", true)])), []);
    assert_eq!(transcript.feed(response(&[])), []);
    transcript.feed(response(&[("Так", false)]));
    assert_eq!(transcript.feed(response(&[("Так", false)])), []);
}

type Accepted = WebSocketStream<TcpStream>;

async fn accept(listener: &TcpListener) -> Accepted {
    let (stream, _) = listener.accept().await.unwrap();
    tokio_tungstenite::accept_async(stream).await.unwrap()
}

async fn reply(socket: &mut Accepted, message: serde_json::Value) {
    socket
        .send(Message::text(message.to_string()))
        .await
        .unwrap();
}

async fn message(socket: &mut Accepted) -> serde_json::Value {
    let text = socket.next().await.unwrap().unwrap().into_text().unwrap();
    serde_json::from_str(&text).unwrap()
}

async fn sound(socket: &mut Accepted, count: usize) -> Vec<u8> {
    let mut sound = Vec::new();
    while sound.len() < count {
        if let Message::Binary(pcm) = socket.next().await.unwrap().unwrap() {
            sound.extend(pcm);
        }
    }
    sound
}

async fn listen() -> (TcpListener, String) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("ws://{}", listener.local_addr().unwrap());
    (listener, url)
}

#[tokio::test]
async fn a_dropped_stream_goes_on_where_it_stopped() {
    let (listener, url) = listen().await;
    let (read, dropped) = tokio::sync::oneshot::channel();
    let service = async {
        let mut socket = accept(&listener).await;
        assert_eq!(message(&mut socket).await["enable_reconnect"], true);
        assert_eq!(sound(&mut socket, 4).await, [1, 2, 3, 4]);
        let offer = json!({ "type": "reconnect", "reconnect_token": "one", "reconnect_url": url });
        reply(&mut socket, offer).await;
        reply(&mut socket, json!({ "tokens": [], "seq": 1 })).await;
        dropped.await.unwrap();
        drop(socket);

        // The first new connection breaks too.
        drop(accept(&listener).await);
        let mut socket = accept(&listener).await;
        let expected = json!({ "type": "reconnect", "reconnect_token": "one", "last_seq": 1 });
        assert_eq!(message(&mut socket).await, expected);
        let taken = json!({ "type": "reconnected", "reconnect_token": "two", "last_request": 2 });
        reply(&mut socket, taken).await;
        assert_eq!(sound(&mut socket, 3).await, [3, 4, 5]);
        reply(&mut socket, json!({ "tokens": [], "seq": 2 })).await;
    };
    let client = async {
        let mut stream = Stream::open(&url, "key", 16_000, None).await.unwrap();
        for number in 1..=4 {
            stream.send_audio(&[number]).await.unwrap();
        }
        assert!(!stream.can_resume());
        assert_eq!(stream.next().await.unwrap().seq, Some(1));
        read.send(()).unwrap();
        assert!(matches!(stream.next().await, Err(Error::Lost(_))));
        stream.resume().await.unwrap();
        stream.send_audio(&[5]).await.unwrap();
        assert_eq!(stream.next().await.unwrap().seq, Some(2));
        assert_eq!(stream.offer.unwrap().token, "two");
    };
    tokio::join!(service, client);
}

#[tokio::test]
async fn a_refused_stream_is_not_asked_for_again() {
    let (listener, url) = listen().await;
    let service = async {
        let mut socket = accept(&listener).await;
        let offer = json!({ "type": "reconnect", "reconnect_token": "one", "reconnect_url": url });
        reply(&mut socket, offer).await;
        reply(&mut socket, json!({ "tokens": [], "seq": 1 })).await;
        let mut socket = accept(&listener).await;
        let refusal = json!({ "error_code": 400, "error_type": "reconnect_failed" });
        reply(&mut socket, refusal).await;
    };
    let client = async {
        let mut stream = Stream::open(&url, "key", 16_000, None).await.unwrap();
        stream.next().await.unwrap();
        let resumed = stream.resume().await;
        assert!(
            matches!(resumed, Err(Error::Lost(_))),
            "a new stream may work"
        );
        assert!(!stream.can_resume());
    };
    tokio::join!(service, client);
}

#[tokio::test]
async fn a_silent_connection_is_noticed() {
    let (listener, url) = listen().await;
    let service = async {
        let mut socket = accept(&listener).await;
        let offer = json!({ "type": "reconnect", "reconnect_token": "one", "reconnect_url": url });
        reply(&mut socket, offer).await;
        message(&mut socket).await;
        sound(&mut socket, 1).await;
        let ping = message(&mut socket).await;
        assert_eq!(ping["type"], "ping");
        reply(&mut socket, json!({ "type": "pong", "id": ping["id"] })).await;
        reply(&mut socket, json!({ "tokens": [], "seq": 1 })).await;
        reply(&mut socket, json!({ "tokens": [], "seq": 2 })).await;
        socket
    };
    let client = async {
        let mut stream = Stream::open(&url, "key", 16_000, None).await.unwrap();
        stream.send_audio(&[1]).await.unwrap();
        // The offer comes first, and pings make sense only after it.
        let mut answered = false;
        while !answered {
            stream.check().await.unwrap();
            let next = timeout(Duration::from_millis(50), stream.next()).await;
            answered = next.is_ok_and(|response| response.unwrap().seq == Some(1));
        }
        assert!(
            stream.unconfirmed.is_empty(),
            "the pong confirmed the sound"
        );

        let asked = Instant::now();
        let error = loop {
            if let Err(error) = stream.check().await {
                break error;
            }
            let _ = timeout(Duration::from_millis(50), stream.next()).await;
        };
        assert_eq!(error, Error::Lost("Soniox перестав відповідати.".into()));
        assert!(asked.elapsed() < PING_EVERY + LATE + Duration::from_millis(500));
    };
    let _ = tokio::join!(service, client);
}

#[tokio::test]
async fn checking_a_key_sends_some_audio() {
    let (listener, url) = listen().await;
    // Answers as the real service does.
    let service = async {
        let mut socket = accept(&listener).await;
        let mut audio = 0;
        loop {
            match socket.next().await.unwrap().unwrap() {
                Message::Binary(pcm) => audio += pcm.len(),
                Message::Text(text) if text.is_empty() => break,
                _ => {}
            }
        }
        let reply = if audio == 0 {
            json!({ "tokens": [], "error_code": 400, "error_message": "No audio received." })
        } else {
            json!({ "tokens": [], "finished": true })
        };
        socket.send(Message::text(reply.to_string())).await.unwrap();
    };
    let (checked, ()) = tokio::join!(check_key(&url, "key"), service);
    assert_eq!(checked, Ok(()));
}

#[test]
fn terms_stay_within_the_limit() {
    let lesson = Lesson {
        topic: "Т".repeat(500),
        terms: vec!["термін".repeat(100); 50],
        effects: Vec::new(),
        answers: vec![],
    };
    let message: serde_json::Value =
        serde_json::from_str(&start_message(48_000, Some(&lesson))).unwrap();
    assert_eq!(message["sample_rate"], 48_000);
    assert_eq!(message["context"]["terms"].as_array().unwrap().len(), 13);
    let context = message["context"].to_string();
    assert!(context.chars().count() < 10_000);

    let message: serde_json::Value = serde_json::from_str(&start_message(16_000, None)).unwrap();
    assert!(message.get("context").is_none());
}

#[test]
fn only_passing_failures_are_worth_a_retry() {
    assert!(matches!(refused(401, None), Error::Fatal(_)));
    assert!(matches!(refused(402, None), Error::Fatal(_)));
    assert!(matches!(refused(503, None), Error::Lost(_)));
    assert_eq!(
        refused(429, Some("slow down".into())),
        Error::Lost("Збій Soniox: slow down".into())
    );
}
