use std::sync::mpsc;

use anthropic::{
    transport::mock::MockHttpClient,
    types::{messages::Message as Reply, shared::ErrorType},
};
use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use tokio::{
    net::{TcpListener, TcpStream},
    sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel},
    time::timeout,
};
use tokio_tungstenite::{
    WebSocketStream,
    tungstenite::{
        Message,
        handshake::server::{Request, Response},
    },
};

use super::*;
use crate::claude::tests::material;

/// Stands in for Soniox on this computer.
struct Server(TcpListener);

impl Server {
    async fn start() -> (Self, String) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("ws://{}", listener.local_addr().unwrap());
        (Self(listener), url)
    }

    /// Accepts a connection and returns it with its key and first message.
    async fn accept(&self) -> (WebSocketStream<TcpStream>, String, Value) {
        let (stream, _) = self.0.accept().await.unwrap();
        let mut key = String::new();
        let mut socket =
            tokio_tungstenite::accept_hdr_async(stream, |request: &Request, reply: Response| {
                key = request.headers()["authorization"].to_str().unwrap().into();
                Ok(reply)
            })
            .await
            .unwrap();
        let first = socket.next().await.unwrap().unwrap().into_text().unwrap();
        (socket, key, serde_json::from_str(&first).unwrap())
    }
}

async fn say(socket: &mut WebSocketStream<TcpStream>, tokens: &[(&str, bool)]) {
    let tokens: Vec<_> = tokens
        .iter()
        .map(|(text, is_final)| json!({ "text": text, "is_final": is_final }))
        .collect();
    let message = json!({ "tokens": tokens }).to_string();
    socket.send(Message::text(message)).await.unwrap();
}

fn call(url: String, mock: &MockHttpClient) -> (Call<impl Report>, UnboundedReceiver<Event>) {
    let (sender, events) = unbounded_channel();
    let material = material();
    let call = Call {
        soniox_url: url,
        soniox_key: "secret".into(),
        lesson: material.learned.clone().unwrap().lesson,
        prompter: Arc::new(Prompter::new([mock.client(), mock.client()], &material)),
        report: move |event| {
            let _ = sender.send(event);
        },
    };
    (call, events)
}

/// A sound source that plays what the test sends.
fn source() -> (Source, UnboundedSender<Sound>) {
    let (player, sound) = unbounded_channel();
    let _open = mpsc::channel().0;
    (Source { sound, _open }, player)
}

async fn next_event(events: &mut UnboundedReceiver<Event>) -> Event {
    loop {
        let event = timeout(Duration::from_secs(5), events.recv())
            .await
            .expect("an event in time")
            .expect("the call is running");
        if !matches!(event, Event::Level { .. }) {
            return event;
        }
    }
}

fn heard(id: u32, text: &str, done: bool) -> Event {
    Event::Heard {
        id,
        text: text.into(),
        done,
    }
}

#[tokio::test]
async fn a_question_gets_its_prepared_answer() {
    let (server, url) = Server::start().await;
    let mock = MockHttpClient::new();
    mock.push_message(Reply::mock(""));
    mock.push_message_stream(Reply::mock("#0"));
    mock.push_message_stream(Reply::mock("# Що таке попит?"));
    let (call, mut events) = call(url, &mock);
    let (source, player) = source();
    let running = tokio::spawn(call.run(source));

    let (mut socket, key, start) = server.accept().await;
    assert_eq!(key, "Bearer secret");
    assert_eq!(start["sample_rate"], 16_000);
    assert_eq!(start["context"]["terms"], json!(["еластичність"]));
    assert_eq!(next_event(&mut events).await, Event::Listening);

    // Sound arrives as 16-bit samples, and silence is filled in when nothing plays.
    let samples = Sound::Samples(vec![1.0; 1_600]);
    assert!(player.send(samples).is_ok());
    let loud = [0xff, 0x7f].repeat(1_600);
    let mut frames = Vec::new();
    while frames.len() < 4 {
        if let Message::Binary(frame) = socket.next().await.unwrap().unwrap() {
            frames.push(frame.to_vec());
        }
    }
    assert!(frames.contains(&loud));
    assert_eq!(frames.last().unwrap(), &vec![0; 3_200]);

    say(&mut socket, &[("Привіт", true), ("<end>", true)]).await;
    assert_eq!(next_event(&mut events).await, heard(0, "Привіт", true));
    assert_eq!(next_event(&mut events).await, Event::NoAnswer { id: 0 });

    say(&mut socket, &[("Що таке", false)]).await;
    assert_eq!(next_event(&mut events).await, heard(1, "Що таке", false));
    say(&mut socket, &[("Що таке попит?", true), ("<end>", true)]).await;
    assert_eq!(
        next_event(&mut events).await,
        heard(1, "Що таке попит?", true)
    );
    assert_eq!(
        next_event(&mut events).await,
        Event::Answer {
            id: 1,
            text: "Що таке попит? Ось відповідь.\n- Перше\n- Друге\n@ Лекція, с. 1".into(),
            done: true
        }
    );

    running.abort();
    let closed = timeout(Duration::from_secs(5), async {
        while let Some(Ok(_)) = socket.next().await {}
    });
    closed.await.expect("ending the call closes the connection");
    assert!(player.is_closed());
}

