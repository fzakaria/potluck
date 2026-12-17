//! Building for others: every job gets a `nix-daemon --stdio` of its own
//! on this machine's store.

use std::{
    collections::{BTreeSet, HashMap},
    fs, io,
    os::unix::process::CommandExt,
    path::Path,
    process::{Child, Command, Stdio},
    sync::{Arc, Mutex},
    time::Duration,
};

use anyhow::{Context, Result, ensure};
use iroh::{
    Endpoint,
    endpoint::{Connection, RecvStream, SendStream},
};
use potluck_protocol::{EndpointId, JobId, Offer, ToCoordinator};
use tokio::{
    process::{ChildStdin, ChildStdout},
    sync::oneshot,
    task, time,
};

use crate::{coordinator::Coordinator, speed, tunnel};

/// The client may arrive before the coordinator has told of it.
const EXPECT_TIMEOUT: Duration = Duration::from_secs(10);
const EXPECT_POLL: Duration = Duration::from_millis(50);

/// How long a nix-daemon whose client has left may take to stop its
/// build, before it is killed.
const STOP_TIMEOUT: Duration = Duration::from_secs(20);

/// How often to measure the CPU's speed again. Once takes a quarter of a
/// second of one CPU.
const MEASURE_INTERVAL: Duration = Duration::from_secs(600);

/// A build that wants many cores gets this many, unless told otherwise.
const CORES_PER_SLOT: u32 = 4;

const MIB: u64 = 1024 * 1024;

/// Where the kernel describes its CPUs, and where, for each one, it lists
/// the threads of the same core.
const CPUS: &str = "/sys/devices/system/cpu";
const SIBLINGS: &str = "topology/thread_siblings_list";

/// How much of the machine to lend.
#[derive(Clone, Copy)]
pub struct Limits {
    pub cpus: Option<u32>,
    /// In MiB.
    pub memory: Option<u64>,
    pub slots: Option<u32>,
}

/// Describe what this machine can do, as its Nix is configured.
pub fn offer(limits: Limits) -> Result<Offer> {
    let system = setting("system")?;
    let mut systems: BTreeSet<String> = BTreeSet::from([system.clone()]);
    // An x86-64 CPU runs 32-bit programs itself. Nix may list others that
    // only an emulator runs, which is no help to anybody.
    if system == "x86_64-linux" && setting("extra-platforms")?.contains("i686-linux") {
        systems.insert("i686-linux".into());
    }

    let here = std::thread::available_parallelism()?.get() as u32;
    let cpus = limits.cpus.unwrap_or(here).min(here);
    ensure!(cpus > 0, "a worker needs a CPU");
    let memory = memory_mib()?;

    Ok(Offer {
        systems,
        features: setting("system-features")?
            .split_whitespace()
            .map(String::from)
            .collect(),
        slots: limits
            .slots
            .unwrap_or_else(|| (cpus / CORES_PER_SLOT).max(1)),
        cpus: f64::from(cpus),
        cores: count_cores(Path::new(CPUS)),
        memory_mib: limits.memory.unwrap_or(memory).min(memory),
        speed: speed::measure(),
        relay: None,
        running: Vec::new(),
    })
}

fn setting(name: &str) -> Result<String> {
    let output = Command::new("nix")
        .args(["--extra-experimental-features", "nix-command"])
        .args(["config", "show", name])
        .output()
        .context("starting nix")?;
    ensure!(
        output.status.success(),
        "nix config show {name}: {}",
        String::from_utf8_lossy(&output.stderr).trim()
    );
    Ok(String::from_utf8(output.stdout)?.trim().to_string())
}

/// The real cores among the kernel's CPUs, which are threads where a core
/// runs two. None if the kernel does not say.
fn count_cores(cpus: &Path) -> Option<u32> {
    // The threads of a core all have the same list, so there are as many
    // different lists as there are cores.
    let cores: BTreeSet<String> = fs::read_dir(cpus)
        .ok()?
        .flatten()
        .filter_map(|cpu| fs::read_to_string(cpu.path().join(SIBLINGS)).ok())
        .collect();
    (!cores.is_empty()).then_some(cores.len() as u32)
}

fn memory_mib() -> Result<u64> {
    // SAFETY: sysconf takes a constant and returns a number.
    let (pages, page_size) = unsafe {
        (
            libc::sysconf(libc::_SC_PHYS_PAGES),
            libc::sysconf(libc::_SC_PAGESIZE),
        )
    };
    ensure!(pages > 0 && page_size > 0, "how much memory is there?");
    Ok(pages as u64 * page_size as u64 / MIB)
}

