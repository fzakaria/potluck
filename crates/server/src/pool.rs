//! The pool as it is now: who is connected, what is being built, who is
//! waiting. Everything that happens goes through here, whether a machine
//! or a page asked for it.

use std::collections::{BTreeSet, HashMap};

use anyhow::{Context, Result, bail, ensure};
use potluck_protocol::{
    Answer, Build, EndpointId, Invite, JobId, Listing, MachineStatus, Offer, Placement,
    PotluckStatus, Question, Standing, Status, ToMachine, Visit,
};
use rand::Rng;
use serde::Serialize;
use tokio::sync::{broadcast, mpsc::UnboundedSender};

use crate::{
    credit,
    schedule::{self, Verdict, Want, Worker},
    store::{self, Door, Entry, Job, MemberId, Potluck, PotluckId, Role, Store, Time},
};

/// nix-daemon asks about a waiting build every five seconds. Whoever has
/// not asked for three times that long does not want the build any more.
const WANT_LASTS: Time = 15;

/// How long a client has to open its stream once it has a worker.
const START_TIMEOUT: Time = 60;

/// How long a worker may be away before its jobs count as lost.
const LOST_AFTER: Time = 120;

/// How long a code for a machine or a browser is good for.
const CODE_LASTS: Time = 600;

/// Letters and digits that are not mistaken for each other.
const CODE_LETTERS: &[u8] = b"abcdefghjkmnpqrstuvwxyz23456789";
const INVITE_LENGTH: usize = 12;
const CODE_LENGTH: usize = 16;
const SESSION_LENGTH: usize = 40;

/// More CPUs than any machine has. The public list is sorted by what
/// machines say of themselves.
const CPUS_LIMIT: f64 = 4096.0;

/// The longest name of a person, a machine or a potluck, in letters.
const NAME_LIMIT: usize = 40;

pub struct Pool {
    pub store: Store,
    pub online: HashMap<EndpointId, Online>,
    pub running: HashMap<JobId, Running>,
    wants: HashMap<(EndpointId, String), Asked>,
    codes: HashMap<String, Code>,
    connections: u64,
    turns: u64,
    changes: broadcast::Sender<Change>,
}

/// Something happened that pages show. It says whose pages, and the pages
/// ask for the rest.
#[derive(Clone, Debug, PartialEq)]
pub struct Change {
    /// Whoever's own page it is on.
    pub member: Option<MemberId>,
    pub potlucks: Vec<PotluckId>,
}

/// How many changes a slow page may be behind. After more it reloads.
const CHANGES_KEPT: usize = 1024;

/// A machine with an open socket.
pub struct Online {
    connection: u64,
    sender: UnboundedSender<ToMachine>,
    /// Since when, and when the machine last said anything. It answers a
    /// ping every twenty seconds.
    pub since: Time,
    pub heard: Time,
    /// Present while the machine takes builds.
    pub offer: Option<Offer>,
}

/// All that a stranger gets to know about a potluck. Whatever is added
/// here is public, and the pages have to say so.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Listed {
    pub name: String,
    pub members: usize,
    /// The cores of each machine online, the largest first.
    pub machines: Vec<f64>,
    pub systems: BTreeSet<String>,
    /// The builds of the last seven days, those between one member's own
    /// machines included.
    pub week: store::Made,
}

/// How many potlucks there are. These are counts and nothing else: a sum
/// of cores would tell the size of one that is not on the list.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct Totals {
    pub potlucks: u32,
    /// Those that built something in the last seven days.
    pub active: u32,
}

/// How far back `Listed::week` goes.
const LISTED_DAYS: i64 = 7;

/// A job that is not over, as far as the worker has said.
pub struct Running {
    pub worker: EndpointId,
    placed: Time,
    started: bool,
    /// Since when the worker has been away.
    missing: Option<Time>,
    /// The client has its result, and the worker is only cleaning up.
    delivered: bool,
}

/// A build that somebody's Nix keeps asking for.
pub struct Asked {
    pub member: MemberId,
    pub build: Build,
    pub first: Time,
    last: Time,
    turn: u64,
}

struct Code {
    member: MemberId,
    until: Time,
}

/// Who wants to create or join a potluck.
pub enum Joiner<'a> {
    Known(MemberId),
    /// Somebody new, by the name they gave.
    New(&'a str),
}

impl Pool {
    pub fn new(store: Store, now: Time) -> Result<Self> {
        // Workers that are still building say so when they reconnect.
        let mut running = HashMap::new();
        for job in store.unfinished_jobs()? {
            running.insert(
                job.id,
                Running {
                    worker: job.worker.parse()?,
                    placed: job.placed,
                    started: job.started.is_some(),
                    missing: Some(now),
                    delivered: false,
                },
            );
        }

        Ok(Self {
            store,
            online: HashMap::new(),
            running,
            wants: HashMap::new(),
            codes: HashMap::new(),
            connections: 0,
            turns: 0,
            changes: broadcast::Sender::new(CHANGES_KEPT),
        })
    }

    pub fn changes(&self) -> broadcast::Receiver<Change> {
        self.changes.subscribe()
    }

    /// Something about a potluck as a whole.
    fn change_in(&self, potluck: PotluckId) {
        // Nobody may be looking, which is no failure.
        let _ = self.changes.send(Change {
            member: None,
            potlucks: vec![potluck],
        });
    }

    /// Something about a member, whom all of the member's potlucks show.
    fn change_for(&self, member: MemberId) -> Result<()> {
        if self.changes.receiver_count() == 0 {
            return Ok(());
        }
        let potlucks = self.store.potlucks(member)?;
        let _ = self.changes.send(Change {
            member: Some(member),
            potlucks: potlucks.iter().map(|potluck| potluck.id).collect(),
        });
        Ok(())
    }

    /// Something about a machine, if it is anybody's.
    fn change_at(&self, key: EndpointId) -> Result<()> {
        match self.store.machine(key)? {
            Some(machine) => self.change_for(machine.member),
            None => Ok(()),
        }
    }

    // Machines come and go.

    /// A machine proved its key. Gives the number of this connection if the
    /// machine stays, and the member's name if the machine is somebody's.
    pub fn connect(
        &mut self,
        key: EndpointId,
        name: &str,
        visit: Visit,
        sender: UnboundedSender<ToMachine>,
        now: Time,
    ) -> Result<(Option<u64>, Option<String>)> {
        self.store.saw_machine(key, &tidy(name)?, now)?;
        let member = match self.store.machine(key)? {
            Some(machine) => Some(self.store.member_name(machine.member)?),
            None => None,
        };

        if visit == Visit::Ask {
            return Ok((None, member));
        }

        self.connections += 1;
        self.online.insert(
            key,
            Online {
                connection: self.connections,
                sender,
                since: now,
                heard: now,
                offer: None,
            },
        );
        self.change_at(key)?;
        Ok((Some(self.connections), member))
    }

    /// Anything from a machine is a sign of life. Pages are not told, as
    /// this happens all the time and changes nothing else.
    pub fn heard(&mut self, key: EndpointId, connection: u64, now: Time) {
        if let Some(online) = self.online.get_mut(&key)
            && online.connection == connection
        {
            online.heard = now;
        }
    }

