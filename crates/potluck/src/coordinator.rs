//! The connection to the coordinator, which is made again whenever it
//! breaks.

use std::{collections::HashMap, time::Duration};

use anyhow::{Context, Result, anyhow, bail};
use futures_util::{SinkExt, Stream, StreamExt};
use potluck_protocol::{
    Answer, Question, SOCKET_PATH, SecretKey, ToCoordinator, ToMachine, Visit, challenge_text,
};
use tokio::{
    sync::{mpsc, oneshot},
    time,
};
use tokio_tungstenite::{
    connect_async,
    tungstenite::{self, Message, http::StatusCode},
};

/// The coordinator pings every twenty seconds. After this long without
/// one the connection is dead.
const SILENCE: Duration = Duration::from_secs(60);

const CONNECT_TIMEOUT: Duration = Duration::from_secs(20);
const ANSWER_TIMEOUT: Duration = Duration::from_secs(20);

/// How long to wait before connecting again: doubled each time, up to
/// the longest.
const FIRST_RETRY: Duration = Duration::from_secs(1);
const LONGEST_RETRY: Duration = Duration::from_secs(30);

/// What the coordinator says unasked.
#[derive(Debug)]
pub enum Event {
    /// Connected, for the first time or again.
    Connected,
    /// Anything but an answer.
    Said(ToMachine),
}

struct Asked {
    question: Question,
    answer: oneshot::Sender<Answer>,
}

#[derive(Clone)]
pub struct Coordinator {
    asks: mpsc::Sender<Asked>,
    says: mpsc::UnboundedSender<ToCoordinator>,
}

#[derive(Clone)]
pub struct Account {
    pub server: String,
    pub key: SecretKey,
    pub name: String,
}

impl Coordinator {
    /// Connect, and stay connected for as long as this value lives.
    pub fn connect(account: Account, events: mpsc::UnboundedSender<Event>) -> Self {
        let (asks, mut asked) = mpsc::channel(64);
        let (says, mut said) = mpsc::unbounded_channel();

        tokio::spawn(async move {
            let mut retry = FIRST_RETRY;
            loop {
                let started = time::Instant::now();
                match session(&account, Visit::Stay, &events, &mut asked, &mut said).await {
                    Ok(Ended::NobodyAsks) => return,
                    Err(error) => eprintln!(
                        "no connection to {}: {}. Trying again.",
                        account.server,
                        reason(&error)
                    ),
                }

                if started.elapsed() > LONGEST_RETRY {
                    retry = FIRST_RETRY;
                }
                time::sleep(retry).await;
                retry = (retry * 2).min(LONGEST_RETRY);
            }
        });

        Self { asks, says }
    }

    pub async fn ask(&self, question: Question) -> Result<Answer> {
        let (sender, answer) = oneshot::channel();
        let asked = Asked {
            question,
            answer: sender,
        };
        let exchange = async {
            self.asks.send(asked).await.ok()?;
            answer.await.ok()
        };

        time::timeout(ANSWER_TIMEOUT, exchange)
            .await
            .ok()
            .flatten()
            .context("the coordinator does not answer")
    }

    /// Say something that has no answer. While the connection is down,
    /// the message waits.
    pub fn say(&self, message: ToCoordinator) {
        let _ = self.says.send(message);
    }
}

enum Ended {
    NobodyAsks,
}

async fn session(
    account: &Account,
    visit: Visit,
    events: &mpsc::UnboundedSender<Event>,
    asked: &mut mpsc::Receiver<Asked>,
    said: &mut mpsc::UnboundedReceiver<ToCoordinator>,
) -> Result<Ended> {
    let url = format!("{}{SOCKET_PATH}", account.server.replacen("http", "ws", 1));
    let (mut socket, _) = time::timeout(CONNECT_TIMEOUT, connect_async(&url))
        .await
        .context("timed out")?
        .map_err(explain)?;

    // Prove the key.
    let ToMachine::Challenge { nonce } = receive(&mut socket).await? else {
        bail!("expected a challenge");
    };
    let hello = ToCoordinator::Hello {
        key: account.key.public(),
        signature: account.key.sign(&challenge_text(&nonce)),
        name: account.name.clone(),
        visit,
    };
    socket.send(text(&hello)?).await?;
    let ToMachine::Welcome { .. } = receive(&mut socket).await? else {
        bail!("expected a welcome");
    };
    // Only whoever stays connected listens for events.
    if events.send(Event::Connected).is_ok() {
        eprintln!("connected to {}", account.server);
    }

    let mut waiting: HashMap<u64, oneshot::Sender<Answer>> = HashMap::new();
    let mut next = 0;
    loop {
        tokio::select! {
            message = receive(&mut socket) => match message? {
                ToMachine::Answer { id, answer } => {
                    if let Some(sender) = waiting.remove(&id) {
                        let _ = sender.send(answer);
                    }
                }
                other => { let _ = events.send(Event::Said(other)); }
            },
            question = asked.recv() => {
                let Some(Asked { question, answer }) = question else {
                    return Ok(Ended::NobodyAsks);
                };
                next += 1;
                waiting.insert(next, answer);
                socket.send(text(&ToCoordinator::Ask { id: next, question })?).await?;
            }
            Some(message) = said.recv() => socket.send(text(&message)?).await?,
        }
    }
}

