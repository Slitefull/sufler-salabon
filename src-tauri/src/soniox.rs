//! Live speech recognition: https://soniox.com/docs/stt/api-reference/websocket-api

use std::collections::VecDeque;

use futures_util::{SinkExt, StreamExt};
use serde::Deserialize;
use serde_json::json;
use tokio::{
    net::TcpStream,
    time::{Duration, Instant, sleep, timeout},
};
use tokio_tungstenite::{
    MaybeTlsStream, WebSocketStream,
    tungstenite::{self, Bytes, Message, client::IntoClientRequest, http::HeaderValue},
};

use crate::material::Lesson;

#[cfg(test)]
mod tests;

pub const URL: &str = "wss://stt-rt.soniox.com/transcribe-websocket";
const MODEL: &str = "stt-rt-v6";
/// The service allows about 10,000 characters of context in all.
const MAX_TERM_CHARS: usize = 8_000;
/// Marks the end of an utterance.
const END: &str = "<end>";
const TIMEOUT: Duration = Duration::from_secs(5);
/// A dead connection is often silent, so it has to give a sign of life this often, and is given
/// up when one takes too long.
const PING_EVERY: Duration = Duration::from_secs(1);
const LATE: Duration = Duration::from_millis(2_500);
/// Sound is sent in pieces of a tenth of a second. A piece either arrives whole or is sent again, so
/// after an outage one big piece might never get through a slow connection.
const PIECE: usize = 3_200;
/// With more pieces on their way than this, old sound is being sent, and replies come later.
const CATCHING_UP: usize = 30;
/// The service keeps an interrupted stream for this long.
const KEPT: Duration = Duration::from_secs(20);
const RETRY_AFTER: Duration = Duration::from_millis(300);

#[derive(Debug, PartialEq)]
pub enum Error {
    /// Trying again won't help, such as a wrong key.
    Fatal(String),
    /// The service didn't accept something. If it happens at once, it will happen again.
    Refused(String),
    Lost(String),
}

impl Error {
    pub fn into_reason(self) -> String {
        match self {
            Self::Fatal(reason) | Self::Refused(reason) | Self::Lost(reason) => reason,
        }
    }
}

#[derive(Deserialize, Default, Debug)]
#[serde(default)]
pub struct Response {
    /// Set on messages about the stream itself, which carry no speech.
    r#type: Option<String>,
    tokens: Vec<Token>,
    finished: bool,
    seq: Option<u64>,
    error_code: Option<u16>,
    error_message: Option<String>,
    /// In `pong`.
    id: Option<u64>,
    /// In `reconnect` and `reconnected`.
    reconnect_token: Option<String>,
    reconnect_url: Option<String>,
    last_request: Option<u64>,
}

#[derive(Deserialize, Debug)]
struct Token {
    text: String,
    #[serde(default)]
    is_final: bool,
}

type Socket = WebSocketStream<MaybeTlsStream<TcpStream>>;

/// One stream of speech. When its connection drops, it can go on over a new one without losing
/// anything: https://soniox.com/docs/stt/rt/stream-reconnect
pub struct Stream {
    bearer: HeaderValue,
    socket: Socket,
    /// The service's offer to continue this stream later.
    offer: Option<Offer>,
    /// The number of the last response.
    received: u64,
    /// The number of the last piece of sound, and the pieces that may have to be sent again.
    sent: u64,
    unconfirmed: VecDeque<(u64, Bytes)>,
    /// The sign of life that is awaited: first the offer, then the replies to pings.
    awaited: Option<Ping>,
    pings: u64,
    next_ping: Instant,
    last_sign: Instant,
}

#[derive(Clone)]
struct Offer {
    url: String,
    token: String,
}

struct Ping {
    id: u64,
    /// The reply confirms the sound up to this number.
    sent: u64,
    due: Instant,
}

impl Stream {
    pub async fn open(
        url: &str,
        key: &str,
        sample_rate: u32,
        lesson: Option<&Lesson>,
    ) -> Result<Self, Error> {
        let bearer = format!("Bearer {key}")
            .parse()
            .map_err(|_| Error::Fatal("Ключ Soniox має недопустимі символи.".into()))?;
        let mut socket = connect(url, &bearer).await?;
        send(
            &mut socket,
            Message::text(start_message(sample_rate, lesson)),
        )
        .await?;
        let now = Instant::now();
        Ok(Self {
            bearer,
            socket,
            offer: None,
            received: 0,
            sent: 0,
            unconfirmed: VecDeque::new(),
            awaited: Some(Ping {
                id: 0,
                sent: 0,
                due: now + TIMEOUT,
            }),
            pings: 0,
            next_ping: now,
            last_sign: now,
        })
    }