    /// The same machine may have connected again before its old socket
    /// was found dead. The number tells the two apart.
    pub fn disconnect(&mut self, key: EndpointId, connection: u64, now: Time) -> Result<()> {
        if self
            .online
            .get(&key)
            .is_none_or(|online| online.connection != connection)
        {
            return Ok(());
        }

        self.online.remove(&key);
        for running in self.running.values_mut() {
            if running.worker == key {
                running.missing = Some(now);
            }
        }
        if let Some(machine) = self.store.machine(key)? {
            self.store.saw_machine(key, &machine.name, now)?;
            self.change_for(machine.member)?;
        }
        Ok(())
    }

    fn send(&self, key: EndpointId, message: ToMachine) {
        if let Some(online) = self.online.get(&key) {
            // A closed channel is a machine that is being disconnected.
            let _ = online.sender.send(message);
        }
    }

    pub fn offer(&mut self, key: EndpointId, offer: Offer, now: Time) -> Result<()> {
        ensure!(
            offer.speed.is_finite() && offer.speed > 0.0,
            "a speed is a number above zero"
        );
        ensure!(
            offer.cpus > 0.0 && offer.cpus <= CPUS_LIMIT,
            "a machine has between 0 and {CPUS_LIMIT} CPUs"
        );

        // The worker knows best what it is doing.
        let mut lost = Vec::new();
        for (id, running) in &mut self.running {
            if running.worker != key {
                continue;
            }
            if offer.running.contains(id) {
                running.missing = None;
            } else if running.started {
                lost.push(*id);
            }
        }
        for id in lost {
            self.end(id, None, now)?;
        }

        if let Some(online) = self.online.get_mut(&key) {
            online.offer = Some(offer);
        }
        self.change_at(key)
    }

    pub fn started(&mut self, key: EndpointId, id: JobId, now: Time) -> Result<()> {
        let Some(running) = self.running.get_mut(&id) else {
            return Ok(());
        };
        if running.worker != key {
            return Ok(());
        }

        running.started = true;
        self.store.start_job(id, now)?;
        self.change_at(key)
    }

    pub fn ended(&mut self, key: EndpointId, id: JobId, cpu_seconds: f64, now: Time) -> Result<()> {
        let job = self.store.job(id)?.context("no such job")?;
        ensure!(job.worker == key.to_string(), "that is another's job");
        self.end(id, Some(cpu_seconds), now)
    }

    /// A job is over. With no CPU time, nobody knows what became of it,
    /// and nobody pays.
    fn end(&mut self, id: JobId, cpu_seconds: Option<f64>, now: Time) -> Result<()> {
        self.running.remove(&id);
        let job = self.store.job(id)?.context("no such job")?;
        if !self.store.end_job(id, cpu_seconds, now)? {
            return Ok(());
        }

        if let Some(cpu_seconds) = cpu_seconds {
            let worth = credit::build(cpu_seconds, job.speed);
            self.store.count_build(job.potluck, worth, now)?;

            // Building on your own machine is nobody's favour.
            if job.owner != job.client {
                self.store
                    .enter(job.potluck, job.owner, Entry::Brought(worth), now)?;
                self.store
                    .enter(job.potluck, job.client, Entry::Eaten(worth), now)?;
            }
        }

        self.change_for(job.owner)?;
        if job.client != job.owner {
            self.change_for(job.client)?;
        }
        Ok(())
    }

    /// What time alone does: pay the machines that are ready, and give up
    /// on what has not been heard of. Pages are not told of the pay, which
    /// changes a little all the time, and look for themselves now and then.
    pub fn tick(&mut self, now: Time, elapsed: f64) -> Result<()> {
        self.store.together(|| self.pay_the_ready(now, elapsed))?;

        let given_up: Vec<JobId> = self
            .running
            .iter()
            .filter(|(_, running)| {
                let never_started = !running.started && now - running.placed > START_TIMEOUT;
                let lost = running
                    .missing
                    .is_some_and(|since| now - since > LOST_AFTER);
                never_started || lost
            })
            .map(|(id, _)| *id)
            .collect();
        for id in given_up {
            self.cancel(id, now)?;
        }

        // Whoever stopped asking leaves the line.
        let mut gone = BTreeSet::new();
        self.wants.retain(|_, asked| {
            let waits = now - asked.last <= WANT_LASTS;
            if !waits {
                gone.insert(asked.member);
            }
            waits
        });
        for member in gone {
            self.change_for(member)?;
        }

        self.codes.retain(|_, code| code.until > now);
        Ok(())
    }

    fn pay_the_ready(&self, now: Time, elapsed: f64) -> Result<()> {
        let taken = self.taken_slots();
        for (key, online) in &self.online {
            let Some(offer) = &online.offer else {
                continue;
            };
            let Some(machine) = self.store.machine(*key)? else {
                continue;
            };
            if machine.paused {
                continue;
            }

            // A machine in two potlucks is one machine, not two.
            let potlucks = self.store.potlucks_of_machine(&machine)?;
            let earned = credit::standby(
                offer.capacity(),
                offer.speed,
                free_slots(&taken, *key, offer),
                offer.slots,
                elapsed,
            );
            let share = earned / potlucks.len().max(1) as f64;
            for potluck in potlucks {
                self.store
                    .enter(potluck, machine.member, Entry::Standby(share), now)?;
            }
        }
        Ok(())
    }

    /// Stop a job. The worker's own report comes too late to count.
    fn cancel(&mut self, id: JobId, now: Time) -> Result<()> {
        if let Some(running) = self.running.get(&id) {
            self.send(running.worker, ToMachine::Cancel { job: id });
        }
        self.end(id, None, now)
    }

    /// The client has its result. What needs that build is asked for at
    /// once, often before the worker reports the end. If there were no slot
    /// then, Nix would wait five seconds before it asks again.
    fn deliver(&mut self, id: JobId, client: MemberId) -> Result<()> {
        let Some(running) = self.running.get_mut(&id) else {
            return Ok(());
        };
        if self.store.job(id)?.is_some_and(|job| job.client == client) {
            running.delivered = true;
        }
        Ok(())
    }

    /// How many builds each machine has.
    fn taken_slots(&self) -> HashMap<EndpointId, u32> {
        let mut taken = HashMap::new();
        for running in self.running.values().filter(|one| !one.delivered) {
            *taken.entry(running.worker).or_default() += 1;
        }
        taken
    }

    // Questions.

    /// Answer a machine. What goes wrong is told to the one who asked.
    pub fn ask(&mut self, key: EndpointId, name: &str, question: Question, now: Time) -> Answer {
        self.try_ask(key, name, question, now)
            .unwrap_or_else(|error| Answer::Refused {
                reason: format!("{error:#}"),
            })
    }

