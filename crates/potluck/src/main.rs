//! Pool a club's machines into one Nix remote builder.

mod coordinator;
mod daemon;
mod hook;
mod speed;
mod state;
mod tunnel;
mod worker;

use std::{
    env,
    io::{self, BufRead, BufReader, Read, Write},
    os::unix::{net::UnixStream, process::CommandExt},
    path::{Path, PathBuf},
    process::{self, Command, ExitStatus},
    thread,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use anyhow::{Context, Result, bail, ensure};
use clap::{Args, Parser, Subcommand, ValueEnum};
use coordinator::Account;
use daemon::Request;
use potluck_protocol::{Answer, JobId, Listing, Question, RelayUrl, Standing, Status};
use state::{Kind, Pasted, SYSTEM_DIRECTORY, State, is_root, machine_name};
use worker::Limits;

/// Where the service listens.
const SYSTEM_SOCKET: &str = "/run/potluck/socket";

/// Set for a process that already runs under its limits.
const LIMITED: &str = "POTLUCK_LIMITED";

/// How long `potluck build` waits for a service of its own to be ready.
const READY_TIMEOUT: Duration = Duration::from_secs(40);
const READY_POLL: Duration = Duration::from_millis(50);

const MIB_PER_GIB: u64 = 1024;

#[derive(Parser)]
#[command(version, about = "Pool a club's machines into one Nix remote builder")]
struct Cli {
    /// Where the key is. The default is /var/lib/potluck for root and
    /// ~/.config/potluck for everybody else.
    #[arg(long, env = "POTLUCK_STATE", global = true)]
    state: Option<PathBuf>,
    /// The service's socket.
    #[arg(long, env = "POTLUCK_SOCKET", default_value = SYSTEM_SOCKET, global = true)]
    socket: PathBuf,
    #[command(subcommand)]
    command: Action,
}

#[derive(Subcommand)]
enum Action {
    /// Start a potluck, and print its invite.
    Create {
        /// What to call it.
        potluck: String,
        /// Keep its name and totals off the public list.
        #[arg(long)]
        hidden: bool,
        #[command(flatten)]
        join: Newcomer,
    },
    /// Join a potluck with an invite, or add this machine to the ones
    /// you have with a link from `potluck open` or from your page.
    #[command(alias = "link")]
    Join {
        /// The link.
        link: String,
        #[command(flatten)]
        join: Newcomer,
    },
    /// Print the invites of your potlucks.
    Invite,
    /// Print a link that makes a browser or another machine yours.
    Open,
    /// Show your machines and potlucks.
    Status,
    /// Run `nix build`, and let the pool help. Nothing has to be
    /// installed, but Nix has to trust you.
    Build {
        /// Send builds to the pool though this machine has room.
        #[arg(long, value_enum, default_value_t = hook::Prefer::Here)]
        prefer: hook::Prefer,
        #[arg(long, env = "POTLUCK_RELAY")]
        relay: Option<RelayUrl>,
        /// What `nix build` takes.
        #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
        arguments: Vec<String>,
    },
    /// Have the pool build something tiny, to see that it works.
    Test {
        #[arg(long, env = "POTLUCK_RELAY")]
        relay: Option<RelayUrl>,
    },
    /// Take builds from the pool until stopped. Asks sudo for root.
    Worker {
        #[command(flatten)]
        lend: Lend,
        #[arg(long, env = "POTLUCK_RELAY")]
        relay: Option<RelayUrl>,
    },
    /// The service: answers Nix, and takes builds if told to lend.
    Daemon {
        /// A group that may speak to the service, besides root.
        #[arg(long)]
        group: Option<String>,
        #[arg(long, env = "POTLUCK_RELAY")]
        relay: Option<RelayUrl>,
        /// Take builds from the pool.
        #[arg(long)]
        lend: bool,
        #[command(flatten)]
        limits: Lend,
    },
    /// What nix.conf's `build-hook` runs.
    Hook(hook::Options),
    /// Join stdin and stdout to a job's stream, for Nix.
    #[command(hide = true)]
    Dial {
        #[arg(long)]
        job: JobId,
        /// Nix adds this flag to every remote program.
        #[arg(long)]
        stdio: bool,
    },
    /// Print how fast one CPU is, as a worker's offer has it.
    #[command(hide = true)]
    Speed,
    /// Run a command, and write the CPU-seconds it used to a file.
    #[command(hide = true)]
    Measure {
        #[arg(long)]
        into: PathBuf,
        #[arg(last = true, required = true)]
        command: Vec<String>,
    },
}

/// How somebody new introduces themselves.
#[derive(Args)]
struct Newcomer {
    /// What people should call you. Not needed on a machine that is
    /// already yours.
    #[arg(long = "as")]
    name: Option<String>,
    /// The coordinator, if the invite is not a link.
    #[arg(long, env = "POTLUCK_SERVER")]
    server: Option<String>,
}

/// How much of the machine to lend.
#[derive(Args, Clone)]
struct Lend {
    /// At most this many CPUs. The default is all of them.
    #[arg(long)]
    cpus: Option<u32>,
    /// At most this much memory, as in 8G.
    #[arg(long, value_parser = parse_memory)]
    memory: Option<u64>,
    /// How many builds at once. The default is one for every 4 CPUs.
    #[arg(long)]
    jobs: Option<u32>,
}

impl From<Lend> for Limits {
    fn from(lend: Lend) -> Self {
        Self {
            cpus: lend.cpus,
            memory: lend.memory,
            slots: lend.jobs,
        }
    }
}

/// Memory in MiB, from a number of GiB or MiB.
fn parse_memory(text: &str) -> Result<u64> {
    let (number, unit) = text.split_at(
        text.find(|c: char| !c.is_ascii_digit())
            .unwrap_or(text.len()),
    );
    let number: u64 = number
        .parse()
        .context("memory is a number and a unit, as in 8G")?;
    let mib = match unit {
        "G" | "GB" | "GiB" => number * MIB_PER_GIB,
        "M" | "MB" | "MiB" => number,
        _ => bail!("memory is in G or M, as in 8G"),
    };
    ensure!(mib > 0, "no memory is too little");
    Ok(mib)
}

fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::from_default_env())
        .with_writer(io::stderr)
        .init();
    let cli = Cli::parse();

    let here = Here {
        state: cli.state,
        socket: cli.socket,
    };
    match cli.command {
        Action::Create {
            potluck,
            hidden,
            join,
        } => {
            let listing = if hidden {
                Listing::Hidden
            } else {
                Listing::Listed
            };
            let question = Question::Create {
                potluck,
                member: join.name.or_else(user_name),
                listing,
            };
            let server = join
                .server
                .or_else(|| here.state().ok()?.server())
                .context("say which coordinator, with --server or POTLUCK_SERVER")?;
            here.enter(&server, question)?;
            if listing == Listing::Listed {
                println!(
                    "Its name and totals are on the public list at {server}. \
                     An admin can change that on the potluck's page."
                );
            }
            here.print_invites()
        }
        Action::Join { link, join } => {
            let pasted = Pasted::parse(&link)?;
            let question = match pasted.kind {
                Kind::Invite => Question::Join {
                    invite: pasted.code,
                    member: join.name.or_else(user_name),
                },
                Kind::Code => Question::Link { code: pasted.code },
            };
            let server = pasted
                .server
                .or(join.server)
                .or_else(|| here.state().ok()?.server())
                .context("paste the whole link, or say which coordinator with --server")?;
            here.enter(&server, question)
        }
        Action::Invite => here.print_invites(),
        Action::Open => {
            println!("{}", here.make_link()?);
            Ok(())
        }
        Action::Status => match here.ask(Question::Status)? {
            Answer::Status(status) => {
                print_status(&status);
                Ok(())
            }
            other => bail!(hook::problem(&other)),
        },
        Action::Build {
            prefer,
            relay,
            arguments,
        } => {
            let status = here.build(prefer, relay, &arguments)?;
            process::exit(status.code().unwrap_or(1));
        }
        Action::Test { relay } => here.test(relay),
        Action::Worker { lend, relay } => {
            if !is_root() {
                return Err(ask_for_root());
            }
            apply_limits(&lend)?;
            let options = daemon::Options {
                socket: here.socket.clone(),
                // The person behind sudo may speak to the worker.
                group: env::var("SUDO_GID").ok(),
                relay,
                lend: Some(lend.into()),
            };
            here.serve(options)
        }
        Action::Daemon {
            group,
            relay,
            lend,
            limits,
        } => here.serve(daemon::Options {
            socket: here.socket.clone(),
            group,
            relay,
            lend: lend.then(|| limits.into()),
        }),
        Action::Hook(options) => hook::run(&options, &here.socket),
        Action::Dial { job, .. } => dial(&here.socket, job),
        Action::Speed => {
            println!("{}", speed::measure());
            Ok(())
        }
        Action::Measure { into, command } => measure(&into, &command),
    }
}