    /// After a failure, a resume sends what is left of the sound.
    pub async fn send_audio(&mut self, pcm: &[u8]) -> Result<(), Error> {
        let old = self.unconfirmed.len();
        for piece in pcm.chunks(PIECE) {
            self.sent += 1;
            let piece = Bytes::copy_from_slice(piece);
            self.unconfirmed.push_back((self.sent, piece));
        }
        for (_, piece) in self.unconfirmed.range(old..) {
            send(&mut self.socket, Message::binary(piece.clone())).await?;
        }
        Ok(())
    }

    /// Notices a dead connection. Call this many times a second.
    pub async fn check(&mut self) -> Result<(), Error> {
        let now = Instant::now();
        match &self.awaited {
            Some(ping) if now > ping.due => {
                return Err(Error::Lost("Soniox перестав відповідати.".into()));
            }
            None if now >= self.next_ping => {}
            _ => return Ok(()),
        }
        self.pings += 1;
        let catching_up = self.unconfirmed.len() > CATCHING_UP;
        self.awaited = Some(Ping {
            id: self.pings,
            sent: self.sent,
            due: now + if catching_up { LATE * 3 } else { LATE },
        });
        self.next_ping = now + PING_EVERY;
        let ping = json!({ "type": "ping", "id": self.pings }).to_string();
        send(&mut self.socket, Message::text(ping)).await
    }

    /// Waits for the next response. Dropping the future early loses nothing.
    pub async fn next(&mut self) -> Result<Response, Error> {
        loop {
            let response = receive(&mut self.socket).await?;
            match response.r#type.as_deref() {
                Some("reconnect") => {
                    self.offer = response
                        .reconnect_url
                        .zip(response.reconnect_token)
                        .map(|(url, token)| Offer { url, token });
                    self.awaited = None;
                }
                Some("pong") => {
                    if let Some(ping) = self.awaited.take_if(|ping| response.id == Some(ping.id)) {
                        self.unconfirmed.retain(|(number, _)| *number > ping.sent);
                        self.last_sign = Instant::now();
                    }
                }
                Some(_) => {}
                None => {
                    self.received = response.seq.unwrap_or(self.received);
                    return Ok(response);
                }
            }
        }
    }

    pub fn can_resume(&self) -> bool {
        self.offer.is_some()
    }

    /// Goes on over a new connection. The service then sends the responses that were missed, and
    /// gets the sound that it missed.
    pub async fn resume(&mut self) -> Result<(), Error> {
        loop {
            match self.take_over().await {
                Err(Error::Lost(_)) if self.can_resume() && self.last_sign.elapsed() < KEPT => {
                    sleep(RETRY_AFTER).await;
                }
                result => return result,
            }
        }
    }

    async fn take_over(&mut self) -> Result<(), Error> {
        let Some(offer) = &mut self.offer else {
            return Err(Error::Lost("Немає зв'язку з Soniox.".into()));
        };
        let request = json!({
            "type": "reconnect",
            "reconnect_token": offer.token,
            "last_seq": self.received,
        });
        let greeting = async {
            let mut socket = connect(&offer.url, &self.bearer).await?;
            send(&mut socket, Message::text(request.to_string())).await?;
            let reply = receive(&mut socket).await?;
            Ok((socket, reply))
        };
        let greeted = timeout(TIMEOUT, greeting)
            .await
            .unwrap_or_else(|_| Err(Error::Lost("Soniox не відповідає.".into())));
        let (socket, reply) = match greeted {
            // This stream is over, but a new one may still work.
            Err(Error::Fatal(reason) | Error::Refused(reason)) => {
                self.offer = None;
                return Err(Error::Lost(reason));
            }
            greeted => greeted?,
        };
        if let Some(token) = reply.reconnect_token {
            offer.token = token;
        }
        // The old connection is dropped without a goodbye, which would end the stream.
        self.socket = socket;
        self.awaited = None;
        self.last_sign = Instant::now();
        let arrived = reply.last_request.unwrap_or(0);
        self.unconfirmed.retain(|(number, _)| *number > arrived);
        for (_, pcm) in &self.unconfirmed {
            send(&mut self.socket, Message::binary(pcm.clone())).await?;
        }
        Ok(())
    }
}

async fn connect(url: &str, bearer: &HeaderValue) -> Result<Socket, Error> {
    let mut request = url.into_client_request().map_err(lost)?;
    request
        .headers_mut()
        .insert("Authorization", bearer.clone());
    let connecting = tokio_tungstenite::connect_async(request);
    let (socket, _) = timeout(TIMEOUT, connecting)
        .await
        .map_err(|_| Error::Lost("Soniox не відповідає.".into()))?
        .map_err(|error| match error {
            tungstenite::Error::Http(response) => refused(response.status().as_u16(), None),
            error => lost(error),
        })?;
    Ok(socket)
}

