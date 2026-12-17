//! A crowd, to see how many potlucks one coordinator can take. Machines
//! connect, ask for builds and pretend to build, and people keep the page
//! of their potluck open. Never point this at a coordinator that is in use.
//!
//! cargo run --release --example crowd -- --potlucks 20

use std::{
    net::SocketAddr,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use anyhow::{Context, Result, bail, ensure};
use clap::Parser;
use futures_util::{SinkExt, StreamExt};
use potluck_protocol::{
    Answer, Build, JobId, Offer, Outcome, Question, SOCKET_PATH, SecretKey, ToCoordinator,
    ToMachine, Visit, challenge_text,
};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::TcpStream,
    sync::{mpsc, oneshot},
    time,
};
use tokio_tungstenite::{connect_async, tungstenite::Message};

/// How long Nix waits before it asks again about a build that has to wait.
const ASK_AGAIN: Duration = Duration::from_secs(5);

/// How long a page waits between two reloads.
const REDRAW: Duration = Duration::from_millis(500);

/// How long a page goes without a reload.
const REFRESH: Duration = Duration::from_secs(60);

const SYSTEM: &str = "x86_64-linux";

#[derive(Parser)]
struct Cli {
    #[arg(long, default_value = "127.0.0.1:8099")]
    server: SocketAddr,
    #[arg(long, default_value_t = 20)]
    potlucks: usize,
    /// Machines in each potluck, every one with an owner of its own.
    #[arg(long, default_value_t = 5)]
    machines: usize,
    /// Open pages for each potluck.
    #[arg(long, default_value_t = 2)]
    pages: usize,
    /// Builds that each machine asks for at once.
    #[arg(long, default_value_t = 4)]
    jobs: usize,
    /// Builds that each machine takes at once.
    #[arg(long, default_value_t = 2)]
    slots: u32,
    /// Seconds a build takes.
    #[arg(long, default_value_t = 5.0)]
    build: f64,
    /// Seconds to go on for, once everybody is there.
    #[arg(long, default_value_t = 30)]
    seconds: u64,
}

/// How long things took, by what they were.
#[derive(Default)]
struct Times {
    placements: Mutex<Vec<Duration>>,
    pages: Mutex<Vec<Duration>>,
    front: Mutex<Vec<Duration>>,
}

#[tokio::main]
async fn main() -> Result<()> {
    let cli = Arc::new(Cli::parse());
    let times = Arc::new(Times::default());
    let run = format!("{:x}", std::process::id());

    let started = Instant::now();
    for index in 0..cli.potlucks {
        let name = format!("crowd {run} {index}");
        let body = serde_json::json!({ "potluck": name, "member": "host", "listing": "listed" });
        let (head, answer) = request(cli.server, "/api/create", "", Some(&body)).await?;
        let slug = field(&answer, "slug")?;
        let cookie = head
            .lines()
            .find_map(|line| line.strip_prefix("set-cookie: "))
            .and_then(|line| line.split(';').next())
            .context("no cookie")?
            .to_string();
        let page = format!("/api/potluck/{slug}");
        let (_, potluck) = request(cli.server, &page, &cookie, None).await?;
        let invite = field(&potluck, "invite")?;
        let door = serde_json::json!({ "door": "anyone" });
        request(cli.server, &format!("{page}/door"), &cookie, Some(&door)).await?;

        for machine in 0..cli.machines {
            join(&cli, &times, &invite, format!("machine-{machine}")).await?;
        }
        for _ in 0..cli.pages {
            tokio::spawn(watch(
                cli.server,
                page.clone(),
                cookie.clone(),
                times.clone(),
            ));
        }
    }
    println!(
        "{} machines and {} pages are there after {:.1} s",
        cli.potlucks * cli.machines,
        cli.potlucks * cli.pages,
        started.elapsed().as_secs_f64()
    );

    // What happened while they came in does not count.
    times.placements.lock().unwrap().clear();
    times.pages.lock().unwrap().clear();
    tokio::spawn(visit(cli.server, times.clone()));
    time::sleep(Duration::from_secs(cli.seconds)).await;
    for (what, times) in [
        ("placements", &times.placements),
        ("pages", &times.pages),
        ("front page", &times.front),
    ] {
        let mut times = times.lock().unwrap().clone();
        times.sort();
        let at = |part: f64| {
            let index = (times.len() as f64 * part) as usize;
            times
                .get(index.min(times.len().saturating_sub(1)))
                .map_or(0.0, |time| time.as_secs_f64() * 1e3)
        };
        println!(
            "{what}: {:.0}/s, half within {:.1} ms, 99% within {:.1} ms, the slowest {:.1} ms",
            times.len() as f64 / cli.seconds as f64,
            at(0.5),
            at(0.99),
            at(1.0)
        );
    }
    Ok(())
}