/// This machine, as the command line finds it: with a service running or
/// without.
struct Here {
    state: Option<PathBuf>,
    socket: PathBuf,
}

impl Here {
    fn state(&self) -> Result<State> {
        // With a service here, the service's key is the machine's. The
        // socket's directory says nothing: a worker that was stopped
        // leaves one behind.
        let has_service = Path::new(SYSTEM_DIRECTORY).exists();
        ensure!(
            self.state.is_some() || is_root() || !has_service,
            "potluck runs as a service here: use sudo"
        );
        State::open(self.state.clone())
    }

    fn account(&self, server: &str) -> Result<Account> {
        Ok(Account {
            server: server.into(),
            key: self.state()?.key()?,
            name: machine_name(),
        })
    }

    /// Ask the service, or the coordinator if there is no service.
    fn ask(&self, question: Question) -> Result<Answer> {
        if UnixStream::connect(&self.socket).is_ok() {
            return hook::ask(&self.socket, question);
        }

        let server = self
            .state()?
            .server()
            .context("this machine is in no potluck yet: run `potluck join` or `potluck create`")?;
        runtime()?.block_on(coordinator::ask_once(self.account(&server)?, question))
    }

    /// Create, join or be linked: what makes a machine somebody's.
    fn enter(&self, server: &str, question: Question) -> Result<()> {
        let server = server.trim_end_matches('/');
        let state = self.state()?;
        let answer = runtime()?.block_on(coordinator::ask_once(self.account(server)?, question))?;
        let Answer::Joined {
            potluck,
            member,
            standing,
        } = answer
        else {
            bail!(hook::problem(&answer));
        };

        state.set_server(server)?;
        if potluck.is_empty() {
            println!("This machine is {member}'s now.");
        } else {
            println!("You are {member}. The potluck's page: {server}/p/{potluck}");
        }
        if standing == Standing::Waiting {
            println!("Somebody there has to let you in first. Until then you have no pool.");
        }
        // With a service the rest is the configuration's business.
        if Path::new(SYSTEM_DIRECTORY).exists() {
            println!("Nix asks the pool from now on. Sign a browser in with: potluck open");
            return Ok(());
        }
        println!("Sign a browser in:    potluck open");
        println!("Build with the pool:  potluck build nixpkgs#hello");
        println!("Lend this machine:    potluck worker");
        Ok(())
    }

