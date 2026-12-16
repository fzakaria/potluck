//! Nix's `build-hook`, between nix-daemon and Nix's own hook.
//!
//! nix-daemon starts the hook with its settings on stdin, then asks for
//! each build: `try`, with the system, the derivation and the features
//! the build requires. The hook answers on stderr:
//!
//!   # accept     the hook builds it
//!   # postpone   nobody is free; nix-daemon asks again later
//!   # decline    nix-daemon builds it here, or fails if it cannot
//!
//! This hook chooses the machine. For an accepted build it starts
//! `nix __build-remote`, replays the settings with `builders` set to the
//! one machine, repeats the question, and copies bytes from then on.

use std::{
    collections::BTreeSet,
    io::{self, BufRead, BufReader, BufWriter, Read, Write},
    path::PathBuf,
    process::{Child, Command, Stdio},
    str::FromStr,
    thread,
};

use anyhow::{Context, Result, bail};
use clap::{Args, ValueEnum};

/// The setting that names the remote machines.
const BUILDERS: &str = "builders";

/// The setting that lets a remote machine fetch a build's inputs from
/// its own substituters. Nix has it off, and then the client uploads
/// every input, the compiler included.
const BUILDERS_USE_SUBSTITUTES: &str = "builders-use-substitutes";
const ENABLED: &str = "true";

/// What nix-daemon calls a question.
const TRY: &str = "try";

const REPLY_ACCEPT: &str = "# accept";
const REPLY_POSTPONE: &str = "# postpone";
const REPLY_DECLINE: &str = "# decline";
const REPLY_PREFIX: &str = "# ";

/// The Nix wire format pads a string to a multiple of this many bytes.
const PADDING: usize = 8;

/// No setting, path or feature comes near this length. A longer one
/// means the two sides have lost their place in the stream.
const MAX_STRING: u64 = 16 * 1024 * 1024;

#[derive(Args)]
pub struct Options {
    /// This machine's key, which `dial` uses.
    #[arg(long)]
    key: PathBuf,
    /// Passed on to `dial`.
    #[arg(long)]
    bind: Option<String>,
    /// Passed on to `dial`.
    #[arg(long)]
    relay: Option<String>,
    /// A machine, as `name,system,feature+feature,ticket file`. While a
    /// file `<ticket file>.busy` exists the machine takes no build: the
    /// spike's stand-in for a coordinator with nobody free.
    #[arg(long, required = true)]
    machine: Vec<Machine>,
    #[arg(long, value_enum, default_value_t = Prefer::Here)]
    prefer: Prefer,
    /// Nix, whose own hook does the copying and the building.
    #[arg(long, default_value = "nix")]
    nix: PathBuf,
    /// nix-daemon's last argument.
    verbosity: String,
}

#[derive(Clone, Debug)]
struct Machine {
    name: String,
    system: String,
    features: BTreeSet<String>,
    ticket_file: PathBuf,
}

impl FromStr for Machine {
    type Err = anyhow::Error;

    fn from_str(text: &str) -> Result<Self> {
        let fields: Vec<&str> = text.split(',').collect();
        let [name, system, features, ticket_file] = fields[..] else {
            bail!("a machine is name,system,features,ticket file");
        };

        Ok(Self {
            name: name.into(),
            system: system.into(),
            features: features
                .split('+')
                .filter(|feature| !feature.is_empty())
                .map(String::from)
                .collect(),
            ticket_file: ticket_file.into(),
        })
    }
}

/// What nix-daemon asks about one build.
struct Question {
    /// 1 while nix-daemon runs fewer builds than its `max-jobs`, else 0.
    free_slots_here: u64,
    system: String,
    derivation: String,
    features: BTreeSet<String>,
}

/// Whether the machine that asks could do the build itself.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Here {
    /// Right away: the build fits and a slot is free.
    Now,
    /// Not now, or never.
    Cannot,
}

/// Who gets a build that both this machine and the pool could do now.
#[derive(Clone, Copy, PartialEq, Eq, ValueEnum)]
enum Prefer {
    /// This machine: nothing is copied, and nobody is asked for a favour.
    Here,
    /// The pool, as Nix's own hook does with its remote machines.
    Pool,
}

enum Decision<'a> {
    Accept(&'a Machine),
    Postpone,
    Decline,
}

