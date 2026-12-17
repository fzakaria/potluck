//! What has to survive a restart, in one SQLite file.

use std::path::Path;

use anyhow::{Result, bail};
use potluck_protocol::{Build, EndpointId, JobId, Listing, Outcome};
use rusqlite::{
    Connection, OptionalExtension, Row, ToSql, params,
    types::{FromSql, FromSqlError, FromSqlResult, ToSqlOutput, ValueRef},
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::credit;

pub type MemberId = i64;
pub type PotluckId = i64;

/// Seconds since 1970.
pub type Time = i64;

pub const DAY: Time = 24 * 3600;

const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS members (
    id      INTEGER PRIMARY KEY,
    name    TEXT NOT NULL,
    created INTEGER NOT NULL
);

-- A machine. The iroh key is its identity.
CREATE TABLE IF NOT EXISTS machines (
    key    TEXT PRIMARY KEY,
    member INTEGER NOT NULL REFERENCES members,
    name   TEXT NOT NULL,
    paused INTEGER NOT NULL DEFAULT 0,
    added  INTEGER NOT NULL,
    seen   INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS sessions (
    token  TEXT PRIMARY KEY,
    member INTEGER NOT NULL REFERENCES members
);

CREATE TABLE IF NOT EXISTS potlucks (
    id      INTEGER PRIMARY KEY,
    slug    TEXT NOT NULL UNIQUE,
    name    TEXT NOT NULL,
    invite  TEXT NOT NULL UNIQUE,
    created INTEGER NOT NULL,
    -- Whether strangers see its name and totals.
    listed  INTEGER NOT NULL DEFAULT 0,
    -- Who lets people in: a `Door`.
    door    TEXT NOT NULL DEFAULT 'anyone'
);

CREATE TABLE IF NOT EXISTS memberships (
    potluck   INTEGER NOT NULL REFERENCES potlucks,
    member    INTEGER NOT NULL REFERENCES members,
    admin     INTEGER NOT NULL,
    joined    INTEGER NOT NULL,
    -- The balance as it was at `credit_at`. It has faded since.
    credit    REAL NOT NULL DEFAULT 0,
    credit_at INTEGER NOT NULL,
    PRIMARY KEY (potluck, member)
);

CREATE INDEX IF NOT EXISTS memberships_by_member ON memberships (member);

-- Who opened an invite and has not been let in. They are kept apart from
-- the members, so that nothing takes them for one.
CREATE TABLE IF NOT EXISTS knocks (
    potluck INTEGER NOT NULL REFERENCES potlucks,
    member  INTEGER NOT NULL REFERENCES members,
    since   INTEGER NOT NULL,
    PRIMARY KEY (potluck, member)
);

CREATE INDEX IF NOT EXISTS knocks_by_member ON knocks (member);

-- Machines an admin sent away, though their owner is still welcome.
CREATE TABLE IF NOT EXISTS barred (
    potluck INTEGER NOT NULL REFERENCES potlucks,
    key     TEXT NOT NULL,
    PRIMARY KEY (potluck, key)
);

CREATE TABLE IF NOT EXISTS builds (
    id          INTEGER PRIMARY KEY AUTOINCREMENT,
    potluck     INTEGER NOT NULL REFERENCES potlucks,
    client      INTEGER NOT NULL REFERENCES members,
    worker      TEXT NOT NULL,
    worker_name TEXT NOT NULL,
    owner       INTEGER NOT NULL REFERENCES members,
    speed       REAL NOT NULL,
    derivation  TEXT NOT NULL,
    inputs      TEXT NOT NULL,
    system      TEXT NOT NULL,
    placed      INTEGER NOT NULL,
    started     INTEGER,
    ended       INTEGER,
    cpu_seconds REAL,
    outcome     TEXT
);
CREATE INDEX IF NOT EXISTS machines_by_member ON machines (member);
CREATE INDEX IF NOT EXISTS builds_by_derivation ON builds (derivation);
CREATE INDEX IF NOT EXISTS builds_by_potluck ON builds (potluck, id);
CREATE INDEX IF NOT EXISTS builds_by_end ON builds (ended);
CREATE INDEX IF NOT EXISTS builds_under_way ON builds (potluck) WHERE ended IS NULL;

-- What the leaderboard adds up, one row for a member's day.
CREATE TABLE IF NOT EXISTS tallies (
    potluck INTEGER NOT NULL REFERENCES potlucks,
    member  INTEGER NOT NULL REFERENCES members,
    day     INTEGER NOT NULL,
    brought REAL NOT NULL DEFAULT 0,
    eaten   REAL NOT NULL DEFAULT 0,
    standby REAL NOT NULL DEFAULT 0,
    PRIMARY KEY (potluck, member, day)
);

-- What a potluck's machines built in a day, for its chart. Adding up the
-- builds for every page would take long in a busy potluck.
CREATE TABLE IF NOT EXISTS days (
    potluck INTEGER NOT NULL REFERENCES potlucks,
    day     INTEGER NOT NULL,
    builds  INTEGER NOT NULL,
    cost    REAL NOT NULL,
    PRIMARY KEY (potluck, day)
);
";

pub struct Store {
    db: Connection,
}

#[derive(Clone, Debug)]
pub struct Potluck {
    pub id: PotluckId,
    pub slug: String,
    pub name: String,
    pub invite: String,
    pub listing: Listing,
    pub door: Door,
}

/// Who lets in somebody that opened the invite.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Door {
    /// Nobody has to. The link is enough.
    Anyone,
    #[default]
    Members,
    Admins,
}

impl ToSql for Door {
    fn to_sql(&self) -> rusqlite::Result<ToSqlOutput<'_>> {
        Ok(match self {
            Self::Anyone => "anyone",
            Self::Members => "members",
            Self::Admins => "admins",
        }
        .into())
    }
}