#[tokio::test]
async fn a_lost_connection_is_opened_again() {
    let (server, url) = Server::start().await;
    let mock = MockHttpClient::new();
    mock.push_message(Reply::mock(""));
    mock.push_message_stream(Reply::mock("#0"));
    let (call, mut events) = call(url, &mock);
    let (source, _player) = source();
    let running = tokio::spawn(call.run(source));

    let (socket, _, _) = server.accept().await;
    assert_eq!(next_event(&mut events).await, Event::Listening);
    drop(socket);
    assert!(matches!(
        next_event(&mut events).await,
        Event::Reconnecting { .. }
    ));

    let (mut socket, _, _) = server.accept().await;
    assert_eq!(next_event(&mut events).await, Event::Listening);
    say(&mut socket, &[("Далі", true), ("<end>", true)]).await;
    assert_eq!(next_event(&mut events).await, heard(0, "Далі", true));
    running.abort();
}

#[tokio::test]
async fn a_question_survives_a_dropped_connection() {
    let (server, url) = Server::start().await;
    let mock = MockHttpClient::new();
    mock.push_message(Reply::mock(""));
    mock.push_message_stream(Reply::mock("#0"));
    let (call, mut events) = call(url.clone(), &mock);
    let (source, _player) = source();
    let running = tokio::spawn(call.run(source));

    let (mut socket, _, _) = server.accept().await;
    assert_eq!(next_event(&mut events).await, Event::Listening);
    let offer = json!({ "type": "reconnect", "reconnect_token": "t", "reconnect_url": url });
    let offer = Message::text(offer.to_string());
    socket.send(offer).await.unwrap();
    say(&mut socket, &[("Що таке", true)]).await;
    assert_eq!(next_event(&mut events).await, heard(0, "Що таке", false));
    drop(socket);
    assert!(matches!(
        next_event(&mut events).await,
        Event::Reconnecting { .. }
    ));

    let (mut socket, key, first) = server.accept().await;
    assert_eq!(key, "Bearer secret");
    assert_eq!(first["type"], "reconnect");
    let taken = json!({ "type": "reconnected", "reconnect_token": "u", "last_request": 0 });
    let taken = Message::text(taken.to_string());
    socket.send(taken).await.unwrap();
    assert_eq!(next_event(&mut events).await, Event::Listening);
    say(&mut socket, &[(" попит?", true), ("<end>", true)]).await;
    assert_eq!(
        next_event(&mut events).await,
        heard(0, "Що таке попит?", true)
    );
    running.abort();
}

#[tokio::test]
async fn a_rejected_key_ends_the_call() {
    let (server, url) = Server::start().await;
    let mock = MockHttpClient::new();
    mock.push_message(Reply::mock(""));
    let (call, mut events) = call(url, &mock);
    let (source, _player) = source();
    tokio::spawn(call.run(source));

    let (mut socket, _, _) = server.accept().await;
    assert_eq!(next_event(&mut events).await, Event::Listening);
    let error = json!({ "error_code": 401, "error_message": "bad key" }).to_string();
    socket.send(Message::text(error)).await.unwrap();
    assert_eq!(
        next_event(&mut events).await,
        Event::Stopped {
            reason: "Soniox не приймає цей ключ.".into()
        }
    );
}