pub fn run(options: &Options) -> Result<()> {
    let mut input = BufReader::new(io::stdin());
    let settings = read_settings(&mut input)?;

    while let Some(question) = read_question(&mut input)? {
        let here = here(&settings, &question);
        let machine = match decide(&options.machine, &question, here, options.prefer) {
            Decision::Accept(machine) => machine,
            Decision::Postpone => {
                reply(REPLY_POSTPONE)?;
                continue;
            }
            Decision::Decline => {
                reply(REPLY_DECLINE)?;
                continue;
            }
        };

        let mut child = start_nix_hook(options, machine)?;
        let mut output = BufReader::new(child.stderr.take().context("no stderr")?);
        let mut child_input = BufWriter::new(child.stdin.take().context("no stdin")?);

        write_settings(&mut child_input, &settings, &builders_line(machine)?)?;
        write_question(&mut child_input, &question)?;
        child_input.flush()?;

        // The worker may have left since it was chosen.
        if !relay_reply(&mut output, machine)? {
            drop(child_input);
            child.wait()?;
            reply(REPLY_DECLINE)?;
            continue;
        }

        // The build is the child's now. nix-daemon keeps its end of our
        // stdin open until the build is over, so the copy has a thread
        // of its own that nobody waits for.
        thread::spawn(move || {
            let _ = io::copy(&mut input, &mut child_input);
            let _ = child_input.flush();
        });
        io::copy(&mut output, &mut io::stderr())?;

        let status = child.wait()?;
        std::process::exit(status.code().unwrap_or(1));
    }

    Ok(())
}

/// Judge this machine by the settings nix-daemon sent.
fn here(settings: &[(String, String)], question: &Question) -> Here {
    let words = |wanted: &'static str| {
        settings
            .iter()
            .filter(move |(name, _)| name == wanted)
            .flat_map(|(_, value)| value.split_whitespace())
    };

    let system_fits = words("system")
        .chain(words("extra-platforms"))
        .any(|system| system == question.system);
    let features_fit = question
        .features
        .iter()
        .all(|wanted| words("system-features").any(|feature| feature == wanted));

    if question.free_slots_here > 0 && system_fits && features_fit {
        Here::Now
    } else {
        Here::Cannot
    }
}

fn decide<'a>(
    machines: &'a [Machine],
    question: &Question,
    here: Here,
    prefer: Prefer,
) -> Decision<'a> {
    if here == Here::Now && prefer == Prefer::Here {
        return Decision::Decline;
    }

    let fitting: Vec<&Machine> = machines
        .iter()
        .filter(|machine| machine.system == question.system)
        .filter(|machine| question.features.is_subset(&machine.features))
        .collect();

    // Nobody in the pool could ever build it. Waiting would be forever.
    if fitting.is_empty() {
        return Decision::Decline;
    }

    let free = fitting
        .into_iter()
        .find(|machine| !machine.ticket_file.with_extension("busy").exists());

    match free {
        Some(machine) => Decision::Accept(machine),
        // nix-daemon holds a postponed build back even when it has a
        // slot for the build, so only a build it cannot do may wait.
        None if here == Here::Now => Decision::Decline,
        None => Decision::Postpone,
    }
}

fn reply(answer: &str) -> Result<()> {
    writeln!(io::stderr(), "{answer}")?;
    Ok(())
}

fn start_nix_hook(options: &Options, machine: &Machine) -> Result<Child> {
    let mut command = Command::new(&options.nix);
    command
        .args(["__build-remote", &options.verbosity])
        .env("POTLUCK_KEY", &options.key)
        .env("POTLUCK_TICKET_FILE", &machine.ticket_file)
        .stdin(Stdio::piped())
        .stderr(Stdio::piped());
    if let Some(bind) = &options.bind {
        command.env("POTLUCK_BIND", bind);
    }
    if let Some(relay) = &options.relay {
        command.env("POTLUCK_RELAY", relay);
    }

    // File descriptors 4 and 5, the build's log, are inherited.
    command.spawn().context("starting nix __build-remote")
}

/// The machines file with one machine in it.
///
/// For the host `localhost` Nix runs the remote program itself, with no
/// ssh. The job number is there because Nix names its lock files after
/// the address: two builds on one address would take turns.
fn builders_line(machine: &Machine) -> Result<String> {
    let program = std::env::current_exe()?;
    let features = match machine.features.len() {
        0 => "-".to_string(),
        _ => Vec::from_iter(machine.features.iter().cloned()).join(","),
    };

    Ok(format!(
        "ssh-ng://localhost?remote-program={}%20dial%20--job%20{} {} - 1 1 {features} - -",
        program.display(),
        std::process::id(),
        machine.system,
    ))
}