impl FromSql for Door {
    fn column_result(value: ValueRef<'_>) -> FromSqlResult<Self> {
        match value.as_str()? {
            "anyone" => Ok(Self::Anyone),
            "members" => Ok(Self::Members),
            "admins" => Ok(Self::Admins),
            _ => Err(FromSqlError::InvalidType),
        }
    }
}

/// Somebody who waits to be let in.
#[derive(Clone, Debug, Serialize)]
pub struct Knock {
    pub member: MemberId,
    pub name: String,
    pub since: Time,
}

#[derive(Clone, Debug)]
pub struct Membership {
    pub member: MemberId,
    pub name: String,
    pub role: Role,
    /// Faded to the moment of the question.
    pub credit: f64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Role {
    Admin,
    Member,
}

#[derive(Clone, Debug)]
pub struct Machine {
    pub key: EndpointId,
    pub member: MemberId,
    pub name: String,
    pub paused: bool,
    pub seen: Time,
}

/// A build that was handed to a worker, now or in the past.
#[derive(Clone, Debug)]
pub struct Job {
    pub id: JobId,
    pub potluck: PotluckId,
    pub client: MemberId,
    pub worker: String,
    pub worker_name: String,
    pub owner: MemberId,
    pub speed: f64,
    pub derivation: String,
    pub inputs: Vec<String>,
    pub system: String,
    pub placed: Time,
    pub started: Option<Time>,
    pub ended: Option<Time>,
    pub cpu_seconds: Option<f64>,
    pub outcome: Option<String>,
}

/// A member's last days, in CPU-seconds of the reference machine.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Tally {
    pub brought: f64,
    pub eaten: f64,
    pub standby: f64,
}

/// The builds a machine finished, and what they cost in CPU-seconds of the
/// reference machine.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize)]
pub struct Made {
    pub builds: u32,
    pub cost: f64,
}

/// The builds that ended on one day, whether they worked or not, and what
/// they cost in CPU-seconds of the reference machine.
#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
pub struct Day {
    /// Counted from 1970, in UTC.
    pub day: i64,
    pub builds: u32,
    pub cost: f64,
}

/// What one machine built on a day.
#[derive(Clone, Debug, Serialize)]
pub struct MachineDay {
    pub name: String,
    pub owner: String,
    #[serde(flatten)]
    pub made: Made,
}

/// What was built for one member on a day.
#[derive(Clone, Debug, Serialize)]
pub struct ClientDay {
    pub name: String,
    #[serde(flatten)]
    pub made: Made,
}

/// One side of a ledger entry.
#[derive(Clone, Copy, Debug)]
pub enum Entry {
    Brought(f64),
    Eaten(f64),
    Standby(f64),
}

/// How many prepared statements to keep. There are fewer.
const STATEMENTS: usize = 64;

const JOB_COLUMNS: &str = "id, potluck, client, worker, worker_name, owner, speed, derivation, \
     inputs, system, placed, started, ended, cpu_seconds, outcome";

impl Store {
    pub fn open(path: &Path) -> Result<Self> {
        Self::prepare(Connection::open(path)?)
    }

    #[cfg(test)]
    pub fn in_memory() -> Self {
        Self::prepare(Connection::open_in_memory().unwrap()).unwrap()
    }

    fn prepare(db: Connection) -> Result<Self> {
        db.pragma_update(None, "journal_mode", "wal")?;
        // A power cut may take the last moments along, but breaks nothing.
        // Waiting for the disk at every change would hold up everybody.
        db.pragma_update(None, "synchronous", "normal")?;
        db.pragma_update(None, "foreign_keys", true)?;
        db.set_prepared_statement_cache_capacity(STATEMENTS);

        // Days were not counted at first. Their builds are all there.
        let counted = db.table_exists(None, "days")?;
        let transaction = db.unchecked_transaction()?;
        transaction.execute_batch(SCHEMA)?;
        if !counted {
            transaction.execute(
                "INSERT INTO days SELECT potluck, ended / ?1, count(*), total(cpu_seconds * speed)
                 FROM builds WHERE ended IS NOT NULL AND cpu_seconds IS NOT NULL GROUP BY 1, 2",
                [DAY],
            )?;
        }
        transaction.commit()?;

        // A potluck from before the list stays off it.
        if !db.column_exists(None, "potlucks", "listed")? {
            db.execute_batch("ALTER TABLE potlucks ADD listed INTEGER NOT NULL DEFAULT 0")?;
        }
        // An invite from before the door goes on working as it did.
        if !db.column_exists(None, "potlucks", "door")? {
            db.execute_batch("ALTER TABLE potlucks ADD door TEXT NOT NULL DEFAULT 'anyone'")?;
        }
        Ok(Self { db })
    }