async fn send(socket: &mut Socket, message: Message) -> Result<(), Error> {
    timeout(LATE, socket.send(message))
        .await
        .map_err(|_| Error::Lost("Інтернет не встигає передавати звук.".into()))?
        .map_err(lost)
}

async fn receive(socket: &mut Socket) -> Result<Response, Error> {
    loop {
        let message = socket
            .next()
            .await
            .ok_or_else(|| Error::Lost("Soniox закрив з'єднання.".into()))?
            .map_err(lost)?;
        let Message::Text(text) = message else {
            continue;
        };
        let response: Response = serde_json::from_str(&text)
            .map_err(|e| Error::Lost(format!("Незрозуміла відповідь Soniox: {e}")))?;
        return match response.error_code {
            Some(code) => Err(refused(code, response.error_message)),
            None => Ok(response),
        };
    }
}

/// Sends a moment of silence, because the service turns down a session without audio.
pub async fn check_key(url: &str, key: &str) -> Result<(), String> {
    let check = async {
        let mut stream = Stream::open(url, key, 16_000, None).await?;
        let silence = [0; 2 * PIECE];
        stream.send_audio(&silence).await?;
        send(&mut stream.socket, Message::text("")).await?;
        while !stream.next().await?.finished {}
        Ok(())
    };
    timeout(TIMEOUT * 2, check)
        .await
        .map_err(|_| "Soniox не відповідає.".to_string())?
        .map_err(Error::into_reason)
}

fn lost(error: tungstenite::Error) -> Error {
    Error::Lost(format!("Немає зв'язку з Soniox: {error}"))
}

fn refused(code: u16, message: Option<String>) -> Error {
    let details = message.unwrap_or_else(|| format!("код {code}"));
    match code {
        401 | 403 => Error::Fatal("Soniox не приймає цей ключ.".into()),
        402 => Error::Fatal("На рахунку Soniox скінчилися гроші.".into()),
        400 => Error::Refused(format!("Soniox відхилив запит: {details}")),
        _ => Error::Lost(format!("Збій Soniox: {details}")),
    }
}

fn start_message(sample_rate: u32, lesson: Option<&Lesson>) -> String {
    let mut message = json!({
        "model": MODEL,
        "audio_format": "pcm_s16le",
        "sample_rate": sample_rate,
        "num_channels": 1,
        "language_hints": ["uk", "ru"],
        "enable_reconnect": true,
        "enable_endpoint_detection": true,
        // Soniox's own starting point for quick replies.
        "endpoint_latency_adjustment_level": 2,
        "endpoint_sensitivity": 0.3,
        "max_endpoint_delay_ms": 1500,
    });
    if let Some(lesson) = lesson {
        let mut room = MAX_TERM_CHARS;
        let terms: Vec<_> = lesson
            .terms
            .iter()
            .take_while(|term| {
                let length = term.chars().count();
                let fits = length <= room;
                room = room.saturating_sub(length);
                fits
            })
            .collect();
        let topic: String = lesson.topic.chars().take(200).collect();
        message["context"] = json!({
            "general": [
                { "key": "setting", "value": "Університетський іспит" },
                { "key": "topic", "value": topic },
            ],
            "terms": terms,
        });
    }
    message.to_string()
}

#[derive(Debug, PartialEq)]
pub struct Heard {
    pub id: u32,
    pub text: String,
    /// The speaker has finished, and the text won't change any more.
    pub done: bool,
}

/// Puts utterances together from the tokens of the responses.
#[derive(Default)]
pub struct Transcript {
    id: u32,
    settled: String,
    shown: String,
}

impl Transcript {
    /// Ends the utterance when its stream is over, so that what was heard isn't left without an
    /// answer or joined to the next one.
    pub fn cut_off(&mut self) -> Option<Heard> {
        self.settled.clear();
        let text = std::mem::take(&mut self.shown);
        (!text.is_empty()).then(|| {
            self.id += 1;
            Heard {
                id: self.id - 1,
                text,
                done: true,
            }
        })
    }

    pub fn feed(&mut self, response: Response) -> Vec<Heard> {
        let mut heard = Vec::new();
        // Tokens that aren't final are sent again in full every time.
        let mut tentative = String::new();
        for token in response.tokens {
            if !token.is_final {
                tentative.push_str(&token.text);
            } else if token.text != END {
                self.settled.push_str(&token.text);
            } else if !self.settled.trim().is_empty() {
                heard.push(Heard {
                    id: self.id,
                    text: self.settled.trim().to_string(),
                    done: true,
                });
                self.id += 1;
                self.settled.clear();
                self.shown.clear();
            }
        }
        let text = format!("{}{tentative}", self.settled).trim().to_string();
        if !text.is_empty() && text != self.shown {
            self.shown.clone_from(&text);
            heard.push(Heard {
                id: self.id,
                text,
                done: false,
            });
        }
        heard
    }
}