/// Why a connection ended, in words. A server that restarts or a proxy
/// that has had enough closes it without goodbye, which is nothing to
/// worry about and has long messages.
fn reason(error: &anyhow::Error) -> String {
    let closed = error.chain().any(|cause| {
        cause
            .downcast_ref::<std::io::Error>()
            .is_some_and(|error| CLOSED.contains(&error.kind()))
    });
    if closed || error.to_string().contains("without closing handshake") {
        return "it was closed".into();
    }
    format!("{error:#}")
}

const CLOSED: [std::io::ErrorKind; 2] = [
    std::io::ErrorKind::UnexpectedEof,
    std::io::ErrorKind::ConnectionReset,
];

/// A coordinator lets everybody connect and asks for the key afterwards,
/// so a 401 or a 403 is from a proxy in front of it.
fn explain(error: tungstenite::Error) -> anyhow::Error {
    let tungstenite::Error::Http(response) = &error else {
        return error.into();
    };
    let status = response.status();
    if status != StatusCode::UNAUTHORIZED && status != StatusCode::FORBIDDEN {
        return error.into();
    }

    anyhow!(
        "a proxy in front of the coordinator wants a login ({status}), \
         which a machine does not have: the address has to be public"
    )
}

type SocketResult = Result<Message, tokio_tungstenite::tungstenite::Error>;

/// The next message that is not a ping. Reading is what answers pings.
async fn receive(socket: &mut (impl Stream<Item = SocketResult> + Unpin)) -> Result<ToMachine> {
    loop {
        let message = time::timeout(SILENCE, socket.next())
            .await
            .context("silent for too long")?
            .context("the connection was closed")??;
        if let Message::Text(text) = message {
            return Ok(serde_json::from_str(&text)?);
        }
    }
}

fn text(message: &ToCoordinator) -> Result<Message> {
    Ok(Message::Text(serde_json::to_string(message)?.into()))
}

/// Connect, ask one thing, and leave. Somebody is waiting for this, so
/// the first thing that goes wrong is the answer.
pub async fn ask_once(account: Account, question: Question) -> Result<Answer> {
    let (events, _) = mpsc::unbounded_channel();
    let (asks, mut asked) = mpsc::channel(1);
    let (_says, mut said) = mpsc::unbounded_channel();
    let (sender, answer) = oneshot::channel();
    let _ = asks
        .send(Asked {
            question,
            answer: sender,
        })
        .await;

    let exchange = async {
        tokio::select! {
            answer = answer => answer.context("the coordinator does not answer"),
            ended = session(&account, Visit::Ask, &events, &mut asked, &mut said) => match ended {
                Ok(Ended::NobodyAsks) => bail!("the coordinator does not answer"),
                Err(error) => Err(error),
            },
        }
    };
    time::timeout(ANSWER_TIMEOUT, exchange)
        .await
        .context("the coordinator does not answer")?
        .with_context(|| format!("asking {}", account.server))
}

#[cfg(test)]
mod tests {
    use super::*;

    // A connection that ends without goodbye gets a short sentence, and any
    // other trouble keeps its own words.
    #[test]
    fn a_closed_connection_is_said_shortly() {
        let end = std::io::Error::new(std::io::ErrorKind::UnexpectedEof, "a long story");
        let closed = anyhow::Error::from(tungstenite::Error::Io(end));
        assert_eq!(reason(&closed), "it was closed");
        assert_eq!(reason(&anyhow!("timed out")), "timed out");
    }
    use tokio::{
        io::{AsyncReadExt, AsyncWriteExt},
        net::TcpListener,
    };

    // A proxy that wants a login answers 401 before the coordinator sees
    // anything. A command has to say so at once, and not try again until
    // it times out. The proxy here is a socket with that one answer.
    #[tokio::test]
    async fn a_refusal_ends_the_command() {
        const SOON: Duration = Duration::from_secs(5);

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let server = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move {
            loop {
                let (mut stream, _) = listener.accept().await.unwrap();
                let _ = stream.read(&mut [0; 4096]).await;
                let _ = stream
                    .write_all(b"HTTP/1.1 401 Unauthorized\r\ncontent-length: 0\r\n\r\n")
                    .await;
            }
        });

        let account = Account {
            server,
            key: SecretKey::from_bytes(&[7; 32]),
            name: "test".into(),
        };
        let error = time::timeout(SOON, ask_once(account, Question::Status))
            .await
            .expect("it kept trying")
            .unwrap_err();
        assert!(format!("{error:#}").contains("login"), "{error:#}");
    }
}