    fn run(&self, query: &str, values: impl rusqlite::Params) -> rusqlite::Result<usize> {
        self.db.prepare_cached(query)?.execute(values)
    }

    fn one<T>(
        &self,
        query: &str,
        values: impl rusqlite::Params,
        read: impl FnOnce(&Row) -> rusqlite::Result<T>,
    ) -> rusqlite::Result<T> {
        self.db.prepare_cached(query)?.query_row(values, read)
    }

    /// Write everything that `act` writes at once, which is far quicker
    /// than one after the other. If it fails, nothing is written.
    pub fn together(&self, act: impl FnOnce() -> Result<()>) -> Result<()> {
        let transaction = self.db.unchecked_transaction()?;
        act()?;
        Ok(transaction.commit()?)
    }

    // Members, their machines and their browsers.

    pub fn add_member(&self, name: &str, now: Time) -> Result<MemberId> {
        self.run(
            "INSERT INTO members (name, created) VALUES (?1, ?2)",
            params![name, now],
        )?;
        Ok(self.db.last_insert_rowid())
    }

    pub fn member_name(&self, member: MemberId) -> Result<String> {
        Ok(
            self.one("SELECT name FROM members WHERE id = ?1", [member], |row| {
                row.get(0)
            })?,
        )
    }

    pub fn add_machine(
        &self,
        key: EndpointId,
        member: MemberId,
        name: &str,
        now: Time,
    ) -> Result<()> {
        self.run(
            "INSERT INTO machines (key, member, name, added, seen) VALUES (?1, ?2, ?3, ?4, ?4)",
            params![key.to_string(), member, name, now],
        )?;
        Ok(())
    }

    pub fn machine(&self, key: EndpointId) -> Result<Option<Machine>> {
        Ok(self
            .one(
                "SELECT key, member, name, paused, seen FROM machines WHERE key = ?1",
                [key.to_string()],
                machine,
            )
            .optional()?)
    }

    pub fn machines(&self, member: MemberId) -> Result<Vec<Machine>> {
        let mut query = self.db.prepare_cached(
            "SELECT key, member, name, paused, seen FROM machines WHERE member = ?1 ORDER BY added",
        )?;
        let rows = query.query_map([member], machine)?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// A machine said hello, by the name it has today.
    pub fn saw_machine(&self, key: EndpointId, name: &str, now: Time) -> Result<()> {
        self.run(
            "UPDATE machines SET name = ?2, seen = ?3 WHERE key = ?1",
            params![key.to_string(), name, now],
        )?;
        Ok(())
    }

    pub fn pause_machine(&self, key: EndpointId, paused: bool) -> Result<()> {
        self.run(
            "UPDATE machines SET paused = ?2 WHERE key = ?1",
            params![key.to_string(), paused],
        )?;
        Ok(())
    }

    pub fn remove_machine(&self, key: EndpointId) -> Result<()> {
        self.db
            .execute("DELETE FROM machines WHERE key = ?1", [key.to_string()])?;
        Ok(())
    }

    /// The token is as good as a password, so the file has its hash.
    pub fn add_session(&self, token: &str, member: MemberId) -> Result<()> {
        self.run(
            "INSERT INTO sessions (token, member) VALUES (?1, ?2)",
            params![hash(token), member],
        )?;
        Ok(())
    }

    pub fn session(&self, token: &str) -> Result<Option<MemberId>> {
        Ok(self
            .one(
                "SELECT member FROM sessions WHERE token = ?1",
                [hash(token)],
                |row| row.get(0),
            )
            .optional()?)
    }

    // Potlucks and who is in them.

    pub fn add_potluck(
        &self,
        slug: &str,
        name: &str,
        invite: &str,
        listing: Listing,
        now: Time,
    ) -> Result<PotluckId> {
        self.run(
            "INSERT INTO potlucks (slug, name, invite, created, listed, door)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![
                slug,
                name,
                invite,
                now,
                listing == Listing::Listed,
                Door::default()
            ],
        )?;
        Ok(self.db.last_insert_rowid())
    }

    pub fn potluck_by_slug(&self, slug: &str) -> Result<Option<Potluck>> {
        self.one_potluck("slug = ?1", slug)
    }

    pub fn potluck_by_invite(&self, invite: &str) -> Result<Option<Potluck>> {
        self.one_potluck("invite = ?1", invite)
    }

    fn one_potluck(&self, condition: &str, value: &str) -> Result<Option<Potluck>> {
        let query =
            format!("SELECT id, slug, name, invite, listed, door FROM potlucks WHERE {condition}");
        Ok(self.one(&query, [value], potluck).optional()?)
    }

