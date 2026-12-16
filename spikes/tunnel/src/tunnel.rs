//! The two ends of the tunnel. Neither end looks at the bytes: what
//! crosses is the Nix daemon protocol, and only Nix speaks that.

use std::{
    fs,
    io::Write,
    os::unix::fs::OpenOptionsExt,
    path::Path,
    process::Stdio,
    time::{Duration, Instant},
};

use anyhow::{Context, Result, bail};
use iroh::{
    Endpoint, EndpointId, RelayMode, SecretKey,
    endpoint::{Connection, RecvStream, SendStream, presets},
};
use iroh_tickets::endpoint::EndpointTicket;
use tokio::io::{AsyncRead, AsyncWrite, AsyncWriteExt};

use crate::{Network, Paths};

const ALPN: &[u8] = b"potluck/spike/0";

/// A key is readable by its owner alone.
const KEY_MODE: u32 = 0o600;

/// How long to wait for a relay before giving up on being reachable.
const ONLINE_TIMEOUT: Duration = Duration::from_secs(20);

/// The code a connection is closed with, whatever the reason was: the
/// reason itself travels as text.
const CLOSE_CODE: u32 = 0;

pub fn load_or_create_key(path: &Path) -> Result<SecretKey> {
    if path.exists() {
        let bytes = fs::read(path).with_context(|| format!("reading {}", path.display()))?;
        let bytes: [u8; 32] = bytes.as_slice().try_into().context("a key is 32 bytes")?;
        return Ok(SecretKey::from_bytes(&bytes));
    }

    let key = SecretKey::generate();
    fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(KEY_MODE)
        .open(path)
        .with_context(|| format!("creating {}", path.display()))?
        .write_all(&key.to_bytes())?;

    Ok(key)
}

async fn endpoint(network: &Network) -> Result<Endpoint> {
    // A relay of one's own means a closed network: no public lookup.
    let mut builder = match &network.relay {
        Some(url) => {
            Endpoint::builder(presets::Minimal).relay_mode(RelayMode::custom([url.clone()]))
        }
        None => Endpoint::builder(presets::N0),
    };

    builder = builder
        .secret_key(load_or_create_key(&network.key)?)
        .alpns(vec![ALPN.to_vec()]);

    if network.paths == Paths::Relay {
        builder = builder.clear_ip_transports();
    } else if let Some(address) = network.bind {
        builder = builder.clear_ip_transports().bind_addr(address)?;
    }

    let endpoint = builder.bind().await?;
    tokio::time::timeout(ONLINE_TIMEOUT, endpoint.online())
        .await
        .context("no relay answered")?;

    Ok(endpoint)
}

pub async fn serve(
    network: &Network,
    allow: &[EndpointId],
    ticket_file: Option<&Path>,
    command: &[String],
) -> Result<()> {
    let endpoint = endpoint(network).await?;

    let ticket = EndpointTicket::new(endpoint.addr()).to_string();
    eprintln!("serving as {}", endpoint.id());
    eprintln!("addresses {:?}", endpoint.addr().addrs);
    match ticket_file {
        Some(path) => fs::write(path, &ticket)?,
        None => println!("{ticket}"),
    }

    while let Some(incoming) = endpoint.accept().await {
        let connection = match incoming.await {
            Ok(connection) => connection,
            Err(error) => {
                eprintln!("a connection failed: {error:#}");
                continue;
            }
        };

        // The key is the member: a key that is not on the list gets no
        // stream, and so no command.
        if !allow.contains(&connection.remote_id()) {
            eprintln!("refused {}", connection.remote_id());
            connection.close(CLOSE_CODE.into(), b"not a member");
            continue;
        }

        let command = command.to_vec();
        tokio::spawn(async move {
            if let Err(error) = run_command(&connection, &command).await {
                eprintln!("a stream failed: {error:#}");
            }
            report(&connection, "closed");
        });
    }

    Ok(())
}

/// Run the command with its stdin and stdout on the connection's stream.
async fn run_command(connection: &Connection, command: &[String]) -> Result<()> {
    let (mut send, mut recv) = connection.accept_bi().await?;

    let (program, arguments) = command.split_first().context("no command")?;
    let mut child = tokio::process::Command::new(program)
        .args(arguments)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .with_context(|| format!("starting {program}"))?;

    let mut stdin = child.stdin.take().context("the command has no stdin")?;
    let mut stdout = child.stdout.take().context("the command has no stdout")?;

    // The client's end of input has to reach the command, or the
    // command never ends.
    let upload = async {
        tokio::io::copy(&mut recv, &mut stdin).await?;
        drop(stdin);
        anyhow::Ok(())
    };
    let download = async {
        tokio::io::copy(&mut stdout, &mut send).await?;
        send.finish()?;
        anyhow::Ok(())
    };

    // A client that goes away takes its command along: `child` is
    // dropped, which kills the command, and a build with it.
    tokio::select! {
        result = async { tokio::try_join!(upload, download) } => { result?; }
        reason = connection.closed() => bail!("the client left: {reason}"),
    }

    let status = child.wait().await?;
    eprintln!("the command ended: {status}");

    // Closing the connection would drop bytes that are still on their
    // way, so the client is the one to close.
    connection.closed().await;
    Ok(())
}

pub async fn dial(network: &Network, ticket_file: &Path) -> Result<()> {
    let ticket = fs::read_to_string(ticket_file)
        .with_context(|| format!("reading {}", ticket_file.display()))?;
    let ticket: EndpointTicket = ticket.trim().parse()?;

    let started = Instant::now();
    let endpoint = endpoint(network).await?;
    let online = started.elapsed();

    // The worker has to send the first packet of a direct path, for its
    // NAT to let ours in. A dialer that knows the worker's addresses
    // would send first, so the dialer is told the relay alone. The two
    // sides then exchange addresses over the relay, and the worker's
    // probes leave before ours arrive.
    let mut address = ticket.endpoint_addr().clone();
    if network.paths != Paths::Eager {
        address.addrs.retain(|address| address.is_relay());
    }

    let connection = endpoint.connect(address, ALPN).await?;
    eprintln!(
        "potluck: online in {online:.0?}, connected in {:.0?}",
        started.elapsed()
    );

    let (send, recv) = connection.open_bi().await?;
    splice(send, recv, tokio::io::stdin(), tokio::io::stdout()).await?;

    report(&connection, "done");
    connection.close(CLOSE_CODE.into(), b"done");
    endpoint.close().await;
    Ok(())
}

/// Copy both ways until the far side has nothing more to say.
async fn splice(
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

    tokio::io::copy(&mut recv, &mut output).await?;
    output.flush().await?;

    // Nix may still hold our stdin open. Nobody is left to read it.
    upload.abort();
    Ok(())
}

/// Say which path the connection used. A spike that claims to have
/// punched a hole has to show the address it punched to.
fn report(connection: &Connection, event: &str) {
    for path in connection.paths().iter() {
        let selected = if path.is_selected() {
            "selected"
        } else {
            "spare"
        };
        eprintln!(
            "potluck: {event}: {selected} path {:?}, rtt {:.1?}",
            path.remote_addr(),
            path.rtt()
        );
    }

    let stats = connection.stats();
    eprintln!(
        "potluck: {event}: sent {} bytes, received {} bytes",
        stats.udp_tx.bytes, stats.udp_rx.bytes
    );
}