/// Pass on what Nix's hook says up to its answer, and the machine's
/// name after it. True if the answer was to accept.
fn relay_reply(output: &mut impl BufRead, machine: &Machine) -> Result<bool> {
    let mut line = String::new();
    loop {
        line.clear();
        if output.read_line(&mut line)? == 0 {
            bail!("nix __build-remote ended without an answer");
        }

        let text = line.trim_end();
        if !text.starts_with(REPLY_PREFIX) {
            io::stderr().write_all(line.as_bytes())?;
            continue;
        }
        if text != REPLY_ACCEPT {
            return Ok(false);
        }

        // The next line is the address, which Nix shows to the person
        // waiting. The machine's name says more.
        line.clear();
        output.read_line(&mut line)?;
        reply(REPLY_ACCEPT)?;
        reply(&format!("potluck://{}", machine.name))?;
        return Ok(true);
    }
}

fn read_settings(input: &mut impl Read) -> Result<Vec<(String, String)>> {
    let mut settings = Vec::new();
    while read_number(input)? != 0 {
        settings.push((read_string(input)?, read_string(input)?));
    }
    Ok(settings)
}

fn write_settings(
    output: &mut impl Write,
    settings: &[(String, String)],
    builders: &str,
) -> Result<()> {
    for (name, value) in settings {
        let value = match name.as_str() {
            BUILDERS => builders,
            BUILDERS_USE_SUBSTITUTES => ENABLED,
            _ => value,
        };
        write_number(output, 1)?;
        write_string(output, name)?;
        write_string(output, value)?;
    }
    write_number(output, 0)
}

/// The next question, or nothing once nix-daemon has no more builds.
fn read_question(input: &mut impl BufRead) -> Result<Option<Question>> {
    if input.fill_buf()?.is_empty() {
        return Ok(None);
    }
    if read_string(input)? != TRY {
        return Ok(None);
    }

    let free_slots_here = read_number(input)?;
    let system = read_string(input)?;
    let derivation = read_string(input)?;
    let count = read_number(input)?;
    let features = (0..count)
        .map(|_| read_string(input))
        .collect::<Result<_>>()?;

    Ok(Some(Question {
        free_slots_here,
        system,
        derivation,
        features,
    }))
}

fn write_question(output: &mut impl Write, question: &Question) -> Result<()> {
    write_string(output, TRY)?;
    write_number(output, question.free_slots_here)?;
    write_string(output, &question.system)?;
    write_string(output, &question.derivation)?;
    write_number(output, question.features.len() as u64)?;
    for feature in &question.features {
        write_string(output, feature)?;
    }
    Ok(())
}

fn read_number(input: &mut impl Read) -> Result<u64> {
    let mut bytes = [0; 8];
    input.read_exact(&mut bytes)?;
    Ok(u64::from_le_bytes(bytes))
}

fn write_number(output: &mut impl Write, number: u64) -> Result<()> {
    Ok(output.write_all(&number.to_le_bytes())?)
}

fn read_string(input: &mut impl Read) -> Result<String> {
    let length = read_number(input)?;
    if length > MAX_STRING {
        bail!("a string of {length} bytes");
    }

    let length = length as usize;
    let mut bytes = vec![0; length.next_multiple_of(PADDING)];
    input.read_exact(&mut bytes)?;
    bytes.truncate(length);
    Ok(String::from_utf8(bytes)?)
}