    /// The member's potlucks, in the order they were joined.
    pub fn potlucks(&self, member: MemberId) -> Result<Vec<Potluck>> {
        let mut query = self.db.prepare_cached(
            "SELECT id, slug, name, invite, listed, door FROM potlucks
             JOIN memberships ON potluck = id WHERE member = ?1 ORDER BY joined, id",
        )?;
        let rows = query.query_map([member], potluck)?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    pub fn listed_potlucks(&self) -> Result<Vec<Potluck>> {
        let mut query = self.db.prepare_cached(
            "SELECT id, slug, name, invite, listed, door FROM potlucks WHERE listed",
        )?;
        let rows = query.query_map([], potluck)?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    pub fn count_potlucks(&self) -> Result<u32> {
        Ok(self.one("SELECT count(*) FROM potlucks", [], |row| row.get(0))?)
    }

    /// The potlucks with a build that ended after a moment.
    pub fn count_active(&self, since: Time) -> Result<u32> {
        Ok(self.one(
            "SELECT count(DISTINCT potluck) FROM builds
             WHERE ended > ?1 AND cpu_seconds IS NOT NULL",
            [since],
            |row| row.get(0),
        )?)
    }

    pub fn set_listing(&self, potluck: PotluckId, listing: Listing) -> Result<()> {
        self.run(
            "UPDATE potlucks SET listed = ?2 WHERE id = ?1",
            params![potluck, listing == Listing::Listed],
        )?;
        Ok(())
    }

    pub fn set_invite(&self, potluck: PotluckId, invite: &str) -> Result<()> {
        self.run(
            "UPDATE potlucks SET invite = ?2 WHERE id = ?1",
            params![potluck, invite],
        )?;
        Ok(())
    }

    pub fn set_door(&self, potluck: PotluckId, door: Door) -> Result<()> {
        self.run(
            "UPDATE potlucks SET door = ?2 WHERE id = ?1",
            params![potluck, door],
        )?;
        Ok(())
    }

    /// Knocking twice changes nothing.
    pub fn add_knock(&self, potluck: PotluckId, member: MemberId, now: Time) -> Result<()> {
        self.run(
            "INSERT OR IGNORE INTO knocks (potluck, member, since) VALUES (?1, ?2, ?3)",
            params![potluck, member, now],
        )?;
        Ok(())
    }

    /// True if the member was waiting.
    pub fn remove_knock(&self, potluck: PotluckId, member: MemberId) -> Result<bool> {
        let removed = self.run(
            "DELETE FROM knocks WHERE potluck = ?1 AND member = ?2",
            params![potluck, member],
        )?;
        Ok(removed == 1)
    }

    /// Who waits to be let in, the first one first.
    pub fn knocks(&self, potluck: PotluckId) -> Result<Vec<Knock>> {
        let mut query = self.db.prepare_cached(
            "SELECT member, name, since FROM knocks
             JOIN members ON id = member WHERE potluck = ?1 ORDER BY since, member",
        )?;
        let rows = query.query_map([potluck], |row| {
            Ok(Knock {
                member: row.get(0)?,
                name: row.get(1)?,
                since: row.get(2)?,
            })
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// The potlucks that a member waits for.
    pub fn knocked_at(&self, member: MemberId) -> Result<Vec<Potluck>> {
        let mut query = self.db.prepare_cached(
            "SELECT id, slug, name, invite, listed, door FROM potlucks
             JOIN knocks ON potluck = id WHERE member = ?1 ORDER BY since, id",
        )?;
        let rows = query.query_map([member], potluck)?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// Joining twice changes nothing.
    pub fn add_membership(
        &self,
        potluck: PotluckId,
        member: MemberId,
        role: Role,
        now: Time,
    ) -> Result<()> {
        self.run(
            "INSERT OR IGNORE INTO memberships (potluck, member, admin, joined, credit_at)
             VALUES (?1, ?2, ?3, ?4, ?4)",
            params![potluck, member, role == Role::Admin, now],
        )?;
        Ok(())
    }

    pub fn set_role(&self, potluck: PotluckId, member: MemberId, role: Role) -> Result<()> {
        self.run(
            "UPDATE memberships SET admin = ?3 WHERE potluck = ?1 AND member = ?2",
            params![potluck, member, role == Role::Admin],
        )?;
        Ok(())
    }

    pub fn remove_membership(&self, potluck: PotluckId, member: MemberId) -> Result<()> {
        self.run(
            "DELETE FROM memberships WHERE potluck = ?1 AND member = ?2",
            params![potluck, member],
        )?;
        Ok(())
    }

    pub fn memberships(&self, potluck: PotluckId, now: Time) -> Result<Vec<Membership>> {
        let mut query = self.db.prepare_cached(
            "SELECT member, name, admin, credit, credit_at FROM memberships
             JOIN members ON id = member WHERE potluck = ?1 ORDER BY joined, member",
        )?;
        let rows = query.query_map([potluck], |row| {
            let admin: bool = row.get(2)?;
            Ok(Membership {
                member: row.get(0)?,
                name: row.get(1)?,
                role: if admin { Role::Admin } else { Role::Member },
                credit: credit::fade(row.get(3)?, now - row.get::<_, Time>(4)?),
            })
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    pub fn membership(
        &self,
        potluck: PotluckId,
        member: MemberId,
        now: Time,
    ) -> Result<Option<Membership>> {
        let all = self.memberships(potluck, now)?;
        Ok(all.into_iter().find(|one| one.member == member))
    }

    /// Everybody whose builds and machines can matter to a member's: the
    /// people of the member's potlucks, of those people's other potlucks,
    /// and so on.
    pub fn neighbours(&self, member: MemberId) -> Result<Vec<MemberId>> {
        let mut query = self.db.prepare_cached(
            "WITH RECURSIVE near (member) AS (
                 VALUES (?1)
                 UNION
                 SELECT theirs.member FROM near
                 JOIN memberships AS ours ON ours.member = near.member
                 JOIN memberships AS theirs ON theirs.potluck = ours.potluck
             )
             SELECT member FROM near ORDER BY member",
        )?;
        let rows = query.query_map([member], |row| row.get(0))?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    pub fn bar_machine(&self, potluck: PotluckId, key: EndpointId) -> Result<()> {
        self.run(
            "INSERT OR IGNORE INTO barred (potluck, key) VALUES (?1, ?2)",
            params![potluck, key.to_string()],
        )?;
        Ok(())
    }

    /// The potlucks a machine works for: its owner's, less the ones that
    /// sent the machine away.
    pub fn potlucks_of_machine(&self, machine: &Machine) -> Result<Vec<PotluckId>> {
        let mut query = self.db.prepare_cached(
            "SELECT potluck FROM memberships AS m WHERE member = ?1 AND NOT EXISTS
             (SELECT 1 FROM barred AS b WHERE b.potluck = m.potluck AND key = ?2)
             ORDER BY joined, potluck",
        )?;
        let rows = query.query_map(params![machine.member, machine.key.to_string()], |row| {
            row.get(0)
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    // Builds.

    #[allow(clippy::too_many_arguments)]
    pub fn add_job(
        &self,
        potluck: PotluckId,
        client: MemberId,
        worker: &Machine,
        speed: f64,
        build: &Build,
        now: Time,
    ) -> Result<JobId> {
        self.run(
            "INSERT INTO builds (potluck, client, worker, worker_name, owner, speed, derivation,
                                 inputs, system, placed)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
            params![
                potluck,
                client,
                worker.key.to_string(),
                worker.name,
                worker.member,
                speed,
                build.derivation,
                serde_json::to_string(&build.inputs)?,
                build.system,
                now
            ],
        )?;
        Ok(self.db.last_insert_rowid() as JobId)
    }

    pub fn job(&self, id: JobId) -> Result<Option<Job>> {
        let query = format!("SELECT {JOB_COLUMNS} FROM builds WHERE id = ?1");
        Ok(self.one(&query, [id as i64], job).optional()?)
    }

    pub fn start_job(&self, id: JobId, now: Time) -> Result<()> {
        self.run(
            "UPDATE builds SET started = ?2 WHERE id = ?1 AND started IS NULL",
            params![id as i64, now],
        )?;
        Ok(())
    }

    /// Jobs that were under way when the coordinator stopped.
    pub fn unfinished_jobs(&self) -> Result<Vec<Job>> {
        let query = format!("SELECT {JOB_COLUMNS} FROM builds WHERE ended IS NULL");
        let mut query = self.db.prepare_cached(&query)?;
        let rows = query.query_map([], job)?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// True if this was the end of the job, and not a second report.
    pub fn end_job(&self, id: JobId, cpu_seconds: Option<f64>, now: Time) -> Result<bool> {
        let changed = self.run(
            "UPDATE builds SET ended = ?2, cpu_seconds = ?3 WHERE id = ?1 AND ended IS NULL",
            params![id as i64, now, cpu_seconds],
        )?;
        Ok(changed == 1)
    }

    pub fn set_outcome(&self, id: JobId, client: MemberId, outcome: Outcome) -> Result<()> {
        let outcome = match outcome {
            Outcome::Built => "built",
            Outcome::Failed => "failed",
        };
        self.run(
            "UPDATE builds SET outcome = ?3 WHERE id = ?1 AND client = ?2",
            params![id as i64, client, outcome],
        )?;
        Ok(())
    }

    /// The last builds, and whatever is still under way, the newest first.
    pub fn recent_jobs(&self, potluck: PotluckId, limit: u32) -> Result<Vec<Job>> {
        let query = format!(
            "SELECT {JOB_COLUMNS} FROM builds WHERE potluck = ?1 AND (ended IS NULL OR id IN
             (SELECT id FROM builds WHERE potluck = ?1 ORDER BY id DESC LIMIT ?2))
             ORDER BY id DESC"
        );
        let mut query = self.db.prepare_cached(&query)?;
        let rows = query.query_map(params![potluck, limit], job)?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// What a machine has built for a potluck since it joined.
    pub fn made(&self, worker: EndpointId, potluck: PotluckId) -> Result<Made> {
        Ok(self.one(
            "SELECT count(*), total(cpu_seconds * speed) FROM builds
             WHERE potluck = ?1 AND worker = ?2 AND outcome = 'built'",
            params![potluck, worker.to_string()],
            made,
        )?)
    }

    /// What a potluck's machines have built since a moment.
    pub fn made_since(&self, potluck: PotluckId, since: Time) -> Result<Made> {
        Ok(self.one(
            "SELECT count(*), total(cpu_seconds * speed) FROM builds
             WHERE potluck = ?1 AND ended > ?2 AND outcome = 'built'",
            params![potluck, since],
            made,
        )?)
    }

    /// Add a build that has just ended to its day.
    pub fn count_build(&self, potluck: PotluckId, cost: f64, now: Time) -> Result<()> {
        self.run(
            "INSERT INTO days (potluck, day, builds, cost) VALUES (?1, ?2, 1, ?3)
             ON CONFLICT DO UPDATE SET builds = builds + 1, cost = cost + excluded.cost",
            params![potluck, now / DAY, cost],
        )?;
        Ok(())
    }

    /// The last days, today included, without those that had no builds.
    pub fn days(&self, potluck: PotluckId, days: i64, now: Time) -> Result<Vec<Day>> {
        let mut query = self.db.prepare_cached(
            "SELECT day, builds, cost FROM days WHERE potluck = ?1 AND day > ?2 ORDER BY day",
        )?;
        let rows = query.query_map(params![potluck, now / DAY - days], |row| {
            Ok(Day {
                day: row.get(0)?,
                builds: row.get(1)?,
                cost: row.get(2)?,
            })
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// A day's builds by the machine that did them, the most work first.
    pub fn day_by_machine(&self, potluck: PotluckId, day: i64) -> Result<Vec<MachineDay>> {
        // A machine can be renamed within a day, and is still one.
        let mut query = self.db.prepare_cached(
            "SELECT count(*), total(cpu_seconds * speed) AS cost, max(worker_name), name
             FROM builds JOIN members ON members.id = owner
             WHERE potluck = ?1 AND ended >= ?2 AND ended < ?3 AND cpu_seconds IS NOT NULL
             GROUP BY worker, owner ORDER BY cost DESC, worker",
        )?;
        let rows = query.query_map(params![potluck, day * DAY, (day + 1) * DAY], |row| {
            Ok(MachineDay {
                made: made(row)?,
                name: row.get(2)?,
                owner: row.get(3)?,
            })
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// A day's builds by the member who asked for them, the most first.
    pub fn day_by_client(&self, potluck: PotluckId, day: i64) -> Result<Vec<ClientDay>> {
        let mut query = self.db.prepare_cached(
            "SELECT count(*) AS builds, total(cpu_seconds * speed), name
             FROM builds JOIN members ON members.id = client
             WHERE potluck = ?1 AND ended >= ?2 AND ended < ?3 AND cpu_seconds IS NOT NULL
             GROUP BY client ORDER BY builds DESC, client",
        )?;
        let rows = query.query_map(params![potluck, day * DAY, (day + 1) * DAY], |row| {
            Ok(ClientDay {
                made: made(row)?,
                name: row.get(2)?,
            })
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// The machines that have built a derivation.
    pub fn built_by(&self, derivation: &str) -> Result<Vec<EndpointId>> {
        let mut query = self.db.prepare_cached(
            "SELECT DISTINCT worker FROM builds WHERE derivation = ?1 AND outcome = 'built'",
        )?;
        let rows = query.query_map([derivation], |row| row.get::<_, String>(0))?;
        let mut keys = Vec::new();
        for key in rows {
            keys.extend(key?.parse::<EndpointId>().ok());
        }
        Ok(keys)
    }

    // The ledger.

    pub fn enter(
        &self,
        potluck: PotluckId,
        member: MemberId,
        entry: Entry,
        now: Time,
    ) -> Result<()> {
        // Somebody who was removed while their build ran has no balance.
        let Some(membership) = self.membership(potluck, member, now)? else {
            return Ok(());
        };

        let (change, tally) = match entry {
            Entry::Brought(worth) => (
                worth,
                Tally {
                    brought: worth,
                    ..Tally::default()
                },
            ),
            Entry::Eaten(worth) => (
                -worth,
                Tally {
                    eaten: worth,
                    ..Tally::default()
                },
            ),
            Entry::Standby(worth) => (
                worth,
                Tally {
                    standby: worth,
                    ..Tally::default()
                },
            ),
        };

        self.run(
            "UPDATE memberships SET credit = ?3, credit_at = ?4
             WHERE potluck = ?1 AND member = ?2",
            params![potluck, member, membership.credit + change, now],
        )?;
        self.run(
            "INSERT INTO tallies (potluck, member, day, brought, eaten, standby)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)
             ON CONFLICT DO UPDATE SET brought = brought + excluded.brought,
                                       eaten = eaten + excluded.eaten,
                                       standby = standby + excluded.standby",
            params![
                potluck,
                member,
                now / DAY,
                tally.brought,
                tally.eaten,
                tally.standby
            ],
        )?;
        Ok(())
    }

    /// What a member brought and ate in the last days.
    pub fn tally(
        &self,
        potluck: PotluckId,
        member: MemberId,
        days: i64,
        now: Time,
    ) -> Result<Tally> {
        Ok(self.one(
            "SELECT total(brought), total(eaten), total(standby) FROM tallies
             WHERE potluck = ?1 AND member = ?2 AND day > ?3",
            params![potluck, member, now / DAY - days],
            |row| {
                Ok(Tally {
                    brought: row.get(0)?,
                    eaten: row.get(1)?,
                    standby: row.get(2)?,
                })
            },
        )?)
    }
}

/// A name as it goes into a link.
pub fn slug(name: &str) -> Result<String> {
    let words: Vec<String> = name
        .split(|letter: char| !letter.is_ascii_alphanumeric())
        .filter(|word| !word.is_empty())
        .map(str::to_ascii_lowercase)
        .collect();
    if words.is_empty() {
        bail!("a potluck's name needs a letter or a digit");
    }

    Ok(words.join("-"))
}

fn hash(token: &str) -> String {
    Sha256::digest(token.as_bytes())
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

fn made(row: &Row) -> rusqlite::Result<Made> {
    Ok(Made {
        builds: row.get(0)?,
        cost: row.get(1)?,
    })
}

fn potluck(row: &Row) -> rusqlite::Result<Potluck> {
    Ok(Potluck {
        id: row.get(0)?,
        slug: row.get(1)?,
        name: row.get(2)?,
        invite: row.get(3)?,
        listing: if row.get(4)? {
            Listing::Listed
        } else {
            Listing::Hidden
        },
        door: row.get(5)?,
    })
}

fn machine(row: &Row) -> rusqlite::Result<Machine> {
    let key: String = row.get(0)?;
    let key = key.parse().map_err(|error| {
        rusqlite::Error::FromSqlConversionFailure(0, rusqlite::types::Type::Text, Box::new(error))
    })?;

    Ok(Machine {
        key,
        member: row.get(1)?,
        name: row.get(2)?,
        paused: row.get(3)?,
        seen: row.get(4)?,
    })
}

fn job(row: &Row) -> rusqlite::Result<Job> {
    let inputs: String = row.get(8)?;

    Ok(Job {
        id: row.get::<_, i64>(0)? as JobId,
        potluck: row.get(1)?,
        client: row.get(2)?,
        worker: row.get(3)?,
        worker_name: row.get(4)?,
        owner: row.get(5)?,
        speed: row.get(6)?,
        derivation: row.get(7)?,
        inputs: serde_json::from_str(&inputs).unwrap_or_default(),
        system: row.get(9)?,
        placed: row.get(10)?,
        started: row.get(11)?,
        ended: row.get(12)?,
        cpu_seconds: row.get(13)?,
        outcome: row.get(14)?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const WEEK: Time = 7 * DAY;

    /// A potluck with one member, at time zero.
    fn club() -> (Store, PotluckId, MemberId) {
        let store = Store::in_memory();
        let member = store.add_member("ada", 0).unwrap();
        let potluck = store
            .add_potluck("club", "Club", "club-1", Listing::Hidden, 0)
            .unwrap();
        store
            .add_membership(potluck, member, Role::Admin, 0)
            .unwrap();
        (store, potluck, member)
    }

    // An entry lands on the balance as it has faded by then, so entries
    // a week apart do not simply add up.
    #[test]
    fn entries_fade_in_order() {
        let (store, potluck, member) = club();
        store
            .enter(potluck, member, Entry::Brought(100.0), 0)
            .unwrap();
        store
            .enter(potluck, member, Entry::Eaten(20.0), WEEK)
            .unwrap();

        let credit = |now| {
            store
                .membership(potluck, member, now)
                .unwrap()
                .unwrap()
                .credit
        };
        assert!((credit(WEEK) - 30.0).abs() < 1e-9);
        assert!((credit(2 * WEEK) - 15.0).abs() < 1e-9);
    }

    // The leaderboard counts a day for as many days as were asked for,
    // and does not fade.
    #[test]
    fn a_tally_is_for_the_last_days() {
        let (store, potluck, member) = club();
        store
            .enter(potluck, member, Entry::Brought(5.0), 0)
            .unwrap();
        store
            .enter(potluck, member, Entry::Standby(1.0), 6 * DAY)
            .unwrap();

        let tally = |now| store.tally(potluck, member, 7, now).unwrap();
        assert_eq!(tally(6 * DAY).brought, 5.0);
        assert_eq!(tally(7 * DAY).brought, 0.0);
        assert_eq!(tally(7 * DAY).standby, 1.0);
    }

    // A machine barred from one potluck still works for its owner's
    // other one.
    #[test]
    fn a_barred_machine_keeps_its_other_potlucks() {
        let (store, first, member) = club();
        let second = store
            .add_potluck("two", "Two", "two-1", Listing::Hidden, 0)
            .unwrap();
        store
            .add_membership(second, member, Role::Member, 1)
            .unwrap();

        let key = potluck_protocol::SecretKey::from_bytes(&[1; 32]).public();
        store.add_machine(key, member, "laptop", 0).unwrap();
        let machine = store.machine(key).unwrap().unwrap();
        assert_eq!(
            store.potlucks_of_machine(&machine).unwrap(),
            [first, second]
        );

        store.bar_machine(first, key).unwrap();
        assert_eq!(store.potlucks_of_machine(&machine).unwrap(), [second]);
    }

    // Names become links, and a name with nothing to link is refused.
    #[test]
    fn names_become_slugs() {
        assert_eq!(slug("Sunday Builders!").unwrap(), "sunday-builders");
        assert!(slug("!!!").is_err());
    }

    // A database from before the public list opens, and what is in it
    // stays hidden.
    #[test]
    fn an_old_potluck_stays_hidden() {
        let db = Connection::open_in_memory().unwrap();
        db.execute_batch(
            "CREATE TABLE potlucks (id INTEGER PRIMARY KEY, slug TEXT NOT NULL UNIQUE,
             name TEXT NOT NULL, invite TEXT NOT NULL UNIQUE, created INTEGER NOT NULL);
             INSERT INTO potlucks VALUES (1, 'old', 'Old', 'old-code', 0);",
        )
        .unwrap();

        let store = Store::prepare(db).unwrap();
        let old = store.potluck_by_slug("old").unwrap().unwrap();
        assert_eq!(old.listing, Listing::Hidden);
        assert_eq!(old.door, Door::Anyone, "its invite works as it did");
    }

    // Builds add up by the day they ended on, for one potluck and back to
    // the day that was asked for.
    #[test]
    fn a_day_adds_up_its_builds() {
        let (store, potluck, _) = club();
        let other = store
            .add_potluck("other", "Other", "other-1", Listing::Hidden, 0)
            .unwrap();
        store.count_build(potluck, 5.0, DAY - 1).unwrap();
        store.count_build(potluck, 1.0, DAY).unwrap();
        store.count_build(potluck, 2.0, 2 * DAY - 1).unwrap();
        store.count_build(other, 9.0, DAY).unwrap();

        let second = Day {
            day: 1,
            builds: 2,
            cost: 3.0,
        };
        assert_eq!(store.days(potluck, 1, DAY).unwrap(), [second]);
        assert_eq!(store.days(potluck, 2, DAY).unwrap().len(), 2);
    }

    // A database from before the days were counted has them counted once,
    // from its builds. Opening it again adds nothing.
    #[test]
    fn older_builds_are_counted_once() {
        let (store, potluck, member) = club();
        store
            .db
            .execute(
                "INSERT INTO builds (potluck, client, worker, worker_name, owner, speed,
                     derivation, inputs, system, placed, ended, cpu_seconds)
                 VALUES (?1, ?2, '', '', ?2, 0.5, '', '[]', '', 0, 7, 10.0)",
                params![potluck, member],
            )
            .unwrap();
        store.db.execute_batch("DROP TABLE days").unwrap();

        let store = Store::prepare(store.db).unwrap();
        let store = Store::prepare(store.db).unwrap();
        let first = Day {
            day: 0,
            builds: 1,
            cost: 5.0,
        };
        assert_eq!(store.days(potluck, 1, 8).unwrap(), [first]);
    }

    // A day can be opened to see which machines built, the busiest first,
    // and whom for. Other days and jobs that were lost are not in it.
    #[test]
    fn a_day_tells_who_built_for_whom() {
        let (store, potluck, ada) = club();
        let ben = store.add_member("ben", 0).unwrap();
        let built = |worker: &str, client, ended, cpu_seconds: Option<f64>| {
            store
                .db
                .execute(
                    "INSERT INTO builds (potluck, client, worker, worker_name, owner, speed,
                         derivation, inputs, system, placed, ended, cpu_seconds)
                     VALUES (?1, ?2, ?3, ?3, ?4, 0.5, '', '[]', '', 0, ?5, ?6)",
                    params![potluck, client, worker, ada, ended, cpu_seconds],
                )
                .unwrap();
        };
        built("small", ben, DAY, Some(2.0));
        built("big", ben, DAY + 1, Some(10.0));
        built("big", ada, 2 * DAY - 1, Some(10.0));
        built("big", ada, 2 * DAY, Some(99.0));
        built("big", ada, DAY, None);

        let machines = store.day_by_machine(potluck, 1).unwrap();
        let found: Vec<_> = machines
            .iter()
            .map(|one| (one.name.as_str(), one.owner.as_str(), one.made.builds))
            .collect();
        assert_eq!(found, [("big", "ada", 2), ("small", "ada", 1)]);
        assert_eq!(machines[0].made.cost, 10.0);

        let clients = store.day_by_client(potluck, 1).unwrap();
        let found: Vec<_> = clients
            .iter()
            .map(|one| (one.name.as_str(), one.made.builds))
            .collect();
        assert_eq!(found, [("ben", 2), ("ada", 1)]);
    }
}
