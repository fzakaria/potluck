//! Machine to machine, over iroh. What crosses is the Nix daemon
//! protocol, and neither end of the tunnel looks at the bytes.

use std::{collections::HashMap, sync::Arc, time::Duration};

use anyhow::{Context, Result};
use iroh::{
    Endpoint, EndpointAddr, RelayMode,
    endpoint::{Connection, RecvStream, SendStream, presets},
};
use potluck_protocol::{ALPN, EndpointId, JobId, Placement, RelayUrl, SecretKey};
use tokio::{
    io::{AsyncRead, AsyncWrite, AsyncWriteExt},
    sync::Mutex,
    time,
};

/// How long to wait for a relay before giving up on being reachable.
const ONLINE_TIMEOUT: Duration = Duration::from_secs(20);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(30);

/// The code a connection is closed with. The reason travels as text.
pub const CLOSE_CODE: u32 = 0;

/// How long a kept connection has to show that it still works.
const ANSWER_TIMEOUT: Duration = Duration::from_secs(2);
const ANSWER_POLL: Duration = Duration::from_millis(5);

/// A direct path is found within a few seconds, or not at all.
const PUNCH_TIME: Duration = Duration::from_secs(5);

pub async fn endpoint(key: SecretKey, relay: Option<RelayUrl>) -> Result<Endpoint> {
    // A relay of one's own means a closed network: no public lookup.
    let builder = match relay {
        Some(url) => Endpoint::builder(presets::Minimal).relay_mode(RelayMode::custom([url])),
        None => Endpoint::builder(presets::N0),
    };
    let endpoint = builder
        .secret_key(key)
        .alpns(vec![ALPN.to_vec()])
        .bind()
        .await?;

    time::timeout(ONLINE_TIMEOUT, endpoint.online())
        .await
        .context("no relay answered")?;
    Ok(endpoint)
}

/// The connections to workers, one for each, kept for the next build.
#[derive(Clone)]
pub struct Dialer {
    endpoint: Endpoint,
    connections: Arc<Mutex<HashMap<EndpointId, Connection>>>,
}

impl Dialer {
    pub fn new(endpoint: Endpoint) -> Self {
        Self {
            endpoint,
            connections: Arc::default(),
        }
    }

    /// Open the stream of a job.
    pub async fn open(&self, placement: &Placement) -> Result<(SendStream, RecvStream)> {
        let (mut send, recv) = match self.reuse(placement).await {
            Some(stream) => stream,
            None => self.connect(placement).await?.open_bi().await?,
        };
        send.write_all(&placement.job.to_be_bytes()).await?;
        Ok((send, recv))
    }

    async fn reuse(&self, placement: &Placement) -> Option<(SendStream, RecvStream)> {
        let connection = self
            .connections
            .lock()
            .await
            .get(&placement.worker)?
            .clone();
        if !answers(&connection).await {
            // Until it is closed, iroh sends everything for this worker,
            // a new connection included, to where the worker was before.
            connection.close(CLOSE_CODE.into(), b"you do not answer");
            return None;
        }
        connection.open_bi().await.ok()
    }

    async fn connect(&self, placement: &Placement) -> Result<Connection> {
        // The worker has to send the first packet of a direct path, for
        // its NAT to let ours in. Told the relay alone, the two sides
        // exchange addresses there, and the worker's probes leave first.
        let mut address = EndpointAddr::new(placement.worker);
        if let Some(relay) = &placement.relay {
            address = address.with_relay_url(relay.clone());
        }

        let connection = time::timeout(CONNECT_TIMEOUT, self.endpoint.connect(address, ALPN))
            .await
            .context("the machine does not answer")??;
        self.connections
            .lock()
            .await
            .insert(placement.worker, connection.clone());
        tokio::spawn(report(connection.clone(), placement.name.clone()));
        Ok(connection)
    }
}

/// Whether the far side is still there. A worker that was restarted says
/// no goodbye, and QUIC takes half a minute to notice. The datagram is for
/// nobody, but QUIC acknowledges every one that arrives. Anything else that
/// comes is as good: a build under way there may keep the line busy.
async fn answers(connection: &Connection) -> bool {
    let heard = || connection.stats().udp_rx.datagrams;
    let before = heard();
    if connection.send_datagram(vec![0].into()).is_err() {
        return false;
    }

    let answered = async {
        while heard() == before {
            time::sleep(ANSWER_POLL).await;
        }
    };
    time::timeout(ANSWER_TIMEOUT, answered).await.is_ok()
}

/// Say which way the bytes go, once hole punching has had its time.
async fn report(connection: Connection, name: String) {
    time::sleep(PUNCH_TIME).await;
    for path in connection.paths().iter() {
        if path.is_selected() {
            let way = if path.is_ip() { "directly" } else { "by relay" };
            eprintln!("reached {name} {way}, {:.0?} there and back", path.rtt());
        }
    }
}

/// Copy both ways until the far side has nothing more to say.
pub async fn splice(
    mut send: SendStream,
    mut recv: RecvStream,
    mut input: impl AsyncRead + Unpin + Send + 'static,
    mut output: impl AsyncWrite + Unpin,
) -> Result<()> {
    let upload = tokio::spawn(async move {
        tokio::io::copy(&mut input, &mut send).await?;
        send.finish()?;
        anyhow::Ok(())
    });

    let download = tokio::io::copy(&mut recv, &mut output).await;
    let _ = output.flush().await;

    // Nix may still hold its end open. Nobody is left to read it.
    upload.abort();
    download?;
    Ok(())
}

/// Read which job a stream is for.
pub async fn read_job(recv: &mut RecvStream) -> Result<JobId> {
    let mut header = [0; potluck_protocol::JOB_HEADER];
    recv.read_exact(&mut header).await?;
    Ok(JobId::from_be_bytes(header))
}

#[cfg(test)]
mod tests {
    use super::*;

    // A kept connection that works has to be recognised as one, or every
    // build waits for nothing and then connects again. Two endpoints on
    // this machine stand in for a client and a worker.
    #[tokio::test]
    async fn a_live_connection_answers_at_once() {
        const SOON: Duration = Duration::from_millis(500);

        let bind = || {
            Endpoint::builder(presets::Minimal)
                .relay_mode(RelayMode::Disabled)
                .alpns(vec![ALPN.to_vec()])
                .bind()
        };
        let (client, worker) = (bind().await.unwrap(), bind().await.unwrap());
        let address = worker.addr();
        let serve = tokio::spawn(async move {
            let connection = worker.accept().await.unwrap().await.unwrap();
            connection.closed().await;
        });

        let connection = client.connect(address, ALPN).await.unwrap();
        for _ in 0..3 {
            let answer = time::timeout(SOON, answers(&connection)).await;
            assert_eq!(answer, Ok(true));
        }
        serve.abort();
    }
}
