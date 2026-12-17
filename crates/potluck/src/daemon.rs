//! The service on each machine. It stays connected to the coordinator
//! and to the workers, answers the build hook and the command line over
//! a socket, and builds for others if it was asked to.

use std::{
    collections::HashMap,
    fs,
    os::unix::fs::{PermissionsExt, chown},
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::Duration,
};

use anyhow::{Context, Result, bail};
use potluck_protocol::{Answer, JobId, Placement, Question, RelayUrl, ToMachine};
use serde::{Deserialize, Serialize};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    net::{UnixListener, UnixStream},
    signal::unix::{SignalKind, signal},
    sync::mpsc,
    time,
};

use crate::{
    coordinator::{Account, Coordinator, Event},
    state::{State, machine_name},
    tunnel::{self, Dialer},
    worker::{self, Limits, Worker},
};

/// Root and one group may speak to the service: whoever can, can spend
/// the member's credit and add machines in the member's name.
const SOCKET_MODE: u32 = 0o660;

/// How often to look whether the machine has joined a potluck.
const JOIN_POLL: Duration = Duration::from_secs(1);

/// How long the goodbye to other machines may take.
const GOODBYE_TIMEOUT: Duration = Duration::from_secs(2);

/// What the hook and the command line send, as one line of JSON.
#[derive(Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "kebab-case")]
pub enum Request {
    /// The answer is the coordinator's, as one line of JSON.
    Ask { question: Question },
    /// The answer is an empty line, and then the job's stream.
    Dial { job: JobId },
}

pub struct Options {
    pub socket: PathBuf,
    pub group: Option<String>,
    pub relay: Option<RelayUrl>,
    /// Present if this machine builds for others.
    pub lend: Option<Limits>,
}

#[derive(Clone)]
struct Daemon {
    coordinator: Coordinator,
    dialer: Dialer,
    /// Where each job of ours was placed.
    placements: Arc<Mutex<HashMap<JobId, Placement>>>,
}

pub async fn run(state: &State, options: Options) -> Result<()> {
    // A service is there before its owner has joined anything.
    let server = loop {
        if let Some(server) = state.server() {
            break server;
        }
        time::sleep(JOIN_POLL).await;
    };
    let account = Account {
        server,
        key: state.key()?,
        name: machine_name(),
    };
    let endpoint = tunnel::endpoint(account.key.clone(), options.relay).await?;
    let offer = match options.lend {
        Some(limits) => Some(worker::offer(limits)?),
        None => None,
    };

    let (events, mut happened) = mpsc::unbounded_channel();
    let coordinator = Coordinator::connect(account, events);
    let worker = offer.map(|mut offer| {
        offer.relay = endpoint.addr().relay_urls().next().cloned();
        eprintln!(
            "lending {} CPUs, {} MiB and {} slots, at {:.2} of the reference speed",
            offer.cpus, offer.memory_mib, offer.slots, offer.speed
        );
        Worker::new(coordinator.clone(), offer)
    });

    // What the coordinator says is for the worker.
    if let Some(worker) = worker {
        tokio::spawn(worker.clone().serve(endpoint.clone()));
        tokio::spawn(worker.clone().keep_measuring());
        tokio::spawn(async move {
            while let Some(event) = happened.recv().await {
                match event {
                    Event::Connected => worker.announce(),
                    Event::Said(ToMachine::Expect { job, client }) => worker.expect(job, client),
                    Event::Said(ToMachine::Cancel { job }) => worker.cancel(job),
                    Event::Said(_) => {}
                }
            }
        });
    }

    let daemon = Daemon {
        coordinator,
        dialer: Dialer::new(endpoint.clone()),
        placements: Arc::default(),
    };
    let listener = listen(&options.socket, options.group.as_deref())?;
    eprintln!("listening on {}", options.socket.display());
    let mut stop = signal(SignalKind::terminate())?;
    loop {
        let (stream, _) = tokio::select! {
            accepted = listener.accept() => accepted?,
            _ = stop.recv() => {
                // Without a goodbye the others wait for a machine that is
                // gone, or that has started again as another.
                let _ = time::timeout(GOODBYE_TIMEOUT, endpoint.close()).await;
                return Ok(());
            }
        };
        let daemon = daemon.clone();
        tokio::spawn(async move {
            if let Err(error) = daemon.serve(stream).await {
                eprintln!("a request failed: {error:#}");
            }
        });
    }
}

fn listen(socket: &Path, group: Option<&str>) -> Result<UnixListener> {
    // A socket file outlives its process. One that still answers belongs
    // to another daemon.
    if std::os::unix::net::UnixStream::connect(socket).is_ok() {
        bail!("another potluck listens on {}", socket.display());
    }
    if socket.exists() {
        fs::remove_file(socket)?;
    }

    let listener =
        UnixListener::bind(socket).with_context(|| format!("listening on {}", socket.display()))?;
    if let Some(group) = group {
        chown(socket, None, Some(group_id(group)?))?;
    }
    fs::set_permissions(socket, fs::Permissions::from_mode(SOCKET_MODE))?;
    Ok(listener)
}

/// A group's number, from its name or from the number itself.
fn group_id(name: &str) -> Result<u32> {
    if let Ok(id) = name.parse() {
        return Ok(id);
    }

    let groups = fs::read_to_string("/etc/group")?;
    groups
        .lines()
        .filter_map(|line| {
            let mut fields = line.split(':');
            let found = fields.next()? == name;
            let id = fields.nth(1)?.parse().ok()?;
            found.then_some(id)
        })
        .next()
        .with_context(|| format!("there is no group {name}"))
}

impl Daemon {
    async fn serve(&self, stream: UnixStream) -> Result<()> {
        let (input, mut output) = stream.into_split();
        let mut input = BufReader::new(input);
        let mut line = String::new();
        input.read_line(&mut line).await?;
        // Somebody looked whether anybody is listening.
        if line.is_empty() {
            return Ok(());
        }

        match serde_json::from_str(&line)? {
            Request::Ask { question } => {
                let answer = self.ask(question).await;
                let answer = serde_json::to_string(&answer)?;
                output.write_all(format!("{answer}\n").as_bytes()).await?;
            }
            Request::Dial { job } => {
                let placement = self
                    .placements()
                    .get(&job)
                    .cloned()
                    .context("no such job")?;
                let (send, recv) = self
                    .dialer
                    .open(&placement)
                    .await
                    .with_context(|| format!("reaching {}", placement.name))?;
                output.write_all(b"\n").await?;
                tunnel::splice(send, recv, input, output).await?;
            }
        }
        Ok(())
    }

    fn placements(&self) -> std::sync::MutexGuard<'_, HashMap<JobId, Placement>> {
        self.placements.lock().expect("placements are not poisoned")
    }

    async fn ask(&self, question: Question) -> Answer {
        if let Question::Outcome { job, .. } = &question {
            self.placements().remove(job);
        }

        match self.coordinator.ask(question).await {
            Ok(answer) => {
                if let Answer::Placed(placement) = &answer {
                    self.placements().insert(placement.job, placement.clone());
                }
                answer
            }
            Err(error) => Answer::Refused {
                reason: format!("{error:#}"),
            },
        }
    }
}