// --- Machines ---------------------------------------------------------

type Waiting = Arc<Mutex<std::collections::HashMap<u64, oneshot::Sender<Answer>>>>;

/// One machine that has joined, and takes and wants builds from now on.
async fn join(cli: &Arc<Cli>, times: &Arc<Times>, invite: &str, name: String) -> Result<()> {
    let key = SecretKey::generate();
    let (socket, _) = connect_async(format!("ws://{}{SOCKET_PATH}", cli.server)).await?;
    let (mut sink, mut stream) = socket.split();
    let Message::Text(text) = stream.next().await.context("closed")?? else {
        bail!("expected a challenge");
    };
    let ToMachine::Challenge { nonce } = serde_json::from_str(&text)? else {
        bail!("expected a challenge");
    };

    let (says, mut said) = mpsc::unbounded_channel::<ToCoordinator>();
    tokio::spawn(async move {
        while let Some(message) = said.recv().await {
            let text = serde_json::to_string(&message).unwrap();
            if sink.send(Message::Text(text.into())).await.is_err() {
                return;
            }
        }
    });
    says.send(ToCoordinator::Hello {
        key: key.public(),
        signature: key.sign(&challenge_text(&nonce)),
        name: name.clone(),
        visit: Visit::Stay,
    })?;

    let waiting = Waiting::default();
    let answers = waiting.clone();
    let worker = says.clone();
    let length = Duration::from_secs_f64(cli.build);
    tokio::spawn(async move {
        while let Some(Ok(message)) = stream.next().await {
            let Message::Text(text) = message else {
                continue;
            };
            match serde_json::from_str(&text) {
                Ok(ToMachine::Answer { id, answer }) => {
                    if let Some(sender) = answers.lock().unwrap().remove(&id) {
                        let _ = sender.send(answer);
                    }
                }
                Ok(ToMachine::Expect { job, .. }) => {
                    tokio::spawn(pretend(worker.clone(), job, length));
                }
                _ => {}
            }
        }
    });

    let asker = Asker {
        says: says.clone(),
        waiting,
        next: Arc::default(),
    };
    let question = Question::Join {
        invite: invite.into(),
        member: Some(format!("owner of {name}")),
    };
    let answer = asker.ask(question).await?;
    ensure!(matches!(answer, Answer::Joined { .. }), "{answer:?}");
    says.send(ToCoordinator::Offer(Offer {
        systems: [SYSTEM.to_string()].into(),
        features: Default::default(),
        slots: cli.slots,
        cpus: f64::from(cli.slots) * 4.0,
        cores: None,
        memory_mib: 16 * 1024,
        speed: 1.0,
        relay: None,
        running: Vec::new(),
    }))?;

    for job in 0..cli.jobs {
        let mine = format!("{}-{job}", key.public());
        tokio::spawn(want(asker.clone(), mine, length, times.clone()));
    }
    Ok(())
}

async fn pretend(says: mpsc::UnboundedSender<ToCoordinator>, job: JobId, length: Duration) {
    let _ = says.send(ToCoordinator::Started { job });
    time::sleep(length).await;
    let _ = says.send(ToCoordinator::Ended {
        job,
        cpu_seconds: length.as_secs_f64(),
    });
}

