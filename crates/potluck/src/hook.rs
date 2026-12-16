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
//! This hook looks for a machine in three places, in this order: here,
//! the person's own remote builders, and the pool. For a build that the
//! pool takes it starts `nix __build-remote`, replays the settings with
//! `builders` set to the one machine, repeats the question, and copies
//! bytes from then on. The person's own builders are asked in the same
//! way, with their settings as they are.

use std::{
    collections::BTreeSet,
    fs,
    io::{self, BufRead, BufReader, BufWriter, Read, Write},
    os::unix::{net::UnixStream, process::parent_id},
    path::{Path, PathBuf},
    process::{Child, ChildStderr, ChildStdin, Command, Stdio},
    thread,
};

use anyhow::{Context, Result, bail};
use clap::{Args, ValueEnum};
use potluck_protocol::{Answer, Build, Outcome, Placement, Question as Ask};

use crate::daemon::Request;

/// The setting that names the remote machines.
const BUILDERS: &str = "builders";

/// The setting that lets a remote machine fetch a build's inputs from
/// its own substituters. Nix has it off, and then the client uploads
/// every input, the compiler included.
const BUILDERS_USE_SUBSTITUTES: &str = "builders-use-substitutes";
const ENABLED: &str = "true";

const NIX: &str = "nix";

/// What nix-daemon calls a question.
const TRY: &str = "try";

const REPLY_ACCEPT: &str = "# accept";
const REPLY_POSTPONE: &str = "# postpone";
const REPLY_DECLINE: &str = "# decline";
/// What Nix's own hook says when there are no builders at all.
const REPLY_DECLINE_FOR_GOOD: &str = "# decline-permanently";
const REPLY_PREFIX: &str = "# ";

/// The Nix wire format pads a string to a multiple of this many bytes.
const PADDING: usize = 8;

/// No setting, path or feature comes near this length. A longer one
/// means the two sides have lost their place in the stream.
const MAX_STRING: u64 = 16 * 1024 * 1024;

#[derive(Args)]
pub struct Options {
    #[arg(long, value_enum, default_value_t = Prefer::Here)]
    prefer: Prefer,
    /// Nix, whose own hook does the copying and the building. The default
    /// is the one that started this hook.
    #[arg(long)]
    nix: Option<PathBuf>,
    /// nix-daemon's last argument.
    verbosity: String,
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

/// Who gets a build that both this machine and others could do now.
#[derive(Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum Prefer {
    /// This machine: nothing is copied, and nobody is asked for a favour.
    Here,
    /// The pool, as Nix's own hook does with its remote machines.
    Pool,
}

pub fn run(options: &Options, socket: &Path) -> Result<()> {
    let mut input = BufReader::new(io::stdin());
    let settings = read_settings(&mut input)?;
    let mut own_builders = OwnBuilders::Unasked;

    while let Some(question) = read_question(&mut input)? {
        let here = here(&settings, &question);
        if here == Here::Now && options.prefer == Prefer::Here {
            reply(REPLY_DECLINE)?;
            continue;
        }

        let own = match own_builders.ask(options, &settings, &question)? {
            Own::Accepted(hook) => {
                let status = hook.build(input)?;
                std::process::exit(status);
            }
            Own::No => Load::Nobody,
            Own::Busy => Load::Busy,
        };

        let pool = match ask_pool(socket, &question) {
            Answer::Placed(placement) => {
                let Some(hook) =
                    start_pool_build(options, socket, &settings, &question, &placement)?
                else {
                    // The worker left after it was chosen. Ask again soon.
                    reply(postpone_unless(here))?;
                    continue;
                };
                let status = hook.build(input)?;
                report(socket, &placement, status);
                std::process::exit(status);
            }
            Answer::Busy => Load::Busy,
            Answer::Nobody => Load::Nobody,
            other => {
                // A pool out of reach is an empty one, and says so in
                // nix-daemon's log.
                eprintln!("potluck: {}", problem(&other));
                Load::Nobody
            }
        };

        if own == Load::Busy || pool == Load::Busy {
            reply(postpone_unless(here))?;
        } else {
            reply(REPLY_DECLINE)?;
        }
    }

    Ok(())
}

/// Machines that could do a build, and did not take it.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Load {
    /// Some could, later.
    Busy,
    /// There are none.
    Nobody,
}

/// nix-daemon holds a postponed build back even when it has a slot for
/// the build, so only a build that cannot run here may wait.
fn postpone_unless(here: Here) -> &'static str {
    match here {
        Here::Now => REPLY_DECLINE,
        Here::Cannot => REPLY_POSTPONE,
    }
}

// The pool.