/// The jobs of this machine, and the offer that they come from.
#[derive(Clone)]
pub struct Worker {
    coordinator: Coordinator,
    offer: Arc<Offer>,
    /// The best measured so far. The offer has the first one.
    speed: Arc<Mutex<f64>>,
    jobs: Arc<Mutex<Jobs>>,
}

#[derive(Default)]
struct Jobs {
    /// Told of by the coordinator, and not arrived yet.
    expected: HashMap<JobId, EndpointId>,
    /// Under way. Sending stops the job.
    running: HashMap<JobId, oneshot::Sender<()>>,
}

impl Worker {
    pub fn new(coordinator: Coordinator, offer: Offer) -> Self {
        Self {
            coordinator,
            speed: Arc::new(Mutex::new(offer.speed)),
            offer: Arc::new(offer),
            jobs: Arc::default(),
        }
    }

    fn jobs(&self) -> std::sync::MutexGuard<'_, Jobs> {
        self.jobs.lock().expect("the jobs are not poisoned")
    }

    /// Tell the coordinator what there is to lend. It gives up a started
    /// job that the offer does not name, so the jobs stay locked until the
    /// offer is on its way.
    pub fn announce(&self) {
        let speed = *self.speed.lock().expect("the speed is not poisoned");
        let jobs = self.jobs();
        self.coordinator.say(ToCoordinator::Offer(Offer {
            running: jobs.running.keys().copied().collect(),
            speed,
            ..(*self.offer).clone()
        }));
    }

    /// Measure the speed again from time to time, and announce a better one.
    pub async fn keep_measuring(self) {
        loop {
            time::sleep(MEASURE_INTERVAL).await;
            let Ok(measured) = task::spawn_blocking(speed::measure).await else {
                continue;
            };
            let better = speed::raise(
                &mut self.speed.lock().expect("the speed is not poisoned"),
                measured,
            );
            if better {
                eprintln!("measured {measured:.2} of the reference speed");
                self.announce();
            }
        }
    }

    pub fn expect(&self, job: JobId, client: EndpointId) {
        self.jobs().expected.insert(job, client);
    }

    pub fn cancel(&self, job: JobId) {
        let mut jobs = self.jobs();
        jobs.expected.remove(&job);
        if let Some(stop) = jobs.running.remove(&job) {
            let _ = stop.send(());
        }
    }

    /// Take connections for as long as the endpoint lives.
    pub async fn serve(self, endpoint: Endpoint) {
        while let Some(incoming) = endpoint.accept().await {
            let worker = self.clone();
            tokio::spawn(async move {
                match incoming.await {
                    Ok(connection) => worker.serve_client(connection).await,
                    Err(error) => eprintln!("a connection failed: {error:#}"),
                }
            });
        }
    }

    async fn serve_client(self, connection: Connection) {
        while let Ok((send, recv)) = connection.accept_bi().await {
            let worker = self.clone();
            let connection = connection.clone();
            tokio::spawn(async move {
                if let Err(error) = worker.serve_job(&connection, send, recv).await {
                    eprintln!("a job failed: {error:#}");
                }
            });
        }
    }

    async fn serve_job(
        &self,
        connection: &Connection,
        send: SendStream,
        mut recv: RecvStream,
    ) -> Result<()> {
        let job = tunnel::read_job(&mut recv).await?;
        let client = connection.remote_id();
        if !self.is_expected(job, client).await {
            connection.close(tunnel::CLOSE_CODE.into(), b"nobody told me of you");
            anyhow::bail!("refused {client}, who asked for job {job}");
        }

        let (stop, stopped) = oneshot::channel();
        self.jobs().running.insert(job, stop);
        self.coordinator.say(ToCoordinator::Started { job });

        let result = self.build(connection, send, recv, stopped).await;

        // In this order, or an offer could leave the job out before the
        // coordinator knows that it ended.
        let cpu_seconds = *result.as_ref().unwrap_or(&0.0);
        self.coordinator
            .say(ToCoordinator::Ended { job, cpu_seconds });
        self.jobs().running.remove(&job);
        result.map(|_| ())
    }

    /// The key that comes has to be the one the coordinator named. That
    /// is all that stands between a stranger and this machine's store.
    async fn is_expected(&self, job: JobId, client: EndpointId) -> bool {
        let told = async {
            loop {
                if self.jobs().expected.get(&job) == Some(&client) {
                    self.jobs().expected.remove(&job);
                    return;
                }
                time::sleep(EXPECT_POLL).await;
            }
        };
        time::timeout(EXPECT_TIMEOUT, told).await.is_ok()
    }

    /// Run one nix-daemon, and return the CPU time it used.
    async fn build(
        &self,
        connection: &Connection,
        mut send: SendStream,
        mut recv: RecvStream,
        stopped: oneshot::Receiver<()>,
    ) -> Result<f64> {
        let (child, mut stdin, mut stdout) = self.start_daemon()?;
        let process = child.id() as libc::pid_t;

        // A client that has sent everything closes its half, and then
        // the daemon's input has to end too, or the daemon never does.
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
        tokio::select! {
            result = async { tokio::try_join!(upload, download) } => { result.ok(); }
            _ = connection.closed() => {}
            _ = stopped => {}
        }
        drop(stdout);

        // Its pipes are closed, which is how a daemon learns that its
        // client has left. It stops the build and ends.
        let mut ended = task::spawn_blocking(move || wait(process));
        if let Ok(cpu_seconds) = time::timeout(STOP_TIMEOUT, &mut ended).await {
            return cpu_seconds?;
        }
        // SAFETY: the process is ours and has not been waited for, so the
        // number is still its own.
        unsafe { libc::kill(process, libc::SIGKILL) };
        ended.await?
    }

    fn start_daemon(&self) -> Result<(Child, ChildStdin, ChildStdout)> {
        // `build-hook` is empty so that a friend's build is built here and
        // not sent around the pool again.
        let cores = (self.offer.cpus as u32 / self.offer.slots).max(1);
        let settings = format!(
            "{}\nbuild-hook =\nbuilders =\nmax-jobs = 1\ncores = {cores}\n",
            std::env::var("NIX_CONFIG").unwrap_or_default()
        );

        let mut child = Command::new("nix-daemon")
            .arg("--stdio")
            .env("NIX_CONFIG", settings)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            // A signal meant for the service is not meant for the build.
            .process_group(0)
            .spawn()
            .context("starting nix-daemon")?;

        let stdin = child.stdin.take().context("nix-daemon has no stdin")?;
        let stdout = child.stdout.take().context("nix-daemon has no stdout")?;
        Ok((
            child,
            ChildStdin::from_std(stdin)?,
            ChildStdout::from_std(stdout)?,
        ))
    }
}