    fn make_link(&self) -> Result<String> {
        let server = self.server()?;
        match self.ask(Question::MakeCode)? {
            Answer::Code { code } => Ok(format!("{server}/code/{code}")),
            other => bail!(hook::problem(&other)),
        }
    }

    fn print_invites(&self) -> Result<()> {
        let server = self.server()?;
        match self.ask(Question::Invites)? {
            Answer::Invites { invites } => {
                for invite in invites {
                    println!("{}: {server}/join/{}", invite.potluck, invite.code);
                }
                Ok(())
            }
            other => bail!(hook::problem(&other)),
        }
    }

    fn server(&self) -> Result<String> {
        self.state()?
            .server()
            .context("this machine is in no potluck yet")
    }

    fn serve(&self, options: daemon::Options) -> Result<()> {
        if let Some(directory) = options.socket.parent() {
            std::fs::create_dir_all(directory)?;
        }
        runtime()?.block_on(daemon::run(&self.state()?, options))
    }

    /// Run `nix build` with the hook set for this one command. If there
    /// is no service, one runs for as long as the command does.
    fn build(
        &self,
        prefer: hook::Prefer,
        relay: Option<RelayUrl>,
        arguments: &[String],
    ) -> Result<ExitStatus> {
        let mut socket = self.socket.clone();
        if UnixStream::connect(&socket).is_err() {
            socket = env::temp_dir().join(format!("potluck-{}.socket", process::id()));
            let options = daemon::Options {
                socket: socket.clone(),
                group: None,
                relay,
                lend: None,
            };
            let state = self.state()?;
            thread::spawn(move || {
                let error =
                    runtime().and_then(|runtime| runtime.block_on(daemon::run(&state, options)));
                eprintln!("potluck stopped: {error:?}");
            });
            wait_for(&socket)?;
        }

        let hook = format!(
            "{} --socket {} hook --prefer {}",
            env::current_exe()?.display(),
            socket.display(),
            prefer.to_possible_value().context("a value")?.get_name(),
        );
        let status = Command::new("nix")
            .args(["--extra-experimental-features", "nix-command flakes"])
            .args(["build", "--option", "build-hook", &hook])
            .args(arguments)
            .status()
            .context("starting nix")?;

        if socket != self.socket {
            let _ = std::fs::remove_file(&socket);
        }
        Ok(status)
    }