#[tokio::test]
async fn a_call_without_answers_ends_at_once() {
    let (_server, url) = Server::start().await;
    let mock = MockHttpClient::new();
    mock.push_api_error(401, ErrorType::Authentication, "invalid x-api-key");
    let (call, mut events) = call(url, &mock);
    let (source, _player) = source();
    tokio::spawn(call.run(source));
    assert_eq!(
        next_event(&mut events).await,
        Event::Stopped {
            reason: "Claude не приймає цей ключ.".into()
        }
    );
}

#[tokio::test]
async fn a_failed_device_does_not_cost_the_question() {
    let (server, url) = Server::start().await;
    let mock = MockHttpClient::new();
    mock.push_message(Reply::mock(""));
    mock.push_message_stream(Reply::mock("#0"));
    let (call, mut events) = call(url, &mock);
    let (source, player) = source();
    let running = tokio::spawn(call.run(source));

    let (mut socket, _, _) = server.accept().await;
    assert_eq!(next_event(&mut events).await, Event::Listening);
    say(&mut socket, &[("Що таке", true), (" попит?", false)]).await;
    assert_eq!(
        next_event(&mut events).await,
        heard(0, "Що таке попит?", false)
    );
    let reason = "Не знайшов динаміків чи навушників.".to_string();
    let _ = player.send(Sound::Failed(reason.clone()));
    assert_eq!(next_event(&mut events).await, Event::NoSound { reason });
    let _ = player.send(Sound::Restored);
    assert_eq!(next_event(&mut events).await, Event::Listening);

    // The same connection finishes the question.
    say(&mut socket, &[(" попит?", true), ("<end>", true)]).await;
    assert_eq!(
        next_event(&mut events).await,
        heard(0, "Що таке попит?", true)
    );
    running.abort();
}

#[tokio::test]
async fn a_question_cut_off_by_a_lost_connection_is_answered() {
    let (server, url) = Server::start().await;
    let mock = MockHttpClient::new();
    mock.push_message(Reply::mock(""));
    mock.push_message_stream(Reply::mock("# Що таке попит?"));
    mock.push_message_stream(Reply::mock("#0"));
    let (call, mut events) = call(url, &mock);
    let (source, _player) = source();
    let running = tokio::spawn(call.run(source));

    let (mut socket, _, _) = server.accept().await;
    assert_eq!(next_event(&mut events).await, Event::Listening);
    say(&mut socket, &[("Що таке", true), (" попит", false)]).await;
    assert_eq!(
        next_event(&mut events).await,
        heard(0, "Що таке попит", false)
    );
    drop(socket);
    assert_eq!(
        next_event(&mut events).await,
        heard(0, "Що таке попит", true)
    );
    // The answer and the message about the connection come in any order.
    let two = [next_event(&mut events).await, next_event(&mut events).await];
    let is_answer = |event: &Event| {
        matches!(
            event,
            Event::Answer {
                id: 0,
                done: true,
                ..
            }
        )
    };
    assert!(two.iter().any(is_answer), "{two:?}");

    // The next phrase isn't joined to it.
    let (mut socket, _, _) = server.accept().await;
    assert_eq!(next_event(&mut events).await, Event::Listening);
    say(&mut socket, &[("Чуєш?", true), ("<end>", true)]).await;
    assert_eq!(next_event(&mut events).await, heard(1, "Чуєш?", true));
    running.abort();
}

#[tokio::test]
async fn a_busy_claude_does_not_end_the_call() {
    let (server, url) = Server::start().await;
    let mock = MockHttpClient::new();
    for _ in 0..3 {
        mock.push_api_error(529, ErrorType::Overloaded, "Overloaded");
    }
    mock.push_message_stream(Reply::mock("#0"));
    let (call, mut events) = call(url, &mock);
    let (source, _player) = source();
    let running = tokio::spawn(call.run(source));

    let (mut socket, _, _) = server.accept().await;
    assert_eq!(next_event(&mut events).await, Event::Listening);
    while mock.requests().len() < 3 {
        tokio::task::yield_now().await;
    }
    say(&mut socket, &[("Далі", true), ("<end>", true)]).await;
    assert_eq!(next_event(&mut events).await, heard(0, "Далі", true));
    assert_eq!(next_event(&mut events).await, Event::NoAnswer { id: 0 });
    running.abort();
}