#[derive(Clone)]
struct Asker {
    says: mpsc::UnboundedSender<ToCoordinator>,
    waiting: Waiting,
    next: Arc<std::sync::atomic::AtomicU64>,
}

impl Asker {
    async fn ask(&self, question: Question) -> Result<Answer> {
        let id = self.next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let (sender, answer) = oneshot::channel();
        self.waiting.lock().unwrap().insert(id, sender);
        self.says.send(ToCoordinator::Ask { id, question })?;
        Ok(answer.await?)
    }
}

/// Want one build after the other, as a Nix with much to do.
async fn want(asker: Asker, name: String, length: Duration, times: Arc<Times>) -> Result<()> {
    for count in 0.. {
        let build = Build {
            derivation: format!("/nix/store/{name}-{count}.drv"),
            inputs: Vec::new(),
            system: SYSTEM.into(),
            features: Default::default(),
        };
        loop {
            let asked = Instant::now();
            let answer = asker.ask(Question::Place(build.clone())).await?;
            times.placements.lock().unwrap().push(asked.elapsed());
            let Answer::Placed(placement) = answer else {
                time::sleep(ASK_AGAIN).await;
                continue;
            };

            time::sleep(length).await;
            let outcome = Question::Outcome {
                job: placement.job,
                outcome: Outcome::Built,
            };
            asker.ask(outcome).await?;
            break;
        }
    }
    Ok(())
}

// --- Pages ------------------------------------------------------------

/// Do what a potluck's page does: reload whenever told of a change.
async fn watch(server: SocketAddr, page: String, cookie: String, times: Arc<Times>) -> Result<()> {
    let mut stream = TcpStream::connect(server).await?;
    let head = format!("GET /api/events HTTP/1.1\r\nhost: crowd\r\ncookie: {cookie}\r\n\r\n");
    stream.write_all(head.as_bytes()).await?;

    let changed = Arc::new(tokio::sync::Notify::new());
    let told = changed.clone();
    tokio::spawn(async move {
        let mut lines = BufReader::new(stream).lines();
        while let Ok(Some(line)) = lines.next_line().await {
            if line.starts_with("data:") {
                told.notify_one();
            }
        }
    });

    loop {
        let _ = time::timeout(REFRESH, changed.notified()).await;
        let asked = Instant::now();
        request(server, &page, &cookie, None).await?;
        times.pages.lock().unwrap().push(asked.elapsed());
        time::sleep(REDRAW).await;
    }
}

/// New people look at the front page.
async fn visit(server: SocketAddr, times: Arc<Times>) -> Result<()> {
    let mut interval = time::interval(Duration::from_millis(50));
    loop {
        interval.tick().await;
        let times = times.clone();
        tokio::spawn(async move {
            let asked = Instant::now();
            if request(server, "/api/listed", "", None).await.is_ok() {
                times.front.lock().unwrap().push(asked.elapsed());
            }
        });
    }
}

/// One HTTP request. Gives the head and the body.
async fn request(
    server: SocketAddr,
    path: &str,
    cookie: &str,
    body: Option<&serde_json::Value>,
) -> Result<(String, serde_json::Value)> {
    let mut stream = TcpStream::connect(server).await?;
    let method = if body.is_some() { "POST" } else { "GET" };
    let body = body.map(ToString::to_string).unwrap_or_default();
    let message = format!(
        "{method} {path} HTTP/1.1\r\nhost: crowd\r\ncookie: {cookie}\r\nconnection: close\r\n\
         content-type: application/json\r\ncontent-length: {}\r\n\r\n{body}",
        body.len()
    );
    stream.write_all(message.as_bytes()).await?;

    let mut answer = String::new();
    stream.read_to_string(&mut answer).await?;
    let (head, body) = answer.split_once("\r\n\r\n").context("no answer")?;
    ensure!(head.starts_with("HTTP/1.1 200"), "{path}: {head}\n{body}");
    Ok((head.to_string(), serde_json::from_str(body)?))
}

fn field(value: &serde_json::Value, name: &str) -> Result<String> {
    let text = value[name].as_str();
    Ok(text.with_context(|| format!("no {name}"))?.to_string())
}
