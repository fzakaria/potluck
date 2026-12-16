//! A browser tab's end of the tunnel: an iroh endpoint that hands the
//! page one pair of byte streams for each job.
//!
//! A browser cannot send UDP packets, so every connection goes through
//! the relay. The page speaks to the coordinator itself, and asks this
//! module only for what needs the key.
#![cfg(target_family = "wasm")]

use iroh::{
    Endpoint, RelayMode,
    endpoint::{Connection, RecvStream, SendStream, presets},
};
use js_sys::Uint8Array;
use potluck_protocol::{ALPN, JOB_HEADER, JobId, RelayUrl, SecretKey, challenge_text};
use wasm_bindgen::prelude::*;

/// The code a connection is closed with. The reason travels as text.
const CLOSE_CODE: u32 = 0;

/// The most bytes to hand the page at once.
const READ_SIZE: usize = 64 * 1024;

type Result<T> = std::result::Result<T, JsError>;

#[wasm_bindgen]
pub struct Tab {
    key: SecretKey,
    endpoint: Endpoint,
}

#[wasm_bindgen]
impl Tab {
    /// Start the endpoint. Without a key a new one is made, and the page
    /// keeps it. Without a relay, n0's public ones are used.
    pub async fn start(key: Option<Vec<u8>>, relay: Option<String>) -> Result<Tab> {
        let key = match key {
            Some(bytes) => {
                let bytes: [u8; 32] = bytes
                    .try_into()
                    .map_err(|_| JsError::new("a key is 32 bytes"))?;
                SecretKey::from_bytes(&bytes)
            }
            None => SecretKey::generate(),
        };

        let builder = match relay {
            Some(url) => {
                let url: RelayUrl = url.parse()?;
                Endpoint::builder(presets::Minimal).relay_mode(RelayMode::custom([url]))
            }
            None => Endpoint::builder(presets::N0),
        };
        let endpoint = builder
            .secret_key(key.clone())
            .alpns(vec![ALPN.to_vec()])
            .bind()
            .await?;
        endpoint.online().await;

        Ok(Tab { key, endpoint })
    }

    /// The secret key, for the page to keep.
    pub fn secret(&self) -> Vec<u8> {
        self.key.to_bytes().to_vec()
    }

    pub fn key(&self) -> String {
        self.key.public().to_string()
    }

    /// The coordinator's challenge, signed. In the protocol's JSON a
    /// signature is an array of these bytes.
    pub fn sign(&self, nonce: &str) -> Vec<u8> {
        self.key.sign(&challenge_text(nonce)).to_bytes().to_vec()
    }

    /// The relay other machines find this tab on.
    pub fn relay(&self) -> Option<String> {
        let address = self.endpoint.addr();
        address.relay_urls().next().map(|url| url.to_string())
    }

    /// Wait for the next connection. None once the endpoint is closed.
    pub async fn accept(&self) -> Option<Client> {
        loop {
            let incoming = self.endpoint.accept().await?;

            // One client's failed handshake is no reason to stop.
            if let Ok(connection) = incoming.await {
                return Some(Client { connection });
            }
        }
    }
}

/// A connected client. One client has one connection and opens a stream
/// for each job.
#[wasm_bindgen]
pub struct Client {
    connection: Connection,
}

#[wasm_bindgen]
impl Client {
    pub fn key(&self) -> String {
        self.connection.remote_id().to_string()
    }

    /// Wait for the next job's stream. None once the client has left.
    pub async fn accept(&self) -> Option<Job> {
        let (send, mut recv) = self.connection.accept_bi().await.ok()?;

        let mut header = [0; JOB_HEADER];
        recv.read_exact(&mut header).await.ok()?;

        Some(Job {
            id: JobId::from_be_bytes(header),
            reader: Some(Reader { recv }),
            writer: Some(Writer { send }),
        })
    }

    pub fn close(&self, reason: &str) {
        self.connection.close(CLOSE_CODE.into(), reason.as_bytes());
    }
}

/// One job's stream. The two halves are separate objects, because the
/// page reads and writes at the same time.
#[wasm_bindgen]
pub struct Job {
    id: JobId,
    reader: Option<Reader>,
    writer: Option<Writer>,
}

#[wasm_bindgen]
impl Job {
    /// JavaScript's numbers are exact up to 2^53, and jobs are counted
    /// from one.
    #[wasm_bindgen(getter)]
    pub fn id(&self) -> f64 {
        self.id as f64
    }

    /// The half to read from. It can be taken once.
    pub fn reader(&mut self) -> Option<Reader> {
        self.reader.take()
    }

    /// The half to write to. It can be taken once.
    pub fn writer(&mut self) -> Option<Writer> {
        self.writer.take()
    }
}

#[wasm_bindgen]
pub struct Reader {
    recv: RecvStream,
}

#[wasm_bindgen]
impl Reader {
    /// The next bytes, or None at the end.
    pub async fn read(&mut self) -> Result<Option<Uint8Array>> {
        let chunk = self.recv.read_chunk(READ_SIZE).await?;
        Ok(chunk.map(|chunk| Uint8Array::from(chunk.as_ref())))
    }
}

#[wasm_bindgen]
pub struct Writer {
    send: SendStream,
}

#[wasm_bindgen]
impl Writer {
    pub async fn write(&mut self, bytes: Vec<u8>) -> Result<()> {
        Ok(self.send.write_all(&bytes).await?)
    }

    /// Nothing more will be written.
    pub fn finish(&mut self) -> Result<()> {
        Ok(self.send.finish()?)
    }
}