    /// Build something that no store and no cache has, anywhere but here.
    fn test(&self, relay: Option<RelayUrl>) -> Result<()> {
        let now = SystemTime::now().duration_since(UNIX_EPOCH)?;
        let derivation = TEST_DERIVATION.replace("@unique@", &now.as_nanos().to_string());
        let arguments = [
            "--max-jobs",
            "0",
            "--no-link",
            // The log that names the machine.
            "--log-format",
            "raw-with-logs",
            "--impure",
            "--expr",
            &derivation,
        ]
        .map(String::from);

        let started = Instant::now();
        let status = self.build(hook::Prefer::Pool, relay, &arguments)?;
        ensure!(
            status.success(),
            "the pool did not build it. If Nix says that local builds are disabled, \
             no other machine in your potlucks is online and builds for this system"
        );
        println!(
            "The pool works. That took {:.1} s.",
            started.elapsed().as_secs_f64()
        );
        Ok(())
    }
}

/// What `potluck test` builds: three things that need each other, as the
/// potluck's page draws them with lines. They want nothing but the
/// sandbox's shell.
const TEST_DERIVATION: &str = r#"let
  make = name: from: derivation {
    inherit name from;
    unique = "@unique@";
    system = builtins.currentSystem;
    builder = "/bin/sh";
    args = [ "-c" "echo hello from the pool; echo ok > $out" ];
    allowSubstitutes = false;
  };
  flour = make "potluck-test-flour" null;
  dough = make "potluck-test-dough" flour;
in make "potluck-test-bread" dough"#;

fn wait_for(socket: &Path) -> Result<()> {
    let started = Instant::now();
    while UnixStream::connect(socket).is_err() {
        ensure!(
            started.elapsed() < READY_TIMEOUT,
            "potluck did not get ready in time"
        );
        thread::sleep(READY_POLL);
    }
    Ok(())
}

fn runtime() -> Result<tokio::runtime::Runtime> {
    Ok(tokio::runtime::Runtime::new()?)
}

/// What to call somebody who did not say.
fn user_name() -> Option<String> {
    env::var("SUDO_USER").or_else(|_| env::var("USER")).ok()
}

/// Start again under sudo, which asks for the password. A worker builds
/// in this machine's store. Gives back only what went wrong.
fn ask_for_root() -> anyhow::Error {
    let again = || -> Result<std::convert::Infallible> {
        eprintln!("A worker builds in this machine's Nix store, so it runs as root.");
        // sudo drops the environment, and some options come from there.
        let options = env::vars_os().filter(|(name, _)| {
            name.to_str()
                .is_some_and(|name| name.starts_with("POTLUCK_"))
        });
        let mut command = Command::new("sudo");
        command.arg("env");
        for (name, value) in options {
            let mut pair = name;
            pair.push("=");
            pair.push(value);
            command.arg(pair);
        }
        let error = command
            .arg(env::current_exe()?)
            .args(env::args_os().skip(1))
            .exec();
        Err(error).context("starting sudo")
    };
    match again() {
        Err(error) => error,
    }
}