fn ask_pool(socket: &Path, question: &Question) -> Answer {
    let build = Build {
        derivation: question.derivation.clone(),
        inputs: fs::read_to_string(&question.derivation)
            .map(|text| input_derivations(&text))
            .unwrap_or_default(),
        system: question.system.clone(),
        features: question.features.clone(),
    };
    ask(socket, Ask::Place(build)).unwrap_or_else(|error| Answer::Refused {
        reason: format!("{error:#}"),
    })
}

/// Ask the potluck service.
pub fn ask(socket: &Path, question: Ask) -> Result<Answer> {
    let mut stream = UnixStream::connect(socket)
        .with_context(|| format!("no potluck service at {}", socket.display()))?;
    let request = serde_json::to_string(&Request::Ask { question })?;
    writeln!(stream, "{request}")?;

    let mut line = String::new();
    BufReader::new(stream).read_line(&mut line)?;
    Ok(serde_json::from_str(&line)?)
}

pub fn problem(answer: &Answer) -> String {
    match answer {
        Answer::Refused { reason } => reason.clone(),
        other => format!("an answer that does not fit: {other:?}"),
    }
}

/// The derivations that a derivation's file names as inputs. In the file
/// each is the first of a pair, with the outputs that are wanted second.
fn input_derivations(text: &str) -> Vec<String> {
    text.split("(\"")
        .filter_map(|pair| pair.split_once("\",["))
        .map(|(path, _)| path)
        .filter(|path| path.ends_with(".drv") && !path.contains('"'))
        .map(String::from)
        .collect()
}

/// Hand a build to Nix's hook with the one machine. None if the machine
/// could not be reached.
fn start_pool_build(
    options: &Options,
    socket: &Path,
    settings: &[(String, String)],
    question: &Question,
    placement: &Placement,
) -> Result<Option<NixHook>> {
    let builders = builders_line(socket, question, placement)?;
    let mut hook = NixHook::start(options, settings, Some(&builders))?;
    if hook.ask(question)? != REPLY_ACCEPT {
        return Ok(None);
    }

    // After the answer comes the address, which Nix shows to the person
    // waiting. The machine's name says more.
    hook.read_line()?;
    reply(REPLY_ACCEPT)?;
    reply(&format!("{} ({}'s)", placement.name, placement.owner))?;
    Ok(Some(hook))
}

/// The machines file with one machine in it.
///
/// For the host `localhost` Nix runs the remote program itself, with no
/// ssh. The job's number keeps two builds on one machine apart, because
/// Nix names its lock files after the address.
fn builders_line(socket: &Path, question: &Question, placement: &Placement) -> Result<String> {
    let program = std::env::current_exe()?;
    let features = match question.features.len() {
        0 => "-".to_string(),
        _ => Vec::from_iter(question.features.iter().cloned()).join(","),
    };

    Ok(format!(
        "ssh-ng://localhost?remote-program={}%20--socket%20{}%20dial%20--job%20{} {} - 1 1 {features} - -",
        program.display(),
        socket.display(),
        placement.job,
        question.system,
    ))
}

/// Tell how the build ended. Only the pages want to know.
fn report(socket: &Path, placement: &Placement, status: i32) {
    let outcome = match status {
        0 => Outcome::Built,
        _ => Outcome::Failed,
    };
    let question = Ask::Outcome {
        job: placement.job,
        outcome,
    };
    let _ = ask(socket, question);
}

// The person's own remote builders.

enum OwnBuilders {
    Unasked,
    Asked(NixHook),
    None,
}

enum Own {
    Accepted(NixHook),
    Busy,
    No,
}

impl OwnBuilders {
    fn ask(
        &mut self,
        options: &Options,
        settings: &[(String, String)],
        question: &Question,
    ) -> Result<Own> {
        let mut hook = match std::mem::replace(self, Self::None) {
            Self::None => return Ok(Own::No),
            Self::Unasked => NixHook::start(options, settings, None)?,
            Self::Asked(hook) => hook,
        };

        let answer = hook.ask(question)?;
        if answer == REPLY_ACCEPT {
            let address = hook.read_line()?;
            reply(REPLY_ACCEPT)?;
            reply(address.trim_start_matches(REPLY_PREFIX))?;
            return Ok(Own::Accepted(hook));
        }
        if answer == REPLY_DECLINE_FOR_GOOD {
            return Ok(Own::No);
        }

        *self = Self::Asked(hook);
        Ok(if answer == REPLY_POSTPONE {
            Own::Busy
        } else {
            Own::No
        })
    }
}

/// The Nix that started this hook. Outside NixOS nix-daemon has no `nix`
/// on its PATH, but nix-daemon is a link to `nix`, so the running program
/// is the one to use, in the same version.
fn callers_nix() -> PathBuf {
    let caller = fs::read_link(format!("/proc/{}/exe", parent_id()));
    nix_or_path(caller.ok())
}