/// Wait for a process, and return the CPU time that it and everything it
/// waited for has used. The build is among them.
pub fn wait(process: libc::pid_t) -> Result<f64> {
    let mut status = 0;
    // SAFETY: rusage is plain numbers, for which zero is a value.
    let mut usage: libc::rusage = unsafe { std::mem::zeroed() };
    loop {
        // SAFETY: both pointers are to live values of the right type.
        let waited = unsafe { libc::wait4(process, &mut status, 0, &mut usage) };
        if waited == process {
            break;
        }
        let error = io::Error::last_os_error();
        if error.kind() != io::ErrorKind::Interrupted {
            return Err(error).context("waiting for nix-daemon");
        }
    }

    let seconds = |time: libc::timeval| time.tv_sec as f64 + time.tv_usec as f64 / 1e6;
    Ok(seconds(usage.ru_utime) + seconds(usage.ru_stime))
}

#[cfg(test)]
mod tests {
    use super::*;

    // The CPU time of a process includes its children's: a shell that
    // does nothing itself and starts a busy one is billed for both.
    #[test]
    #[allow(clippy::zombie_processes, reason = "`wait` is what is tested")]
    fn children_are_billed() {
        let busy = "i=0; while [ $i -lt 200000 ]; do i=$((i+1)); done";
        let child = Command::new("sh")
            .args(["-c", &format!("sh -c '{busy}'; true")])
            .spawn()
            .unwrap();
        assert!(wait(child.id() as libc::pid_t).unwrap() > 0.01);
    }

    // Two threads of one core name each other in the kernel's files, and
    // count once. The files here are made up: two cores with two threads
    // each, one core with a single thread, and an entry that is no CPU.
    #[test]
    fn threads_of_a_core_count_once() {
        let dir = std::env::temp_dir().join(format!("potluck-cores-{}", std::process::id()));
        for (cpu, siblings) in [
            ("0", "0,3"),
            ("1", "1,4"),
            ("2", "2"),
            ("3", "0,3"),
            ("4", "1,4"),
        ] {
            let topology = dir.join(format!("cpu{cpu}/topology"));
            fs::create_dir_all(&topology).unwrap();
            fs::write(topology.join("thread_siblings_list"), siblings).unwrap();
        }
        fs::create_dir_all(dir.join("cpufreq")).unwrap();

        let cores = count_cores(&dir);
        fs::remove_dir_all(&dir).unwrap();
        assert_eq!(cores, Some(3));
        assert_eq!(count_cores(&dir), None, "nothing to read");
    }
}
