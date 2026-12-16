//! What the coordinator, the machines and the workers say to each other.
//!
//! Every machine keeps one WebSocket to the coordinator and sends JSON.
//! The coordinator speaks first, with a challenge, and the machine signs
//! the challenge with its iroh key. The same key is the machine's
//! address for other machines, so a machine has one identity.
//!
//! Builds never pass through the coordinator. A client opens an iroh
//! stream to a worker, sends the job's number, and from then on the
//! stream carries Nix's own protocol.

use std::collections::BTreeSet;

pub use iroh_base::{EndpointId, RelayUrl, SecretKey, Signature};
use serde::{Deserialize, Serialize};

/// The name of the protocol on an iroh connection.
pub const ALPN: &[u8] = b"potluck/1";

/// Where a machine opens its WebSocket.
pub const SOCKET_PATH: &str = "/api/socket";

/// A job's number, big-endian, is the first thing on a job's stream.
pub const JOB_HEADER: usize = size_of::<JobId>();

pub type JobId = u64;

/// What a machine signs to show that a key is its own. The prefix keeps
/// the signature from meaning anything elsewhere.
pub fn challenge_text(nonce: &str) -> Vec<u8> {
    format!("potluck challenge {nonce}").into_bytes()
}

/// From a machine to the coordinator.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "kebab-case")]
pub enum ToCoordinator {
    /// The first message, and the answer to the challenge.
    Hello {
        key: EndpointId,
        signature: Signature,
        /// What people call the machine.
        name: String,
    },
    /// A question. The answer carries the same number.
    Ask { id: u64, question: Question },
    /// This machine takes builds. Sent again when the offer changes.
    Offer(Offer),
    /// The client's stream for a job has arrived.
    Started { job: JobId },
    /// The job is over and its slot is free.
    Ended { job: JobId, cpu_seconds: f64 },
}

/// From the coordinator to a machine.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "kebab-case")]
pub enum ToMachine {
    Challenge {
        nonce: String,
    },
    /// The signature was right. Without a member, the machine can only
    /// create a potluck, join one, or be linked to somebody.
    Welcome {
        member: Option<String>,
    },
    Answer {
        id: u64,
        answer: Answer,
    },
    /// To a worker: let this client's stream in.
    Expect {
        job: JobId,
        client: EndpointId,
    },
    /// To a worker: stop the job.
    Cancel {
        job: JobId,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "kebab-case")]
pub enum Question {
    /// Start a potluck. A new machine also says whose it is.
    Create {
        potluck: String,
        member: Option<String>,
    },
    /// Join a potluck with its invite.
    Join {
        invite: String,
        member: Option<String>,
    },
    /// Become one more machine of the member who made the code.
    Link { code: String },
    /// A code that links a machine, or signs a browser in, as this member.
    MakeCode,
    /// The invites of this member's potlucks.
    Invites,
    /// Who builds this?
    Place(Build),
    /// How a build ended, as the client's Nix saw it.
    Outcome { job: JobId, outcome: Outcome },
    /// The member's machines and potlucks, for `potluck status`.
    Status,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "kebab-case")]
pub enum Answer {
    Done,
    /// The member is in, under these names.
    Joined {
        potluck: String,
        member: String,
    },
    Code {
        code: String,
    },
    Invites {
        invites: Vec<Invite>,
    },
    /// Dial this worker.
    Placed(Placement),
    /// Somebody could build it, and nobody is free. Ask again.
    Busy,
    /// Nobody in any of the member's potlucks could ever build it.
    Nobody,
    Status(Status),
    Refused {
        reason: String,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Invite {
    pub potluck: String,
    pub code: String,
}

/// One build that a client's Nix wants done.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Build {
    pub derivation: String,
    /// The derivations this one needs, for the page's graph.
    #[serde(default)]
    pub inputs: Vec<String>,
    pub system: String,
    pub features: BTreeSet<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Placement {
    pub job: JobId,
    pub worker: EndpointId,
    /// The relay to meet the worker on. The worker's addresses are left
    /// out on purpose: some NATs refuse a flow for good when its first
    /// packet comes from outside, so the worker has to send first.
    pub relay: Option<RelayUrl>,
    /// The machine and its owner, for people to read.
    pub name: String,
    pub owner: String,
}

/// What a worker can do.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Offer {
    pub systems: BTreeSet<String>,
    pub features: BTreeSet<String>,
    /// How many builds at once.
    pub slots: u32,
    pub cpus: f64,
    pub memory_mib: u64,
    /// CPU-seconds of the reference machine in one of this worker's.
    pub speed: f64,
    pub relay: Option<RelayUrl>,
    pub kind: WorkerKind,
    /// Jobs under way. The coordinator may have restarted since, and
    /// learns from this which slots are taken.
    #[serde(default)]
    pub running: Vec<JobId>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum WorkerKind {
    Machine,
    Tab,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Outcome {
    Built,
    Failed,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Status {
    pub member: String,
    pub machines: Vec<MachineStatus>,
    pub potlucks: Vec<PotluckStatus>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MachineStatus {
    pub name: String,
    pub online: bool,
    /// Present while the machine takes builds.
    pub offer: Option<Offer>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PotluckStatus {
    pub name: String,
    pub slug: String,
    pub credit: f64,
}

#[cfg(test)]
mod tests {
    use super::*;

    // The tab speaks this protocol from JavaScript, so the JSON itself is
    // part of the protocol: one message of each direction, letter for
    // letter.
    #[test]
    fn the_json_is_what_the_tab_expects() {
        let ended = ToCoordinator::Ended {
            job: 7,
            cpu_seconds: 1.5,
        };
        assert_eq!(
            serde_json::to_string(&ended).unwrap(),
            r#"{"type":"ended","job":7,"cpu_seconds":1.5}"#
        );

        let challenge = ToMachine::Challenge { nonce: "n".into() };
        assert_eq!(
            serde_json::to_string(&challenge).unwrap(),
            r#"{"type":"challenge","nonce":"n"}"#
        );
    }

    // A signature over the challenge is accepted for the key that made it
    // and for the nonce it was made for, and for nothing else.
    #[test]
    fn a_challenge_is_signed_by_one_key() {
        let key = SecretKey::generate();
        let signature = key.sign(&challenge_text("one"));

        assert!(
            key.public()
                .verify(&challenge_text("one"), &signature)
                .is_ok()
        );
        assert!(
            key.public()
                .verify(&challenge_text("two"), &signature)
                .is_err()
        );
        assert!(
            SecretKey::generate()
                .public()
                .verify(&challenge_text("one"), &signature)
                .is_err()
        );
    }

    // The tab writes this message without the Rust types, so its form must
    // not change by itself: the signature is an array of 64 numbers.
    #[test]
    fn a_signature_is_an_array_of_bytes() {
        const SIGNATURE_BYTES: usize = 64;
        let key = SecretKey::from_bytes(&[7; 32]);
        let hello = ToCoordinator::Hello {
            key: key.public(),
            signature: key.sign(&challenge_text("nonce")),
            name: "tab".into(),
        };

        let json = serde_json::to_value(&hello).unwrap();
        assert_eq!(json["type"], "hello");
        assert_eq!(json["key"], key.public().to_string());
        assert_eq!(json["signature"].as_array().unwrap().len(), SIGNATURE_BYTES);
    }
}