fn nix_or_path(caller: Option<PathBuf>) -> PathBuf {
    caller
        .filter(|program| program.file_name().is_some_and(|name| name == NIX))
        .unwrap_or_else(|| NIX.into())
}

/// A `nix __build-remote` of our own.
struct NixHook {
    child: Child,
    input: BufWriter<ChildStdin>,
    output: BufReader<ChildStderr>,
}

impl NixHook {
    fn start(
        options: &Options,
        settings: &[(String, String)],
        builders: Option<&str>,
    ) -> Result<Self> {
        // File descriptors 4 and 5, the build's log, are inherited.
        let mut child = Command::new(options.nix.clone().unwrap_or_else(callers_nix))
            .args(["__build-remote", &options.verbosity])
            .stdin(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .context("starting nix __build-remote")?;

        let mut input = BufWriter::new(child.stdin.take().context("no stdin")?);
        write_settings(&mut input, settings, builders)?;
        Ok(Self {
            output: BufReader::new(child.stderr.take().context("no stderr")?),
            input,
            child,
        })
    }

    /// Ask about one build. Whatever the hook says before its answer is
    /// passed on.
    fn ask(&mut self, question: &Question) -> Result<String> {
        write_question(&mut self.input, question)?;
        self.input.flush()?;
        loop {
            let line = self.read_line()?;
            if line.starts_with(REPLY_PREFIX) {
                return Ok(line);
            }
            eprintln!("{line}");
        }
    }

    fn read_line(&mut self) -> Result<String> {
        let mut line = String::new();
        if self.output.read_line(&mut line)? == 0 {
            bail!("nix __build-remote ended without an answer");
        }
        Ok(line.trim_end().to_string())
    }

    /// The build is this hook's now. nix-daemon keeps its end of our
    /// stdin open until the build is over, so the copy has a thread of
    /// its own that nobody waits for.
    fn build(self, mut input: impl Read + Send + 'static) -> Result<i32> {
        let Self {
            mut child,
            input: mut child_input,
            mut output,
        } = self;
        thread::spawn(move || {
            let _ = io::copy(&mut input, &mut child_input);
            let _ = child_input.flush();
        });
        io::copy(&mut output, &mut io::stderr())?;
        Ok(child.wait()?.code().unwrap_or(1))
    }
}

// This machine.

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

fn reply(answer: &str) -> Result<()> {
    writeln!(io::stderr(), "{answer}")?;
    Ok(())
}

// The wire.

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
    builders: Option<&str>,
) -> Result<()> {
    for (name, value) in settings {
        let value = match (name.as_str(), builders) {
            (BUILDERS, Some(builders)) => builders,
            (BUILDERS_USE_SUBSTITUTES, Some(_)) => ENABLED,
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

    // For the pool, Nix's hook is told the one machine, and told to let
    // that machine fetch inputs itself, whatever the person's settings
    // say. For the person's own builders nothing is changed.
    #[test]
    fn settings_are_replaced_for_the_worker() {
        let settings: Vec<(String, String)> = [
            ("builders", "@/etc/nix/machines"),
            ("builders-use-substitutes", "false"),
            ("cores", "4"),
        ]
        .map(|(name, value)| (name.into(), value.into()))
        .into();

        let replayed = |builders| {
            let mut bytes = Vec::new();
            write_settings(&mut bytes, &settings, builders).unwrap();
            let settings = read_settings(&mut bytes.as_slice()).unwrap();
            settings.into_iter().map(|(_, value)| value).collect()
        };

        let pool: Vec<String> = replayed(Some("the-machine"));
        assert_eq!(pool, ["the-machine", "true", "4"]);
        let own: Vec<String> = replayed(None);
        assert_eq!(own, ["@/etc/nix/machines", "false", "4"]);
    }

    // The hook runs the Nix that started the hook. Started by anything
    // else, such as a shell, the hook falls back on PATH.
    #[test]
    fn the_callers_nix_is_used() {
        let nix = PathBuf::from("/nix/store/abc-nix/bin/nix");
        assert_eq!(nix_or_path(Some(nix.clone())), nix);
        assert_eq!(nix_or_path(Some("/bin/bash".into())), Path::new("nix"));
        assert_eq!(nix_or_path(None), Path::new("nix"));
    }

    // The graph's edges come from the derivation's own file. Outputs and
    // arguments are in the same notation and are not edges.
    #[test]
    fn inputs_are_read_from_the_derivation() {
        let text = r#"Derive([("out","/nix/store/o-x","","")],[("/nix/store/a-bash.drv",["out"]),("/nix/store/b-gcc.drv",["lib","out"])],["/nix/store/c-builder.sh"],"x86_64-linux","/bin/sh",["-e","see a.drv"],[("out","/nix/store/o-x")])"#;
        assert_eq!(
            input_derivations(text),
            ["/nix/store/a-bash.drv", "/nix/store/b-gcc.drv"]
        );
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