fn write_string(output: &mut impl Write, text: &str) -> Result<()> {
    let padding = text.len().next_multiple_of(PADDING) - text.len();
    write_number(output, text.len() as u64)?;
    output.write_all(text.as_bytes())?;
    Ok(output.write_all(&[0; PADDING][..padding])?)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn question(system: &str, features: &[&str]) -> Question {
        Question {
            free_slots_here: 0,
            system: system.into(),
            derivation: "/nix/store/00000000000000000000000000000000-x.drv".into(),
            features: features.iter().map(|feature| feature.to_string()).collect(),
        }
    }

    // A question survives the wire format: written and read back, the
    // fields are the same, whatever padding their lengths need.
    #[test]
    fn question_round_trips() {
        let mut bytes = Vec::new();
        write_question(
            &mut bytes,
            &question("x86_64-linux", &["kvm", "big-parallel"]),
        )
        .unwrap();

        let read = read_question(&mut bytes.as_slice()).unwrap().unwrap();
        assert_eq!(read.system, "x86_64-linux");
        assert_eq!(read.features.len(), 2);
        assert!(read_question(&mut [].as_slice()).unwrap().is_none());
    }

    // Nix's hook is told the one machine, and told to let that machine
    // fetch inputs itself, whatever the person's own settings say. Every
    // other setting passes through unchanged.
    #[test]
    fn settings_are_replaced_for_the_worker() {
        let settings: Vec<(String, String)> = [
            ("builders", "@/etc/nix/machines"),
            ("builders-use-substitutes", "false"),
            ("cores", "4"),
        ]
        .map(|(name, value)| (name.into(), value.into()))
        .into();

        let mut bytes = Vec::new();
        write_settings(&mut bytes, &settings, "the-machine").unwrap();

        let values: Vec<String> = read_settings(&mut bytes.as_slice())
            .unwrap()
            .into_iter()
            .map(|(_, value)| value)
            .collect();
        assert_eq!(values, ["the-machine", "true", "4"]);
    }

    /// A pool of one machine, whose busy mark is in a directory of the
    /// test's own.
    struct Pool {
        directory: PathBuf,
        machines: Vec<Machine>,
    }

    impl Pool {
        fn new(test: &str) -> Self {
            let name = format!("potluck-{test}-{}", std::process::id());
            let directory = std::env::temp_dir().join(name);
            std::fs::create_dir_all(&directory).unwrap();

            let ticket = directory.join("leviathan.ticket");
            let machine = format!("leviathan,x86_64-linux,kvm,{}", ticket.display());
            Self {
                directory,
                machines: vec![machine.parse().unwrap()],
            }
        }

        fn occupy(&self) {
            std::fs::write(self.directory.join("leviathan.busy"), "").unwrap();
        }
    }

    impl Drop for Pool {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.directory);
        }
    }

    // A build this machine cannot do: accepted while the machine that
    // fits is free, postponed while that machine is busy, and declined
    // at once when no machine fits.
    #[test]
    fn pool_decides_by_fit_and_then_by_load() {
        let pool = Pool::new("fit");
        let decide = |system, features: &[&str]| {
            decide(
                &pool.machines,
                &question(system, features),
                Here::Cannot,
                Prefer::Here,
            )
        };

        assert!(matches!(
            decide("x86_64-linux", &["kvm"]),
            Decision::Accept(_)
        ));
        assert!(matches!(decide("aarch64-linux", &[]), Decision::Decline));
        assert!(matches!(
            decide("x86_64-linux", &["big-parallel"]),
            Decision::Decline
        ));

        pool.occupy();
        assert!(matches!(
            decide("x86_64-linux", &["kvm"]),
            Decision::Postpone
        ));
    }

    // A build this machine has a free slot for never waits for the pool,
    // and goes to the pool only if the person prefers the pool.
    #[test]
    fn a_free_slot_here_is_never_kept_waiting() {
        let pool = Pool::new("here");
        let decide = |prefer| {
            decide(
                &pool.machines,
                &question("x86_64-linux", &[]),
                Here::Now,
                prefer,
            )
        };

        assert!(matches!(decide(Prefer::Here), Decision::Decline));
        assert!(matches!(decide(Prefer::Pool), Decision::Accept(_)));

        pool.occupy();
        assert!(matches!(decide(Prefer::Here), Decision::Decline));
        assert!(matches!(decide(Prefer::Pool), Decision::Decline));
    }

    // Whether this machine can build is read off its own settings: the
    // system or an extra platform, every feature, and a free slot.
    #[test]
    fn this_machine_is_judged_by_its_settings() {
        let settings: Vec<(String, String)> = [
            ("system", "x86_64-linux"),
            ("extra-platforms", "aarch64-linux i686-linux"),
            ("system-features", "kvm"),
        ]
        .map(|(name, value)| (name.into(), value.into()))
        .into();
        let here = |system, features: &[&str], slots| {
            let mut question = question(system, features);
            question.free_slots_here = slots;
            here(&settings, &question)
        };

        assert!(here("x86_64-linux", &["kvm"], 1) == Here::Now);
        assert!(here("aarch64-linux", &[], 1) == Here::Now);
        assert!(here("x86_64-linux", &[], 0) == Here::Cannot);
        assert!(here("aarch64-darwin", &[], 1) == Here::Cannot);
        assert!(here("x86_64-linux", &["big-parallel"], 1) == Here::Cannot);
    }
}