/// Start again in a scope of systemd's that has the limits, so that they
/// hold for every build and for all builds together.
fn apply_limits(lend: &Lend) -> Result<()> {
    const PERCENT_PER_CPU: u32 = 100;
    if env::var_os(LIMITED).is_some() || (lend.cpus.is_none() && lend.memory.is_none()) {
        return Ok(());
    }

    let mut command = Command::new("systemd-run");
    command.args(["--scope", "--quiet", "--collect"]);
    if let Some(cpus) = lend.cpus {
        command.arg(format!("--property=CPUQuota={}%", cpus * PERCENT_PER_CPU));
    }
    if let Some(memory) = lend.memory {
        command.arg(format!("--property=MemoryMax={memory}M"));
    }
    let error = command
        .arg("--")
        .arg(env::current_exe()?)
        .args(env::args_os().skip(1))
        .env(LIMITED, "1")
        .exec();
    Err(error).context("starting systemd-run, which holds a worker to its limits")
}

fn dial(socket: &Path, job: JobId) -> Result<()> {
    let mut stream = UnixStream::connect(socket)
        .with_context(|| format!("no potluck service at {}", socket.display()))?;
    writeln!(stream, "{}", serde_json::to_string(&Request::Dial { job })?)?;

    let mut output = BufReader::new(stream.try_clone()?);
    let mut line = String::new();
    ensure!(
        output.read_line(&mut line)? > 0,
        "could not reach the machine that was chosen"
    );

    // Nix may keep our stdin open after the far side is done, so nobody
    // waits for this thread.
    thread::spawn(move || {
        let _ = io::copy(&mut io::stdin(), &mut stream);
        let _ = stream.shutdown(std::net::Shutdown::Write);
    });
    let mut stdout = io::stdout().lock();
    let mut buffer = vec![0; 64 * 1024];
    loop {
        let count = output.read(&mut buffer)?;
        if count == 0 {
            return Ok(());
        }
        // Nix waits for every answer, so none may sit in a buffer.
        stdout.write_all(&buffer[..count])?;
        stdout.flush()?;
    }
}

fn measure(into: &Path, command: &[String]) -> Result<()> {
    let (program, arguments) = command.split_first().context("no command")?;
    let child = Command::new(program)
        .args(arguments)
        .spawn()
        .with_context(|| format!("starting {program}"))?;
    let cpu_seconds = worker::wait(child.id() as libc::pid_t)?;
    Ok(std::fs::write(into, format!("{cpu_seconds}"))?)
}

fn print_status(status: &Status) {
    const HOUR: f64 = 3600.0;

    println!("{}", status.member);
    for potluck in &status.potlucks {
        let hours = potluck.credit / HOUR;
        println!("  {}: {hours:+.1} CPU-hours of credit", potluck.name);
    }
    for potluck in &status.waiting {
        println!("  {potluck}: waiting to be let in");
    }
    for machine in &status.machines {
        let lent = match (&machine.offer, machine.online) {
            (Some(offer), _) => {
                format!("lends {} CPUs, {} builds at once", offer.cpus, offer.slots)
            }
            (None, true) => "online, lends nothing".into(),
            (None, false) => "offline".into(),
        };
        println!("  {}: {lent}", machine.name);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Memory is read in the units people write, and kept in MiB.
    #[test]
    fn memory_has_a_unit() {
        assert_eq!(parse_memory("8G").unwrap(), 8192);
        assert_eq!(parse_memory("512MiB").unwrap(), 512);
        assert!(parse_memory("8").is_err());
        assert!(parse_memory("G").is_err());
        assert!(parse_memory("0G").is_err());
    }

    // The command line is put together at run time, and clap checks its
    // rules only then.
    #[test]
    fn the_command_line_is_sound() {
        use clap::CommandFactory;
        Cli::command().debug_assert();
    }
}
