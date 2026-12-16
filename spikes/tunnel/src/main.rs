//! Spike (a) of milestone 0: the stream Nix already speaks to a remote
//! builder, `nix-daemon --stdio`, carried over an iroh connection.
//!
//!   serve   the worker's side: runs a command for each stream
//!   dial    the client's side: joins stdin and stdout to a stream
//!   hook    Nix's `build-hook`: decides per build, then hands the build
//!           to Nix's own hook with the one machine it chose

mod hook;
mod tunnel;

use std::{net::SocketAddr, path::PathBuf};

use clap::{Args, Parser, Subcommand, ValueEnum};
use iroh::{EndpointId, RelayUrl};

#[derive(Parser)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Print the public half of a key, making the key if there is none.
    Id {
        #[arg(long)]
        key: PathBuf,
    },
    /// Run a command for each stream a known client opens.
    Serve {
        #[command(flatten)]
        network: Network,
        /// A client that may open streams. Everyone else is refused.
        #[arg(long, required = true)]
        allow: Vec<EndpointId>,
        /// Where to write the ticket that `dial` takes.
        #[arg(long)]
        ticket_file: Option<PathBuf>,
        #[arg(last = true, required = true)]
        command: Vec<String>,
    },
    /// Join stdin and stdout to a stream of the worker's.
    Dial {
        #[command(flatten)]
        network: Network,
        /// The file the worker's ticket is in.
        #[arg(long, env = "POTLUCK_TICKET_FILE")]
        ticket_file: PathBuf,
        /// Only tells one build's address from another's.
        #[arg(long)]
        job: Option<u32>,
        /// Nix adds this flag to every remote program.
        #[arg(long)]
        stdio: bool,
    },
    /// Stand in for `nix __build-remote`.
    Hook(hook::Options),
}

/// How an endpoint reaches the other one.
#[derive(Args, Clone)]
pub struct Network {
    /// The file that holds this machine's key.
    #[arg(long, env = "POTLUCK_KEY")]
    key: PathBuf,
    /// Use this local address only. The default is every interface,
    /// which includes a VPN's.
    #[arg(long, env = "POTLUCK_BIND")]
    bind: Option<SocketAddr>,
    /// Use this relay, and no address lookup. The default is n0's relays.
    #[arg(long, env = "POTLUCK_RELAY")]
    relay: Option<RelayUrl>,
    #[arg(long, env = "POTLUCK_PATHS", value_enum, default_value_t = Paths::Any)]
    paths: Paths,
}

/// Which paths a connection may take.
#[derive(Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum Paths {
    /// Meet on the relay, then move to a direct path if the two sides
    /// can punch one. If not, stay relayed.
    Any,
    /// The same, but also send to the ticket's addresses at once. Some
    /// NATs refuse a flow for good when the first packet of the flow
    /// comes from outside, so this can cost the direct path.
    Eager,
    /// Through the relay only, as a browser's connection has to be.
    Relay,
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::from_default_env())
        .with_writer(std::io::stderr)
        .init();

    match Cli::parse().command {
        Command::Id { key } => {
            println!("{}", tunnel::load_or_create_key(&key)?.public());
            Ok(())
        }
        Command::Serve {
            network,
            allow,
            ticket_file,
            command,
        } => tunnel::serve(&network, &allow, ticket_file.as_deref(), &command).await,
        Command::Dial {
            network,
            ticket_file,
            ..
        } => tunnel::dial(&network, &ticket_file).await,
        Command::Hook(options) => hook::run(&options),
    }
}
