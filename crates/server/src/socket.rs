//! A machine's WebSocket.

use std::time::Duration;

use anyhow::{Context, Result, bail, ensure};
use axum::{
    body::Bytes,
    extract::{
        State, WebSocketUpgrade,
        ws::{Message, WebSocket},
    },
    response::Response,
};
use futures_util::{SinkExt, StreamExt};
use potluck_protocol::{EndpointId, ToCoordinator, ToMachine, Visit, challenge_text};
use rand::Rng;
use tokio::{sync::mpsc, time};

use crate::{App, now};

/// A machine that has been silent for this long is gone.
const SILENCE: Duration = Duration::from_secs(60);

/// How often to ask a silent machine for a sign of life.
const PING_EVERY: Duration = Duration::from_secs(20);

/// The longest message. A build's inputs are the longest thing said.
const MESSAGE_LIMIT: usize = 4 * 1024 * 1024;

pub async fn open(State(app): State<App>, upgrade: WebSocketUpgrade) -> Response {
    upgrade
        .max_message_size(MESSAGE_LIMIT)
        .on_upgrade(async move |socket| {
            if let Err(error) = serve(app, socket).await {
                eprintln!("a machine was disconnected: {error:#}");
            }
        })
}

async fn serve(app: App, mut socket: WebSocket) -> Result<()> {
    let (key, name, visit) = time::timeout(SILENCE, greet(&mut socket))
        .await
        .context("no hello")??;

    let (sender, mut outbox) = mpsc::unbounded_channel();
    let (connection, member) = app
        .pool()
        .connect(key, &name, visit, sender.clone(), now())?;
    sender.send(ToMachine::Welcome { member })?;
    // From here on the pool holds the only sender of a machine, so that
    // forgetting the machine closes its socket. A command is not in the
    // pool, and its sender is kept here.
    let answers = sender.downgrade();
    let _kept = match visit {
        Visit::Stay => {
            drop(sender);
            None
        }
        Visit::Ask => Some(sender),
    };

    let (mut sink, mut stream) = socket.split();
    let write = async {
        let mut ping = time::interval(PING_EVERY);
        loop {
            let message = tokio::select! {
                message = outbox.recv() => match message {
                    Some(message) => text(&message)?,
                    None => return Ok(()),
                },
                _ = ping.tick() => Message::Ping(Bytes::new()),
            };
            sink.send(message).await?;
        }
    };
    let read = async {
        loop {
            let message = time::timeout(SILENCE, stream.next())
                .await
                .context("silent for too long")?;
            // A command asks its question and is gone, without goodbye.
            let Some(Ok(message)) = message else {
                return Ok(());
            };
            if let Some(connection) = connection {
                app.pool().heard(key, connection, now());
            }
            let Message::Text(text) = message else {
                continue;
            };

            let message = serde_json::from_str(&text)?;
            if let Some(answer) = handle(&app, key, &name, message)? {
                let Some(sender) = answers.upgrade() else {
                    return Ok(());
                };
                sender.send(answer)?;
            }
        }
    };

    let result: Result<()> = tokio::select! {
        result = write => result,
        result = read => result,
    };
    if let Some(connection) = connection {
        app.pool().disconnect(key, connection, now())?;
    }
    result
}

/// Challenge the machine, and check that the key is the machine's own.
async fn greet(socket: &mut WebSocket) -> Result<(EndpointId, String, Visit)> {
    let nonce = format!("{:032x}", rand::rng().random::<u128>());
    let challenge = ToMachine::Challenge {
        nonce: nonce.clone(),
    };
    socket.send(text(&challenge)?).await?;

    while let Some(message) = socket.recv().await {
        let Message::Text(text) = message? else {
            continue;
        };
        let ToCoordinator::Hello {
            key,
            signature,
            name,
            visit,
        } = serde_json::from_str(&text)?
        else {
            bail!("the first message has to be a hello");
        };
        ensure!(
            key.verify(&challenge_text(&nonce), &signature).is_ok(),
            "the signature is not the key's"
        );
        return Ok((key, name, visit));
    }
    bail!("left before saying hello")
}

fn handle(
    app: &App,
    key: EndpointId,
    name: &str,
    message: ToCoordinator,
) -> Result<Option<ToMachine>> {
    let mut pool = app.pool();
    match message {
        ToCoordinator::Hello { .. } => bail!("said hello twice"),
        ToCoordinator::Ask { id, question } => {
            let answer = pool.ask(key, name, question, now());
            return Ok(Some(ToMachine::Answer { id, answer }));
        }
        ToCoordinator::Offer(offer) => pool.offer(key, offer, now())?,
        ToCoordinator::Started { job } => pool.started(key, job, now())?,
        ToCoordinator::Ended { job, cpu_seconds } => pool.ended(key, job, cpu_seconds, now())?,
    }
    Ok(None)
}

fn text(message: &ToMachine) -> Result<Message> {
    Ok(Message::Text(serde_json::to_string(message)?.into()))
}