    fn try_ask(
        &mut self,
        key: EndpointId,
        name: &str,
        question: Question,
        now: Time,
    ) -> Result<Answer> {
        let known = self.store.machine(key)?;
        let member = known.as_ref().map(|machine| machine.member);

        // What a machine can ask before it is anybody's.
        let (member, potluck, standing) = match &question {
            Question::Create {
                potluck,
                member: as_name,
                listing,
            } => {
                let who = joiner(member, as_name)?;
                let (member, potluck) = self.create(potluck, who, *listing, now)?;
                (member, potluck, Standing::In)
            }
            Question::Join {
                invite,
                member: as_name,
            } => self.join(invite, joiner(member, as_name)?, now)?,
            Question::Link { code } => {
                ensure!(known.is_none(), "this machine is already linked");
                let member = self.redeem(code, now)?;
                self.store.add_machine(key, member, &tidy(name)?, now)?;
                self.change_for(member)?;
                return Ok(Answer::Joined {
                    potluck: String::new(),
                    member: self.store.member_name(member)?,
                    standing: Standing::In,
                });
            }
            _ => {
                let member = member.context(
                    "this machine is in no potluck yet: run `potluck join` or `potluck create`",
                )?;
                return self.ask_as_member(key, member, question, now);
            }
        };

        if known.is_none() {
            self.store.add_machine(key, member, &tidy(name)?, now)?;
        }
        self.change_for(member)?;
        Ok(Answer::Joined {
            potluck: potluck.slug,
            member: self.store.member_name(member)?,
            standing,
        })
    }

    fn ask_as_member(
        &mut self,
        key: EndpointId,
        member: MemberId,
        question: Question,
        now: Time,
    ) -> Result<Answer> {
        match question {
            Question::MakeCode => Ok(Answer::Code {
                code: self.make_code(member, now),
            }),
            Question::Invites => {
                let invites = self.store.potlucks(member)?.into_iter();
                Ok(Answer::Invites {
                    invites: invites
                        .map(|potluck| Invite {
                            potluck: potluck.name,
                            code: potluck.invite,
                        })
                        .collect(),
                })
            }
            Question::Place(build) => self.place(key, member, build, now),
            Question::Outcome { job, outcome } => {
                self.store.set_outcome(job, member, outcome)?;
                self.deliver(job, member)?;
                self.change_for(member)?;
                Ok(Answer::Done)
            }
            Question::Status => Ok(Answer::Status(self.status(member, now)?)),
            Question::Create { .. } | Question::Join { .. } | Question::Link { .. } => {
                unreachable!("answered before a member is needed")
            }
        }
    }

    fn status(&self, member: MemberId, now: Time) -> Result<Status> {
        let mut machines = Vec::new();
        for machine in self.store.machines(member)? {
            let online = self.online.get(&machine.key);
            machines.push(MachineStatus {
                name: machine.name,
                online: online.is_some(),
                offer: online.and_then(|online| online.offer.clone()),
            });
        }

        let mut potlucks = Vec::new();
        for potluck in self.store.potlucks(member)? {
            let membership = self.store.membership(potluck.id, member, now)?;
            potlucks.push(PotluckStatus {
                credit: membership.map_or(0.0, |membership| membership.credit),
                name: potluck.name,
                slug: potluck.slug,
            });
        }

        let waiting = self.store.knocked_at(member)?;
        Ok(Status {
            waiting: waiting.into_iter().map(|potluck| potluck.name).collect(),
            member: self.store.member_name(member)?,
            machines,
            potlucks,
        })
    }

    /// The potlucks that strangers may see and that have a machine online,
    /// the one with the most cores first.
    pub fn listed(&self, now: Time) -> Result<Vec<Listed>> {
        let mut result = Vec::new();
        for potluck in self.store.listed_potlucks()? {
            let members = self.store.memberships(potluck.id, now)?;
            let mut machines = Vec::new();
            let mut systems = BTreeSet::new();
            for one in &members {
                for machine in self.store.machines(one.member)? {
                    let online = self.online.get(&machine.key);
                    let Some(offer) = online.and_then(|online| online.offer.as_ref()) else {
                        continue;
                    };
                    let here = self.store.potlucks_of_machine(&machine)?;
                    if machine.paused || !here.contains(&potluck.id) {
                        continue;
                    }
                    machines.push(offer.cpus);
                    systems.extend(offer.systems.iter().cloned());
                }
            }
            if machines.is_empty() {
                continue;
            }

            machines.sort_by(|a, b| b.total_cmp(a));
            result.push(Listed {
                name: potluck.name,
                members: members.len(),
                machines,
                systems,
                week: self
                    .store
                    .made_since(potluck.id, now - LISTED_DAYS * store::DAY)?,
            });
        }

        let cores = |listed: &Listed| listed.machines.iter().sum::<f64>();
        result.sort_by(|a, b| cores(b).total_cmp(&cores(a)));
        Ok(result)
    }

    pub fn totals(&self, now: Time) -> Result<Totals> {
        Ok(Totals {
            potlucks: self.store.count_potlucks()?,
            active: self.store.count_active(now - LISTED_DAYS * store::DAY)?,
        })
    }

    pub fn set_listing(&self, potluck: PotluckId, listing: Listing) -> Result<()> {
        self.store.set_listing(potluck, listing)?;
        self.change_in(potluck);
        Ok(())
    }

    // Potlucks and who is in them.

    pub fn create(
        &mut self,
        name: &str,
        who: Joiner,
        listing: Listing,
        now: Time,
    ) -> Result<(MemberId, Potluck)> {
        let name = tidy(name)?;
        let slug = store::slug(&name)?;
        ensure!(
            self.store.potluck_by_slug(&slug)?.is_none(),
            "there is a potluck called {slug} already"
        );

        let member = self.member(who, now)?;
        let invite = invite(&slug);
        let id = self
            .store
            .add_potluck(&slug, &name, &invite, listing, now)?;
        self.store.add_membership(id, member, Role::Admin, now)?;
        self.change_for(member)?;

        let potluck = self.store.potluck_by_slug(&slug)?.context("just made")?;
        Ok((member, potluck))
    }

    /// Somebody opened an invite. Unless the link is enough there, they
    /// wait until somebody lets them in.
    pub fn join(
        &mut self,
        invite: &str,
        who: Joiner,
        now: Time,
    ) -> Result<(MemberId, Potluck, Standing)> {
        let potluck = self
            .store
            .potluck_by_invite(invite)?
            .context("no potluck has that invite. An admin may have changed it")?;

        if let Joiner::New(name) = who {
            self.ensure_free(&tidy(name)?, potluck.id)?;
        }
        let member = self.member(who, now)?;
        let inside = self.store.membership(potluck.id, member, now)?.is_some();
        if !inside && potluck.door != Door::Anyone {
            self.store.add_knock(potluck.id, member, now)?;
            self.change_in(potluck.id);
            return Ok((member, potluck, Standing::Waiting));
        }

        self.seat(potluck.id, member, now)?;
        Ok((member, potluck, Standing::In))
    }

    /// Make somebody a member, who may have waited for that.
    fn seat(&self, potluck: PotluckId, member: MemberId, now: Time) -> Result<()> {
        self.store.remove_knock(potluck, member)?;
        self.store
            .add_membership(potluck, member, Role::Member, now)?;
        self.change_for(member)
    }

