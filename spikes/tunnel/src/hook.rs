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
use clap::Args;

/// The setting that names the remote machines.
const BUILDERS: &str = "builders";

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
    /// Whether nix-daemon has a free slot for the build itself.
    can_build_here: u64,
    system: String,
    derivation: String,
    features: BTreeSet<String>,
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
        let machine = match decide(&options.machine, &question) {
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

fn decide<'a>(machines: &'a [Machine], question: &Question) -> Decision<'a> {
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
        let value = if name == BUILDERS { builders } else { value };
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

    let can_build_here = read_number(input)?;
    let system = read_string(input)?;
    let derivation = read_string(input)?;
    let count = read_number(input)?;
    let features = (0..count)
        .map(|_| read_string(input))
        .collect::<Result<_>>()?;

    Ok(Some(Question {
        can_build_here,
        system,
        derivation,
        features,
    }))
}

fn write_question(output: &mut impl Write, question: &Question) -> Result<()> {
    write_string(output, TRY)?;
    write_number(output, question.can_build_here)?;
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
            can_build_here: 0,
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

    // The three answers: a build that fits a free machine is accepted,
    // one that fits only a busy machine waits, and one that fits no
    // machine is declined at once.
    #[test]
    fn decides_by_fit_and_then_by_load() {
        let directory = std::env::temp_dir().join(format!("potluck-{}", std::process::id()));
        std::fs::create_dir_all(&directory).unwrap();
        let ticket = directory.join("leviathan.ticket");
        let machines: Vec<Machine> = vec![
            format!("leviathan,x86_64-linux,kvm,{}", ticket.display())
                .parse()
                .unwrap(),
        ];

        let fits = question("x86_64-linux", &["kvm"]);
        assert!(matches!(decide(&machines, &fits), Decision::Accept(_)));

        std::fs::write(directory.join("leviathan.busy"), "").unwrap();
        assert!(matches!(decide(&machines, &fits), Decision::Postpone));

        let wrong_system = question("aarch64-linux", &[]);
        assert!(matches!(
            decide(&machines, &wrong_system),
            Decision::Decline
        ));
        let wrong_feature = question("x86_64-linux", &["big-parallel"]);
        assert!(matches!(
            decide(&machines, &wrong_feature),
            Decision::Decline
        ));

        std::fs::remove_dir_all(&directory).unwrap();
    }
}
