//! What a machine keeps: its key, and which coordinator it belongs to.

use std::{
    env, fs,
    io::Write,
    os::unix::fs::OpenOptionsExt,
    path::{Path, PathBuf},
};

use anyhow::{Context, Result, bail, ensure};
use potluck_protocol::SecretKey;

/// Where the service keeps its state.
const SYSTEM_DIRECTORY: &str = "/var/lib/potluck";

const KEY_FILE: &str = "key";
const SERVER_FILE: &str = "server";

/// A key is readable by its owner alone.
const KEY_MODE: u32 = 0o600;

pub struct State {
    directory: PathBuf,
}

impl State {
    /// The directory that was asked for. Otherwise the service's for
    /// root, and one in the home directory for everybody else.
    ///
    /// Somebody who joined without sudo and then runs `sudo potluck
    /// worker` means the machine that joined.
    pub fn open(asked: Option<PathBuf>) -> Result<Self> {
        let directory = match asked {
            Some(directory) => directory,
            None if is_root() => root_directory(),
            None => config_home()?.join("potluck"),
        };
        fs::create_dir_all(&directory)
            .with_context(|| format!("creating {}", directory.display()))?;
        Ok(Self { directory })
    }

    pub fn key(&self) -> Result<SecretKey> {
        let path = self.directory.join(KEY_FILE);
        if path.exists() {
            let bytes = fs::read(&path).with_context(|| format!("reading {}", path.display()))?;
            let bytes: [u8; 32] = bytes.as_slice().try_into().context("a key is 32 bytes")?;
            return Ok(SecretKey::from_bytes(&bytes));
        }

        let key = SecretKey::generate();
        fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(KEY_MODE)
            .open(&path)
            .with_context(|| format!("creating {}", path.display()))?
            .write_all(&key.to_bytes())?;
        Ok(key)
    }

    /// The coordinator this machine has joined, if it has joined one.
    pub fn server(&self) -> Option<String> {
        let server = fs::read_to_string(self.directory.join(SERVER_FILE)).ok()?;
        Some(server.trim().to_string())
    }

    pub fn set_server(&self, server: &str) -> Result<()> {
        // One machine in two coordinators' pools would have its slots
        // given away twice.
        if let Some(known) = self.server() {
            ensure!(
                known == server,
                "this machine belongs to {known} already. Remove {} to start over",
                self.directory.display()
            );
        }
        Ok(fs::write(self.directory.join(SERVER_FILE), server)?)
    }
}

fn root_directory() -> PathBuf {
    let system = PathBuf::from(SYSTEM_DIRECTORY);
    if system.join(SERVER_FILE).exists() {
        return system;
    }

    match sudo_home() {
        Some(home) if home.join(".config/potluck").join(SERVER_FILE).exists() => {
            home.join(".config/potluck")
        }
        _ => system,
    }
}

/// The home directory of the person who ran sudo.
fn sudo_home() -> Option<PathBuf> {
    const HOME_FIELD: usize = 5;

    let user = env::var("SUDO_USER").ok()?;
    let accounts = fs::read_to_string("/etc/passwd").ok()?;
    accounts
        .lines()
        .map(|line| line.split(':').collect::<Vec<_>>())
        .find(|fields| fields[0] == user)
        .and_then(|fields| fields.get(HOME_FIELD).map(PathBuf::from))
}

fn config_home() -> Result<PathBuf> {
    if let Some(directory) = env::var_os("XDG_CONFIG_HOME") {
        return Ok(directory.into());
    }
    let home = env::var_os("HOME").context("HOME is not set")?;
    Ok(Path::new(&home).join(".config"))
}

pub fn is_root() -> bool {
    // SAFETY: geteuid has no arguments and cannot fail.
    unsafe { libc::geteuid() == 0 }
}

/// What people call this machine.
pub fn machine_name() -> String {
    fs::read_to_string("/proc/sys/kernel/hostname")
        .map(|name| name.trim().to_string())
        .unwrap_or_else(|_| "machine".into())
}

/// An invite or a code, as it was pasted: the whole link, or only the
/// last part of it.
pub struct Pasted {
    pub server: Option<String>,
    pub code: String,
}

impl Pasted {
    pub fn parse(text: &str) -> Result<Self> {
        let text = text.trim().trim_end_matches('/');
        let Some((scheme, rest)) = text.split_once("://") else {
            return Ok(Self {
                server: None,
                code: text.into(),
            });
        };

        let parts: Vec<&str> = rest.split('/').collect();
        let [host, _, code] = parts[..] else {
            bail!("{text} does not look like an invite or a code");
        };
        Ok(Self {
            server: Some(format!("{scheme}://{host}")),
            code: code.into(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // People paste the link or the code. Both give the code, and the link
    // also says which coordinator.
    #[test]
    fn links_and_codes_are_taken() {
        let link = Pasted::parse("https://potluck.example/join/club-abc/\n").unwrap();
        assert_eq!(link.server.as_deref(), Some("https://potluck.example"));
        assert_eq!(link.code, "club-abc");

        let code = Pasted::parse("club-abc").unwrap();
        assert!(code.server.is_none());
        assert_eq!(code.code, "club-abc");

        assert!(Pasted::parse("https://potluck.example").is_err());
    }
}