    pub fn let_in(&mut self, potluck: PotluckId, member: MemberId, now: Time) -> Result<()> {
        self.ensure_waiting(potluck, member)?;
        self.seat(potluck, member, now)
    }

    /// Whoever is turned away can ask again, for as long as the invite is
    /// the same.
    pub fn turn_away(&mut self, potluck: PotluckId, member: MemberId) -> Result<()> {
        self.ensure_waiting(potluck, member)?;
        self.store.remove_knock(potluck, member)?;
        self.change_in(potluck);
        // Their own page waits for an answer, too.
        self.change_for(member)
    }

    fn ensure_waiting(&self, potluck: PotluckId, member: MemberId) -> Result<()> {
        let knocks = self.store.knocks(potluck)?;
        ensure!(
            knocks.iter().any(|one| one.member == member),
            "they are not waiting any more"
        );
        Ok(())
    }

    pub fn set_door(&mut self, potluck: PotluckId, door: Door) -> Result<()> {
        self.store.set_door(potluck, door)?;
        self.change_in(potluck);
        Ok(())
    }

    /// Two people of one name could not be told apart, and the second is
    /// most often the first one again, with another machine.
    fn ensure_free(&self, name: &str, potluck: PotluckId) -> Result<()> {
        let same = |other: &str| other.to_lowercase() == name.to_lowercase();
        let members = self.store.memberships(potluck, 0)?;
        if let Some(taken) = members.iter().find(|one| same(&one.name)) {
            bail!(
                "there is a {} in this potluck already. If that is you, press \"Add a machine\" \
                 on the potluck's page and use the link it shows. If not, pick another name",
                taken.name
            );
        }

        let knocks = self.store.knocks(potluck)?;
        if let Some(taken) = knocks.iter().find(|one| same(&one.name)) {
            bail!(
                "a {} is waiting to be let in already. If that is you, somebody in the potluck \
                 has to let you in. If not, pick another name",
                taken.name
            );
        }
        Ok(())
    }

    fn member(&self, who: Joiner, now: Time) -> Result<MemberId> {
        match who {
            Joiner::Known(member) => Ok(member),
            Joiner::New(name) => self.store.add_member(&tidy(name)?, now),
        }
    }

    /// A fresh invite. The old one stops working, and nobody who is in
    /// notices.
    pub fn rotate(&mut self, potluck: &Potluck) -> Result<()> {
        self.store.set_invite(potluck.id, &invite(&potluck.slug))?;
        self.change_in(potluck.id);
        Ok(())
    }

    pub fn set_role(&mut self, potluck: PotluckId, member: MemberId, role: Role) -> Result<()> {
        if role == Role::Member {
            self.ensure_other_admin(potluck, member)?;
        }
        self.store.set_role(potluck, member, role)?;
        self.change_in(potluck);
        Ok(())
    }

    pub fn remove_member(&mut self, potluck: PotluckId, member: MemberId, now: Time) -> Result<()> {
        self.ensure_other_admin(potluck, member)?;
        self.change_for(member)?;
        self.store.remove_membership(potluck, member)?;
        self.cancel_where(now, |job| {
            job.potluck == potluck && (job.client == member || job.owner == member)
        })
    }

    /// Somebody has to be able to change the invite.
    fn ensure_other_admin(&self, potluck: PotluckId, member: MemberId) -> Result<()> {
        let members = self.store.memberships(potluck, 0)?;
        let others = members
            .iter()
            .any(|one| one.role == Role::Admin && one.member != member);
        ensure!(others || members.len() == 1, "a potluck needs an admin");
        Ok(())
    }

    /// An admin sends one machine away. Its owner stays.
    pub fn bar_machine(&mut self, potluck: PotluckId, key: EndpointId, now: Time) -> Result<()> {
        self.store.bar_machine(potluck, key)?;
        self.change_in(potluck);
        let key = key.to_string();
        self.cancel_where(now, |job| job.potluck == potluck && job.worker == key)
    }

    pub fn pause_machine(&mut self, key: EndpointId, paused: bool) -> Result<()> {
        self.store.pause_machine(key, paused)?;
        self.change_at(key)
    }

    /// The owner takes a machine back.
    pub fn remove_machine(&mut self, key: EndpointId, now: Time) -> Result<()> {
        self.change_at(key)?;
        self.store.remove_machine(key)?;
        // Dropping the sender closes the socket.
        self.online.remove(&key);
        let key = key.to_string();
        self.cancel_where(now, |job| job.worker == key)
    }

    fn cancel_where(&mut self, now: Time, condition: impl Fn(&Job) -> bool) -> Result<()> {
        let mut found = Vec::new();
        for id in self.running.keys() {
            if self.store.job(*id)?.is_some_and(|job| condition(&job)) {
                found.push(*id);
            }
        }
        for id in found {
            self.cancel(id, now)?;
        }
        Ok(())
    }

    // Codes and sessions.

    /// A code that makes a machine or a browser this member's, once.
    pub fn make_code(&mut self, member: MemberId, now: Time) -> String {
        let code = random(CODE_LENGTH);
        let until = now + CODE_LASTS;
        self.codes.insert(code.clone(), Code { member, until });
        code
    }

    pub fn redeem(&mut self, code: &str, now: Time) -> Result<MemberId> {
        match self.codes.remove(code) {
            Some(code) if code.until > now => Ok(code.member),
            _ => bail!("that code is used up or too old"),
        }
    }

    /// The token a browser keeps.
    pub fn sign_in(&self, member: MemberId) -> Result<String> {
        let token = random(SESSION_LENGTH);
        self.store.add_session(&token, member)?;
        Ok(token)
    }

    // Builds.

    fn place(
        &mut self,
        client: EndpointId,
        member: MemberId,
        build: Build,
        now: Time,
    ) -> Result<Answer> {
        // Remember the question, keeping the place in line.
        self.turns += 1;
        let turn = self.turns;
        let asked = self
            .wants
            .entry((client, build.derivation.clone()))
            .and_modify(|asked| asked.last = now)
            .or_insert(Asked {
                member,
                build: build.clone(),
                first: now,
                last: now,
                turn,
            })
            .turn;

        // Whoever has nothing to do with this member's potlucks changes
        // nothing about who gets this build.
        let mut near = HashMap::new();
        let mut credit = HashMap::new();
        for neighbour in self.store.neighbours(member)? {
            let mut potlucks = Vec::new();
            for potluck in self.store.potlucks(neighbour)? {
                potlucks.push(potluck.id);
            }
            near.insert(neighbour, potlucks);
        }
        for potluck in near.values().flatten().collect::<BTreeSet<_>>() {
            for one in self.store.memberships(*potluck, now)? {
                credit.insert((one.member, *potluck), one.credit);
            }
        }

        let workers = self.workers(near.keys())?;
        let mut wants = Vec::new();
        for ((client, _), asked) in &self.wants {
            let Some(potlucks) = near.get(&asked.member) else {
                continue;
            };
            if now - asked.last > WANT_LASTS {
                continue;
            }

            wants.push(Want {
                client: *client,
                member: asked.member,
                potlucks: potlucks.clone(),
                build: asked.build.clone(),
                built_by: BTreeSet::from_iter(self.store.built_by(&asked.build.derivation)?),
                turn: asked.turn,
            });
        }
        let asking = wants
            .iter()
            .position(|want| want.turn == asked)
            .context("the question was just written down")?;

        let (worker, potluck) = match schedule::place(asking, &wants, &workers, &credit) {
            Verdict::Place(worker, potluck) => (worker, potluck),
            Verdict::Busy => {
                // Asking again changes nothing that a page shows.
                if turn == asked {
                    self.change_for(member)?;
                }
                return Ok(Answer::Busy);
            }
            Verdict::Nobody => {
                self.wants.remove(&(client, build.derivation));
                return Ok(Answer::Nobody);
            }
        };

        self.wants.remove(&(client, build.derivation.clone()));
        let machine = self.store.machine(worker)?.context("a worker is known")?;
        let offer = self
            .online
            .get(&worker)
            .and_then(|online| online.offer.clone())
            .context("a worker has an offer")?;
        let job = self
            .store
            .add_job(potluck, member, &machine, offer.speed, &build, now)?;
        self.running.insert(
            job,
            Running {
                worker,
                placed: now,
                started: false,
                missing: None,
                delivered: false,
            },
        );
        self.send(worker, ToMachine::Expect { job, client });
        self.change_for(member)?;
        self.change_for(machine.member)?;

        Ok(Answer::Placed(Placement {
            job,
            worker,
            relay: offer.relay,
            owner: self.store.member_name(machine.member)?,
            name: machine.name,
        }))
    }

    /// The machines of some members, as far as they take builds now.
    fn workers<'a>(&self, owners: impl Iterator<Item = &'a MemberId>) -> Result<Vec<Worker>> {
        let taken = self.taken_slots();
        let mut workers = Vec::new();
        for owner in owners {
            for machine in self.store.machines(*owner)? {
                let online = self.online.get(&machine.key);
                let Some(offer) = online.and_then(|online| online.offer.as_ref()) else {
                    continue;
                };
                if machine.paused {
                    continue;
                }

                workers.push(Worker {
                    key: machine.key,
                    owner: machine.member,
                    potlucks: BTreeSet::from_iter(self.store.potlucks_of_machine(&machine)?),
                    systems: offer.systems.clone(),
                    features: offer.features.clone(),
                    speed: offer.speed,
                    free: free_slots(&taken, machine.key, offer),
                });
            }
        }
        Ok(workers)
    }

    /// Who is waiting, first come first.
    pub fn waiting(&self, now: Time) -> Vec<&Asked> {
        let mut waiting: Vec<&Asked> = self
            .wants
            .values()
            .filter(|asked| now - asked.last <= WANT_LASTS)
            .collect();
        waiting.sort_by_key(|asked| asked.turn);
        waiting
    }
}

fn joiner<'a>(member: Option<MemberId>, name: &'a Option<String>) -> Result<Joiner<'a>> {
    match (member, name) {
        (Some(member), _) => Ok(Joiner::Known(member)),
        (None, Some(name)) => Ok(Joiner::New(name)),
        (None, None) => bail!("say what people should call you"),
    }
}

fn free_slots(taken: &HashMap<EndpointId, u32>, key: EndpointId, offer: &Offer) -> u32 {
    offer
        .slots
        .saturating_sub(taken.get(&key).copied().unwrap_or(0))
}

/// A name as people will see it.
fn tidy(name: &str) -> Result<String> {
    let name = name.split_whitespace().collect::<Vec<_>>().join(" ");
    ensure!(!name.is_empty(), "a name cannot be empty");
    ensure!(
        name.chars().count() <= NAME_LIMIT,
        "a name has at most {NAME_LIMIT} letters"
    );
    Ok(name)
}

fn invite(slug: &str) -> String {
    format!("{slug}-{}", random(INVITE_LENGTH))
}

fn random(length: usize) -> String {
    let mut random = rand::rng();
    (0..length)
        .map(|_| char::from(CODE_LETTERS[random.random_range(0..CODE_LETTERS.len())]))
        .collect()
}

#[cfg(test)]
mod tests {
    use potluck_protocol::{Outcome, SecretKey};
    use tokio::sync::mpsc::{UnboundedReceiver, unbounded_channel};

    use super::*;

    const SYSTEM: &str = "x86_64-linux";

    fn key(number: u8) -> EndpointId {
        SecretKey::from_bytes(&[number; 32]).public()
    }

    fn offer(slots: u32, running: &[JobId]) -> Offer {
        Offer {
            systems: BTreeSet::from([SYSTEM.to_string()]),
            features: BTreeSet::new(),
            slots,
            cpus: 4.0,
            cores: None,
            memory_mib: 1024,
            speed: 2.0,
            relay: None,
            running: running.to_vec(),
        }
    }

    fn build(name: &str) -> Build {
        Build {
            derivation: format!("/nix/store/{name}.drv"),
            inputs: vec![],
            system: SYSTEM.into(),
            features: BTreeSet::new(),
        }
    }

    const ADA: u8 = 1;
    const BEN: u8 = 2;

    /// Ada's potluck, which Ben joined by the invite, with both machines
    /// connected and neither offering anything.
    struct Club {
        pool: Pool,
        potluck: Potluck,
        ada: UnboundedReceiver<ToMachine>,
        _ben: UnboundedReceiver<ToMachine>,
    }

    impl Club {
        fn new() -> Self {
            let mut pool = Pool::new(Store::in_memory(), 0).unwrap();
            let (ada_sender, ada) = unbounded_channel();
            let (ben_sender, ben) = unbounded_channel();
            pool.connect(key(ADA), "ada's desktop", Visit::Stay, ada_sender, 0)
                .unwrap();
            pool.connect(key(BEN), "ben's laptop", Visit::Stay, ben_sender, 0)
                .unwrap();

            let create = Question::Create {
                potluck: "Club".into(),
                member: Some("ada".into()),
                listing: Listing::Hidden,
            };
            assert!(matches!(
                pool.ask(key(ADA), "ada's desktop", create, 0),
                Answer::Joined { .. }
            ));
            let potluck = pool.store.potluck_by_slug("club").unwrap().unwrap();
            pool.set_door(potluck.id, Door::Anyone).unwrap();
            let join = Question::Join {
                invite: potluck.invite.clone(),
                member: Some("ben".into()),
            };
            assert!(matches!(
                pool.ask(key(BEN), "ben's laptop", join, 0),
                Answer::Joined { .. }
            ));

            Self {
                pool,
                potluck,
                ada,
                _ben: ben,
            }
        }

        fn place(&mut self, from: u8, name: &str, now: Time) -> Answer {
            let question = Question::Place(build(name));
            self.pool.ask(key(from), "machine", question, now)
        }

        fn placed(&mut self, from: u8, name: &str, now: Time) -> Placement {
            match self.place(from, name, now) {
                Answer::Placed(placement) => placement,
                other => panic!("not placed: {other:?}"),
            }
        }

        fn credit(&self, of: u8, now: Time) -> f64 {
            let member = self.pool.store.machine(key(of)).unwrap().unwrap().member;
            self.pool
                .store
                .membership(self.potluck.id, member, now)
                .unwrap()
                .unwrap()
                .credit
        }
    }

    // One build from asking to paying: the worker is told to expect the
    // client, the slot is taken until the end, and the CPU time moves
    // from one balance to the other, scaled by the worker's speed.
    #[test]
    fn a_build_moves_credit() {
        let mut club = Club::new();
        assert!(matches!(club.place(BEN, "one", 0), Answer::Nobody));

        club.pool.offer(key(ADA), offer(1, &[]), 0).unwrap();
        let job = club.placed(BEN, "one", 0).job;
        assert!(matches!(
            club.ada.try_recv().unwrap(),
            ToMachine::Expect { job: told, client } if told == job && client == key(BEN)
        ));
        assert!(matches!(club.place(BEN, "two", 0), Answer::Busy));

        club.pool.started(key(ADA), job, 1).unwrap();
        club.pool.ended(key(ADA), job, 10.0, 2).unwrap();
        // A second report pays nobody twice.
        club.pool.ended(key(ADA), job, 10.0, 2).unwrap();
        assert_eq!(club.credit(ADA, 2), 20.0);
        assert_eq!(club.credit(BEN, 2), -20.0);

        let outcome = Question::Outcome {
            job,
            outcome: Outcome::Built,
        };
        club.pool.ask(key(BEN), "machine", outcome, 2);
        assert_eq!(
            club.pool.store.built_by("/nix/store/one.drv").unwrap(),
            [key(ADA)]
        );
        club.placed(BEN, "two", 3);
    }

    // A worker cannot end a job that another worker has.
    #[test]
    fn a_job_is_ended_by_its_worker() {
        let mut club = Club::new();
        club.pool.offer(key(ADA), offer(1, &[]), 0).unwrap();
        let job = club.placed(BEN, "one", 0).job;

        assert!(club.pool.ended(key(BEN), job, 1e9, 1).is_err());
        assert_eq!(club.credit(BEN, 1), 0.0);
    }

    // A slot is given back when the client never shows up, and nobody
    // pays for the wait.
    #[test]
    fn a_client_that_never_dials_loses_its_slot() {
        let mut club = Club::new();
        club.pool.offer(key(ADA), offer(1, &[]), 0).unwrap();
        club.placed(BEN, "one", 0);

        club.pool.tick(START_TIMEOUT + 1, 0.0).unwrap();
        assert_eq!(club.credit(BEN, START_TIMEOUT + 1), 0.0);
        club.placed(BEN, "two", START_TIMEOUT + 1);
    }

    // The coordinator restarts during a build. The worker says it is
    // still at it, so the slot is taken, and the end still pays.
    #[test]
    fn a_job_outlives_the_coordinator() {
        let mut club = Club::new();
        club.pool.offer(key(ADA), offer(1, &[]), 0).unwrap();
        let job = club.placed(BEN, "one", 0).job;
        club.pool.started(key(ADA), job, 1).unwrap();

        club.pool = Pool::new(club.pool.store, 2).unwrap();
        for machine in [ADA, BEN] {
            let (sender, _) = unbounded_channel();
            club.pool
                .connect(key(machine), "machine", Visit::Stay, sender, 2)
                .unwrap();
        }
        club.pool.offer(key(ADA), offer(1, &[job]), 2).unwrap();
        assert!(matches!(club.place(BEN, "two", 2), Answer::Busy));

        club.pool.ended(key(ADA), job, 1.0, 3).unwrap();
        assert_eq!(club.credit(ADA, 3), 2.0);
        club.placed(BEN, "two", 3);
    }

    // A machine that is ready earns while it waits, and one that its
    // owner paused neither earns nor builds.
    #[test]
    fn being_ready_pays() {
        let mut club = Club::new();
        club.pool.offer(key(ADA), offer(1, &[]), 0).unwrap();
        club.pool.tick(1, 60.0).unwrap();
        let earned = club.credit(ADA, 1);
        assert!(earned > 0.0);

        club.pool.pause_machine(key(ADA), true).unwrap();
        club.pool.tick(1, 60.0).unwrap();
        assert_eq!(club.credit(ADA, 1), earned);
        assert!(matches!(club.place(BEN, "one", 1), Answer::Nobody));
    }

    // Changing the invite keeps strangers out and everybody else in.
    #[test]
    fn a_leaked_invite_is_changed() {
        let mut club = Club::new();
        let old = club.potluck.clone();
        club.pool.rotate(&old).unwrap();

        assert!(club.pool.join(&old.invite, Joiner::New("eve"), 1).is_err());
        club.pool.offer(key(ADA), offer(1, &[]), 1).unwrap();
        club.placed(BEN, "one", 1);
    }

    // Removing a member stops their build, tells the worker, and leaves
    // them with nobody to build for them. The last admin cannot leave
    // the others without one.
    #[test]
    fn a_removed_member_is_out_at_once() {
        let mut club = Club::new();
        let id = club.potluck.id;
        let member = |club: &Club, of| club.pool.store.machine(key(of)).unwrap().unwrap().member;
        club.pool.offer(key(ADA), offer(1, &[]), 0).unwrap();
        let job = club.placed(BEN, "one", 0).job;
        club.ada.try_recv().unwrap();

        let ada = member(&club, ADA);
        assert!(club.pool.remove_member(id, ada, 1).is_err());

        let ben = member(&club, BEN);
        club.pool.remove_member(id, ben, 1).unwrap();
        assert!(matches!(
            club.ada.try_recv().unwrap(),
            ToMachine::Cancel { job: told } if told == job
        ));
        assert!(matches!(club.place(BEN, "two", 1), Answer::Nobody));
    }

    // A code links one machine, once, and not after it has expired.
    #[test]
    fn a_code_works_once() {
        let mut club = Club::new();
        let code = |club: &mut Club| match club.pool.ask(key(BEN), "machine", Question::MakeCode, 0)
        {
            Answer::Code { code } => code,
            other => panic!("no code: {other:?}"),
        };

        let good = code(&mut club);
        let link = |code: &str| Question::Link { code: code.into() };
        let answer = club.pool.ask(key(3), "ben's desktop", link(&good), 1);
        assert!(matches!(answer, Answer::Joined { member, .. } if member == "ben"));
        let answer = club.pool.ask(key(4), "eve's laptop", link(&good), 1);
        assert!(matches!(answer, Answer::Refused { .. }));

        let late = code(&mut club);
        let answer = club.pool.ask(key(4), "late", link(&late), CODE_LASTS + 1);
        assert!(matches!(answer, Answer::Refused { .. }));
    }

    // A ping's answer counts as a sign of life for the connection it came
    // on. One from a connection that was replaced does not.
    #[test]
    fn a_machine_is_heard() {
        let mut club = Club::new();
        let current = club.pool.online[&key(ADA)].connection;

        club.pool.heard(key(ADA), current, 30);
        club.pool.heard(key(ADA), current + 100, 60);

        let online = &club.pool.online[&key(ADA)];
        assert_eq!((online.since, online.heard), (0, 30));
    }

    // A command typed next to a running worker uses the worker's key. The
    // worker stays online with its offer, during the command and after it.
    #[test]
    fn a_question_leaves_the_worker_online() {
        let mut club = Club::new();
        club.pool.offer(key(ADA), offer(1, &[]), 0).unwrap();
        let worker = club.pool.online[&key(ADA)].connection;

        let (sender, _answers) = unbounded_channel();
        let (asking, member) = club
            .pool
            .connect(key(ADA), "ada's desktop", Visit::Ask, sender, 5)
            .unwrap();

        assert_eq!(asking, None);
        assert_eq!(member.as_deref(), Some("ada"));
        let online = &club.pool.online[&key(ADA)];
        assert_eq!(online.connection, worker);
        assert!(online.offer.is_some());
    }

    // A potluck is on the public list once an admin says so and while a
    // machine of it is online, and then with its totals alone.
    #[test]
    fn the_public_list_has_totals() {
        let mut club = Club::new();
        assert!(club.pool.listed(0).unwrap().is_empty());

        club.pool.offer(key(ADA), offer(1, &[]), 0).unwrap();
        assert!(club.pool.listed(0).unwrap().is_empty(), "nobody agreed");

        club.pool
            .store
            .set_listing(club.potluck.id, Listing::Listed)
            .unwrap();
        let listed = club.pool.listed(0).unwrap();
        let expected = Listed {
            name: "Club".into(),
            members: 2,
            machines: vec![4.0],
            systems: BTreeSet::from([SYSTEM.to_string()]),
            week: store::Made::default(),
        };
        assert_eq!(listed, [expected]);

        club.pool.pause_machine(key(ADA), true).unwrap();
        assert!(club.pool.listed(0).unwrap().is_empty(), "nothing to show");
    }

    // A machine's count has the builds that worked, for this potluck
    // alone, at what they cost.
    #[test]
    fn a_machine_counts_its_builds() {
        let mut club = Club::new();
        club.pool.offer(key(ADA), offer(1, &[]), 0).unwrap();
        for (name, outcome) in [("good", Outcome::Built), ("bad", Outcome::Failed)] {
            let job = club.placed(BEN, name, 0).job;
            club.pool.started(key(ADA), job, 1).unwrap();
            club.pool.ended(key(ADA), job, 3.0, 2).unwrap();
            let question = Question::Outcome { job, outcome };
            club.pool.ask(key(BEN), "ben's laptop", question, 2);
        }

        let made = |potluck| club.pool.store.made(key(ADA), potluck).unwrap();
        // The offer's speed is 2.
        let expected = store::Made {
            builds: 1,
            cost: 6.0,
        };
        assert_eq!(made(club.potluck.id), expected);
        assert_eq!(made(club.potluck.id + 1), store::Made::default());
    }

    // The public list counts every build of the week that worked, also one
    // that went to another machine of the same member, which earns nothing.
    #[test]
    fn the_public_list_counts_builds() {
        const LAPTOP: u8 = 9;
        let mut club = Club::new();
        club.pool
            .set_listing(club.potluck.id, Listing::Listed)
            .unwrap();
        club.pool.offer(key(ADA), offer(1, &[]), 0).unwrap();
        let ada = club.pool.store.machine(key(ADA)).unwrap().unwrap().member;
        club.pool
            .store
            .add_machine(key(LAPTOP), ada, "laptop", 0)
            .unwrap();

        let job = club.placed(LAPTOP, "own", 0).job;
        club.pool.started(key(ADA), job, 1).unwrap();
        club.pool.ended(key(ADA), job, 3.0, 2).unwrap();
        let outcome = Outcome::Built;
        club.pool
            .ask(key(LAPTOP), "laptop", Question::Outcome { job, outcome }, 2);

        let week = |now| club.pool.listed(now).unwrap()[0].week.builds;
        assert_eq!(week(2), 1);
        assert_eq!(week(30 * store::DAY), 0);
    }

    // Somebody who joined in a browser and then joins again from a machine
    // would be two people. A name that is taken is refused, however it is
    // written, and the refusal leaves nobody behind.
    #[test]
    fn a_name_is_taken_once_in_a_potluck() {
        let mut pool = Pool::new(Store::in_memory(), 0).unwrap();
        let (_, club) = pool
            .create("Club", Joiner::New("Ada"), Listing::Hidden, 0)
            .unwrap();

        let twice = pool.join(&club.invite, Joiner::New(" ada "), 0);
        assert!(format!("{:#}", twice.unwrap_err()).contains("Ada"));
        assert_eq!(pool.store.memberships(club.id, 0).unwrap().len(), 1);
        pool.join(&club.invite, Joiner::New("Bea"), 0).unwrap();
    }

    // A page is told what happens in its own potluck, and stays quiet when
    // something happens in another, or when only time goes by.
    #[test]
    fn pages_hear_of_their_own_potluck() {
        let mut club = Club::new();
        let (stranger, other) = club
            .pool
            .create("Other", Joiner::New("cat"), Listing::Hidden, 0)
            .unwrap();
        let mut changes = club.pool.changes();

        club.pool.offer(key(ADA), offer(1, &[]), 0).unwrap();
        assert_eq!(changes.try_recv().unwrap().potlucks, [club.potluck.id]);
        club.pool.rotate(&other).unwrap();
        assert_eq!(changes.try_recv().unwrap().potlucks, [other.id]);
        club.pool.make_code(stranger, 0);
        club.pool.tick(10, 10.0).unwrap();
        assert!(changes.try_recv().is_err());
    }

    // Two potlucks with a member in common compete for that member's
    // machine, so they are neighbours. A third that shares nobody is not.
    #[test]
    fn neighbours_share_somebody() {
        let mut pool = Pool::new(Store::in_memory(), 0).unwrap();
        let mut create = |name, who| pool.create(name, who, Listing::Hidden, 0).unwrap();
        let (ada, _) = create("One", Joiner::New("ada"));
        let (ben, two) = create("Two", Joiner::New("ben"));
        let (cat, _) = create("Three", Joiner::New("cat"));

        assert_eq!(pool.store.neighbours(ada).unwrap(), [ada]);
        pool.join(&two.invite, Joiner::Known(ada), 0).unwrap();
        assert_eq!(pool.store.neighbours(ada).unwrap(), [ada], "still waiting");
        pool.let_in(two.id, ada, 0).unwrap();
        assert_eq!(pool.store.neighbours(ada).unwrap(), [ada, ben]);
        assert_eq!(pool.store.neighbours(cat).unwrap(), [cat]);
    }

    // Everybody is counted, also who is not on the public list. Active is
    // who had something built lately: one build counts for a week, and
    // a potluck without builds never does.
    #[test]
    fn every_potluck_is_counted() {
        const WEEK: Time = 7 * store::DAY;

        let mut club = Club::new();
        club.pool
            .create("Other", Joiner::New("cat"), Listing::Hidden, 0)
            .unwrap();
        let totals = |pool: &Pool, now| pool.totals(now).unwrap();
        assert_eq!(
            totals(&club.pool, 0),
            Totals {
                potlucks: 2,
                active: 0
            }
        );

        club.pool.offer(key(ADA), offer(1, &[]), 0).unwrap();
        let job = club.placed(BEN, "hello", 1).job;
        club.pool.started(key(ADA), job, 1).unwrap();
        club.pool.ended(key(ADA), job, 1.0, 2).unwrap();
        assert_eq!(totals(&club.pool, 3).active, 1);
        assert_eq!(totals(&club.pool, 3 + WEEK).active, 0);
    }

    // A machine that is ready is paid for its cores, and not for two
    // threads on each. Whoever lends less than the cores is paid for that,
    // and an older worker, which does not tell its cores, for its CPUs.
    #[test]
    fn readiness_is_paid_by_the_core() {
        let earned = |cpus, cores| {
            let mut club = Club::new();
            let offer = Offer {
                cpus,
                cores,
                ..offer(1, &[])
            };
            club.pool.offer(key(ADA), offer, 0).unwrap();
            club.pool.tick(10, 10.0).unwrap();
            club.credit(ADA, 10)
        };

        assert_eq!(earned(8.0, Some(4)), earned(4.0, None));
        assert_eq!(earned(2.0, Some(4)), earned(2.0, None));
    }

    // A build on the member's own machine moves no credit, but the
    // potluck's day counts it like any other. A job that was lost, whose
    // CPU time nobody knows, is not counted.
    #[test]
    fn every_finished_build_is_in_its_day() {
        let mut club = Club::new();
        club.pool.offer(key(ADA), offer(2, &[]), 0).unwrap();
        let favour = club.placed(BEN, "hello", 1).job;
        let lost = club.placed(BEN, "lost", 1).job;
        club.pool.ended(key(ADA), favour, 3.0, 2).unwrap();
        club.pool.end(lost, None, 2).unwrap();

        let potluck = club.pool.store.job(favour).unwrap().unwrap().potluck;
        let days = club.pool.store.days(potluck, 1, 2).unwrap();
        let worth = credit::build(3.0, offer(2, &[]).speed);
        assert_eq!((days[0].builds, days[0].cost), (1, worth));
    }

    // The client has its result a moment before the worker reports the
    // end, and asks for the next build at once. The slot is free by then.
    // Nobody but the client can say so.
    #[test]
    fn a_result_frees_the_slot() {
        let mut club = Club::new();
        club.pool.offer(key(ADA), offer(1, &[]), 0).unwrap();
        let job = club.placed(BEN, "flour", 0).job;
        club.pool.started(key(ADA), job, 0).unwrap();
        let outcome = || Question::Outcome {
            job,
            outcome: Outcome::Built,
        };

        club.pool.ask(key(ADA), "ada's desktop", outcome(), 1);
        assert!(matches!(club.place(BEN, "dough", 1), Answer::Busy));
        club.pool.ask(key(BEN), "ben's laptop", outcome(), 1);
        club.placed(BEN, "dough", 1);

        // The worker's report still pays for the build.
        club.pool.ended(key(ADA), job, 10.0, 2).unwrap();
        assert!(club.credit(ADA, 2) > 0.0);
    }

    /// Open the invite as somebody new, with a machine that lends.
    fn knock(club: &mut Club, of: u8, name: &str, now: Time) -> (MemberId, Standing) {
        let (sender, _) = unbounded_channel();
        club.pool
            .connect(key(of), "box", Visit::Stay, sender, now)
            .unwrap();
        let join = Question::Join {
            invite: club.potluck.invite.clone(),
            member: Some(name.into()),
        };
        let Answer::Joined { standing, .. } = club.pool.ask(key(of), "box", join, now) else {
            panic!("{name} cannot even ask");
        };
        club.pool.offer(key(of), offer(1, &[]), now).unwrap();
        let member = club.pool.store.machine(key(of)).unwrap().unwrap().member;
        (member, standing)
    }

    // Behind a closed door the invite only lets somebody ask. Until they
    // are let in they build for nobody, get nothing built, earn nothing
    // and do not see the invite. After that they are like everybody else.
    #[test]
    fn a_newcomer_waits_at_the_door() {
        const CAT: u8 = 3;

        let mut club = Club::new();
        club.pool.set_door(club.potluck.id, Door::Members).unwrap();
        let (cat, standing) = knock(&mut club, CAT, "cat", 5);
        assert_eq!(standing, Standing::Waiting);

        assert!(matches!(club.place(BEN, "hello", 5), Answer::Nobody));
        club.pool.tick(6, 1.0).unwrap();
        let invites = club.pool.ask(key(CAT), "box", Question::Invites, 6);
        assert!(matches!(invites, Answer::Invites { invites } if invites.is_empty()));
        let members = |club: &Club| {
            club.pool
                .store
                .memberships(club.potluck.id, 6)
                .unwrap()
                .len()
        };
        assert_eq!(members(&club), 2);

        club.pool.offer(key(ADA), offer(1, &[]), 6).unwrap();
        assert!(matches!(club.place(CAT, "hello", 6), Answer::Nobody));

        club.pool.let_in(club.potluck.id, cat, 7).unwrap();
        assert_eq!(members(&club), 3);
        assert_eq!(club.credit(CAT, 7), 0.0, "waiting earned something");
        assert_eq!(club.placed(CAT, "hello", 7).worker, key(ADA));
        assert!(club.pool.store.knocks(club.potluck.id).unwrap().is_empty());
    }

    // Whoever is turned away is gone from the door, and cannot be let in
    // by somebody whose page was old. The same goes for a stranger who
    // never asked.
    #[test]
    fn only_who_waits_is_let_in() {
        const CAT: u8 = 3;

        let mut club = Club::new();
        let potluck = club.potluck.id;
        club.pool.set_door(potluck, Door::Admins).unwrap();
        let (cat, _) = knock(&mut club, CAT, "cat", 5);
        club.pool.turn_away(potluck, cat).unwrap();

        assert!(club.pool.let_in(potluck, cat, 6).is_err());
        assert_eq!(club.pool.store.memberships(potluck, 6).unwrap().len(), 2);
    }

    // Two at the door with one name could not be told apart, so the
    // second is asked for another.
    #[test]
    fn a_name_at_the_door_is_taken() {
        let mut club = Club::new();
        club.pool.set_door(club.potluck.id, Door::Members).unwrap();
        knock(&mut club, 3, "cat", 5);

        let invite = club.potluck.invite.clone();
        let again = club.pool.join(&invite, Joiner::New("Cat"), 5);
        assert!(again.is_err());
    }

    // Members who open the invite again stay members, however the door is.
    // A new potluck has somebody look at who comes.
    #[test]
    fn a_member_does_not_wait() {
        let mut club = Club::new();
        club.pool.set_door(club.potluck.id, Door::Admins).unwrap();
        let ben = club.pool.store.machine(key(BEN)).unwrap().unwrap().member;
        let invite = club.potluck.invite.clone();
        let (_, _, standing) = club.pool.join(&invite, Joiner::Known(ben), 5).unwrap();
        assert_eq!(standing, Standing::In);

        let (_, new) = club
            .pool
            .create("New", Joiner::Known(ben), Listing::Hidden, 5)
            .unwrap();
        assert_eq!(new.door, Door::Members);
    }
}
