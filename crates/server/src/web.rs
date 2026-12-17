//! What the pages ask for. A browser is signed in by a cookie, which it
//! gets by creating a potluck, joining one, or from a member's code.

use std::{collections::BTreeSet, convert::Infallible, future::ready};

use anyhow::Context;
use axum::{
    Json, Router,
    extract::{FromRequestParts, Path, State},
    http::{StatusCode, header, request::Parts},
    response::{
        IntoResponse, Response,
        sse::{Event, KeepAlive, Sse},
    },
    routing::{get, post},
};
use futures_util::{Stream, StreamExt, stream};
use potluck_protocol::{EndpointId, Listing, Offer};
use qrcode::{QrCode, render::svg};
use serde::{Deserialize, Serialize};
use tokio_stream::wrappers::BroadcastStream;

use crate::{
    App, now,
    pool::{Change, Joiner, Listed, Pool, Totals},
    store::{
        ClientDay, DAY, Day, Door, Knock, MachineDay, Made, MemberId, Membership, Potluck,
        PotluckId, Role, Time,
    },
};

const COOKIE: &str = "potluck";

/// How long a browser stays signed in: a year.
const COOKIE_SECONDS: u32 = 365 * 24 * 3600;

/// The leaderboard's span.
const BOARD_DAYS: i64 = 7;

/// The span of a potluck's chart.
const CHART_DAYS: i64 = 30;

/// How many builds a page shows, the ones under way included.
const JOBS_SHOWN: u32 = 60;

/// How many seconds the public list is good for.
const LISTED_LASTS: Time = 20;

/// How many potlucks the public list shows.
const LISTED_SHOWN: usize = 10;

pub fn routes() -> Router<App> {
    Router::new()
        .route("/me", get(me))
        .route("/listed", get(listed))
        .route("/create", post(create))
        .route("/join", post(join))
        .route("/invite/{invite}", get(invite))
        .route("/code", post(make_code))
        .route("/sign-in", post(sign_in))
        .route("/potluck/{slug}", get(potluck))
        .route("/potluck/{slug}/day/{day}", get(day))
        .route("/potluck/{slug}/invite", post(rotate))
        .route("/potluck/{slug}/listing", post(listing))
        .route("/potluck/{slug}/door", post(door))
        .route("/potluck/{slug}/let-in", post(let_in))
        .route("/potluck/{slug}/turn-away", post(turn_away))
        .route("/potluck/{slug}/admin", post(admin))
        .route("/potluck/{slug}/remove-member", post(remove_member))
        .route("/potluck/{slug}/remove-machine", post(bar_machine))
        .route("/machine/pause", post(pause_machine))
        .route("/machine/remove", post(remove_machine))
        .route("/events", get(events))
}

/// An answer that is not a page's data: a status and a sentence for the
/// person who clicked.
pub struct Refusal(StatusCode, String);

impl IntoResponse for Refusal {
    fn into_response(self) -> Response {
        (self.0, Json(serde_json::json!({ "error": self.1 }))).into_response()
    }
}

impl From<anyhow::Error> for Refusal {
    fn from(error: anyhow::Error) -> Self {
        Self(StatusCode::BAD_REQUEST, format!("{error:#}"))
    }
}

type Reply<T> = Result<T, Refusal>;

/// The member a browser is signed in as, if any.
pub struct Visitor(Option<MemberId>);

impl Visitor {
    fn member(&self) -> Reply<MemberId> {
        self.0
            .ok_or_else(|| Refusal(StatusCode::UNAUTHORIZED, "not signed in".into()))
    }
}

impl FromRequestParts<App> for Visitor {
    type Rejection = Refusal;

    async fn from_request_parts(parts: &mut Parts, app: &App) -> Reply<Self> {
        let prefix = format!("{COOKIE}=");
        let token = parts
            .headers
            .get_all(header::COOKIE)
            .iter()
            .filter_map(|value| value.to_str().ok())
            .flat_map(|value| value.split(';'))
            .find_map(|cookie| cookie.trim().strip_prefix(&prefix));

        let member = match token {
            Some(token) => app.pool().store.session(token)?,
            None => None,
        };
        Ok(Self(member))
    }
}

/// A reply that also signs the browser in.
fn signed_in<T: Serialize>(app: &App, pool: &Pool, member: MemberId, body: T) -> Reply<Response> {
    let token = pool.sign_in(member)?;
    // SameSite keeps other sites from acting as the member.
    let secure = if app.url.starts_with("https:") {
        "; Secure"
    } else {
        ""
    };
    let cookie = format!(
        "{COOKIE}={token}; Path=/; Max-Age={COOKIE_SECONDS}; HttpOnly; SameSite=Lax{secure}"
    );
    Ok(([(header::SET_COOKIE, cookie)], Json(body)).into_response())
}

#[derive(Serialize)]
struct Went {
    slug: String,
}

#[derive(Deserialize)]
struct Create {
    potluck: String,
    member: Option<String>,
    #[serde(default)]
    listing: Listing,
}

async fn create(
    State(app): State<App>,
    visitor: Visitor,
    Json(body): Json<Create>,
) -> Reply<Response> {
    let mut pool = app.pool();
    let who = joiner(&visitor, &body.member)?;
    let (member, potluck) = pool.create(&body.potluck, who, body.listing, now())?;
    signed_in(&app, &pool, member, Went { slug: potluck.slug })
}

#[derive(Deserialize)]
struct Join {
    invite: String,
    member: Option<String>,
}

async fn join(State(app): State<App>, visitor: Visitor, Json(body): Json<Join>) -> Reply<Response> {
    let mut pool = app.pool();
    let who = joiner(&visitor, &body.member)?;
    let (member, potluck, _) = pool.join(&body.invite, who, now())?;
    signed_in(&app, &pool, member, Went { slug: potluck.slug })
}

fn joiner<'a>(visitor: &Visitor, name: &'a Option<String>) -> Reply<Joiner<'a>> {
    match (visitor.0, name) {
        (Some(member), _) => Ok(Joiner::Known(member)),
        (None, Some(name)) => Ok(Joiner::New(name)),
        (None, None) => Err(Refusal(
            StatusCode::BAD_REQUEST,
            "say what people should call you".into(),
        )),
    }
}

#[derive(Serialize)]
struct Invitation {
    potluck: String,
    slug: String,
    members: usize,
    door: Door,
    /// The visitor's name, if the browser is signed in.
    you: Option<String>,
}

/// What an invite's page shows before anybody has joined.
async fn invite(
    State(app): State<App>,
    visitor: Visitor,
    Path(invite): Path<String>,
) -> Reply<Json<Invitation>> {
    let pool = app.pool();
    let potluck = pool
        .store
        .potluck_by_invite(&invite)?
        .context("no potluck has that invite. An admin may have changed it")?;
    let you = match visitor.0 {
        Some(member) => Some(pool.store.member_name(member)?),
        None => None,
    };

    Ok(Json(Invitation {
        members: pool.store.memberships(potluck.id, now())?.len(),
        door: potluck.door,
        potluck: potluck.name,
        slug: potluck.slug,
        you,
    }))
}

#[derive(Serialize, Deserialize)]
struct Code {
    code: String,
}

#[derive(Serialize)]
struct NewCode {
    code: String,
    /// The code's link as an SVG, for a phone's camera.
    qr: String,
}

async fn make_code(State(app): State<App>, visitor: Visitor) -> Reply<Json<NewCode>> {
    let member = visitor.member()?;
    let code = app.pool().make_code(member, now());
    let qr = qr(&format!("{}/code/{code}", app.url));
    Ok(Json(NewCode { code, qr }))
}

/// A picture of a link. A link too long for one gets none, and the page
/// still shows its text.
fn qr(link: &str) -> String {
    const PIXELS: u32 = 200;
    QrCode::new(link)
        .map(|code| {
            code.render::<svg::Color>()
                .min_dimensions(PIXELS, PIXELS)
                .build()
        })
        .unwrap_or_default()
}

async fn sign_in(State(app): State<App>, Json(body): Json<Code>) -> Reply<Response> {
    let mut pool = app.pool();
    let member = pool.redeem(&body.code, now())?;
    signed_in(&app, &pool, member, serde_json::json!({}))
}

// The member's own page.

#[derive(Serialize)]
struct Me {
    name: String,
    machines: Vec<MachineView>,
    potlucks: Vec<MyPotluck>,
    /// The names of those that have not let the member in yet.
    waiting: Vec<String>,
}

#[derive(Serialize)]
struct MyPotluck {
    name: String,
    slug: String,
    invite: String,
    admin: bool,
    credit: f64,
    brought: f64,
    eaten: f64,
    standby: f64,
}

#[derive(Serialize)]
struct MachineView {
    key: String,
    name: String,
    owner: String,
    /// Whether the machine is the visitor's own.
    yours: bool,
    online: bool,
    paused: bool,
    /// When the machine last left or came.
    seen: i64,
    /// While online: since when, and how many seconds ago it last answered.
    since: Option<i64>,
    heard_ago: Option<i64>,
    offer: Option<Offer>,
    /// The builds under way there.
    building: Vec<String>,
    /// On a potluck's page: what the machine has built for that potluck.
    made: Option<Made>,
}

async fn me(State(app): State<App>, visitor: Visitor) -> Reply<Json<Me>> {
    let member = visitor.member()?;
    let pool = app.pool();
    let now = now();

    let mut potlucks = Vec::new();
    for potluck in pool.store.potlucks(member)? {
        let membership = membership(&pool, &potluck, member)?;
        let tally = pool.store.tally(potluck.id, member, BOARD_DAYS, now)?;
        potlucks.push(MyPotluck {
            name: potluck.name,
            slug: potluck.slug,
            invite: potluck.invite,
            admin: membership.role == Role::Admin,
            credit: membership.credit,
            brought: tally.brought,
            eaten: tally.eaten,
            standby: tally.standby,
        });
    }

    let waiting = pool.store.knocked_at(member)?;
    Ok(Json(Me {
        waiting: waiting.into_iter().map(|potluck| potluck.name).collect(),
        name: pool.store.member_name(member)?,
        machines: machines(&pool, member, member)?,
        potlucks,
    }))
}

/// A member's machines, as `visitor` sees them.
fn machines(pool: &Pool, owner: MemberId, visitor: MemberId) -> anyhow::Result<Vec<MachineView>> {
    let name = pool.store.member_name(owner)?;
    let mut views = Vec::new();
    for machine in pool.store.machines(owner)? {
        let online = pool.online.get(&machine.key);
        let mut building = Vec::new();
        for (id, running) in &pool.running {
            if running.worker == machine.key
                && let Some(job) = pool.store.job(*id)?
            {
                building.push(label(&job.derivation));
            }
        }
        building.sort();

        views.push(MachineView {
            key: machine.key.to_string(),
            name: machine.name,
            owner: name.clone(),
            yours: owner == visitor,
            online: online.is_some(),
            paused: machine.paused,
            seen: machine.seen,
            since: online.map(|online| online.since),
            heard_ago: online.map(|online| crate::now() - online.heard),
            offer: online.and_then(|online| online.offer.clone()),
            building,
            made: None,
        });
    }
    Ok(views)
}

#[derive(Deserialize)]
struct Pause {
    key: EndpointId,
    paused: bool,
}

async fn pause_machine(
    State(app): State<App>,
    visitor: Visitor,
    Json(body): Json<Pause>,
) -> Reply<Json<()>> {
    let mut pool = app.pool();
    own_machine(&pool, &visitor, body.key)?;
    pool.pause_machine(body.key, body.paused)?;
    Ok(Json(()))
}

#[derive(Deserialize)]
struct TheMachine {
    key: EndpointId,
}

async fn remove_machine(
    State(app): State<App>,
    visitor: Visitor,
    Json(body): Json<TheMachine>,
) -> Reply<Json<()>> {
    let mut pool = app.pool();
    own_machine(&pool, &visitor, body.key)?;
    pool.remove_machine(body.key, now())?;
    Ok(Json(()))
}

fn own_machine(pool: &Pool, visitor: &Visitor, key: EndpointId) -> Reply<()> {
    let member = visitor.member()?;
    let owner = pool.store.machine(key)?.map(|machine| machine.member);
    if owner != Some(member) {
        return Err(Refusal(
            StatusCode::FORBIDDEN,
            "that is not your machine".into(),
        ));
    }
    Ok(())
}

// A potluck's page.

#[derive(Serialize)]
#[serde(untagged)]
enum PotluckPage {
    Inside(Box<PotluckView>),
    /// All that somebody sees who has not been let in.
    Waiting {
        name: String,
        waiting: bool,
        you: String,
    },
}

#[derive(Serialize)]
struct PotluckView {
    listing: Listing,
    door: Door,
    /// Who waits to be let in, and whether the visitor can let them.
    knocks: Vec<Knock>,
    opens: bool,
    name: String,
    slug: String,
    invite: String,
    you: String,
    admin: bool,
    now: i64,
    days: Vec<Day>,
    machines: Vec<MachineView>,
    jobs: Vec<JobView>,
    queue: Vec<QueueView>,
    members: Vec<MemberView>,
}

#[derive(Serialize)]
struct JobView {
    id: u64,
    derivation: String,
    name: String,
    /// The derivations it needed, by their paths.
    inputs: Vec<String>,
    system: String,
    client: String,
    worker: String,
    owner: String,
    placed: i64,
    started: Option<i64>,
    ended: Option<i64>,
    /// In CPU-seconds of the reference machine.
    cost: Option<f64>,
    outcome: Option<String>,
}

#[derive(Serialize)]
struct QueueView {
    name: String,
    derivation: String,
    inputs: Vec<String>,
    system: String,
    member: String,
    credit: f64,
    since: i64,
}

#[derive(Serialize)]
struct MemberView {
    id: MemberId,
    name: String,
    admin: bool,
    you: bool,
    /// The names of all of the member's machines, online or not.
    machines: Vec<String>,
    credit: f64,
    brought: f64,
    eaten: f64,
    standby: f64,
}

async fn potluck(
    State(app): State<App>,
    visitor: Visitor,
    Path(slug): Path<String>,
) -> Reply<Json<PotluckPage>> {
    let member = visitor.member()?;
    let pool = app.pool();
    let now = now();

    let knocked = pool.store.knocked_at(member)?;
    if let Some(potluck) = knocked.into_iter().find(|one| one.slug == slug) {
        return Ok(Json(PotluckPage::Waiting {
            name: potluck.name,
            waiting: true,
            you: pool.store.member_name(member)?,
        }));
    }

    let (potluck, membership) = enter(&pool, &slug, member)?;

    let mut members = Vec::new();
    let mut all_machines = Vec::new();
    for one in pool.store.memberships(potluck.id, now)? {
        let tally = pool.store.tally(potluck.id, one.member, BOARD_DAYS, now)?;
        let mut names = Vec::new();
        for mut view in machines(&pool, one.member, member)? {
            names.push(view.name.clone());
            // A machine is at the table while it takes builds.
            let key: EndpointId = view.key.parse().context("a key")?;
            let machine = pool.store.machine(key)?.context("a machine")?;
            let here = pool.store.potlucks_of_machine(&machine)?;
            if view.offer.is_some() && here.contains(&potluck.id) {
                view.made = Some(pool.store.made(key, potluck.id)?);
                all_machines.push(view);
            }
        }
        members.push(MemberView {
            id: one.member,
            name: one.name,
            admin: one.role == Role::Admin,
            you: one.member == member,
            machines: names,
            credit: one.credit,
            brought: tally.brought,
            eaten: tally.eaten,
            standby: tally.standby,
        });
    }

    let mut jobs = Vec::new();
    for job in pool.store.recent_jobs(potluck.id, JOBS_SHOWN)? {
        jobs.push(JobView {
            id: job.id,
            name: label(&job.derivation),
            derivation: job.derivation,
            inputs: job.inputs,
            system: job.system,
            client: pool.store.member_name(job.client)?,
            worker: job.worker_name,
            owner: pool.store.member_name(job.owner)?,
            placed: job.placed,
            started: job.started,
            ended: job.ended,
            cost: job.cpu_seconds.map(|seconds| seconds * job.speed),
            outcome: job.outcome,
        });
    }

    let mut queue = Vec::new();
    for asked in pool.waiting(now) {
        let Some(member) = members.iter().find(|one| one.id == asked.member) else {
            continue;
        };
        queue.push(QueueView {
            name: label(&asked.build.derivation),
            derivation: asked.build.derivation.clone(),
            inputs: asked.build.inputs.clone(),
            system: asked.build.system.clone(),
            member: member.name.clone(),
            credit: member.credit,
            since: asked.first,
        });
    }
    // The order in which a free slot is given out.
    queue.sort_by(|a, b| b.credit.total_cmp(&a.credit));

    Ok(Json(PotluckPage::Inside(Box::new(PotluckView {
        listing: potluck.listing,
        door: potluck.door,
        knocks: pool.store.knocks(potluck.id)?,
        opens: opens(&potluck, &membership),
        you: membership.name,
        admin: membership.role == Role::Admin,
        name: potluck.name,
        slug: potluck.slug,
        invite: potluck.invite,
        now,
        days: pool.store.days(potluck.id, CHART_DAYS, now)?,
        machines: all_machines,
        jobs,
        queue,
        members,
    }))))
}

#[derive(Serialize)]
struct DayView {
    machines: Vec<MachineDay>,
    clients: Vec<ClientDay>,
}

/// One bar of the chart, opened.
async fn day(
    State(app): State<App>,
    visitor: Visitor,
    Path((slug, day)): Path<(String, i64)>,
) -> Reply<Json<DayView>> {
    let pool = app.pool();
    let (potluck, _) = enter(&pool, &slug, visitor.member()?)?;
    if !(0..=now() / DAY).contains(&day) {
        return Err(Refusal(
            StatusCode::NOT_FOUND,
            "there is no such day".into(),
        ));
    }

    Ok(Json(DayView {
        machines: pool.store.day_by_machine(potluck.id, day)?,
        clients: pool.store.day_by_client(potluck.id, day)?,
    }))
}

/// A potluck is there for its members alone. For anybody else it does
/// not exist.
fn enter(pool: &Pool, slug: &str, member: MemberId) -> Reply<(Potluck, Membership)> {
    let missing = || {
        Refusal(
            StatusCode::NOT_FOUND,
            "you are in no potluck of that name".into(),
        )
    };
    let potluck = pool.store.potluck_by_slug(slug)?.ok_or_else(missing)?;
    let membership = pool
        .store
        .membership(potluck.id, member, now())?
        .ok_or_else(missing)?;
    Ok((potluck, membership))
}

fn membership(pool: &Pool, potluck: &Potluck, member: MemberId) -> Reply<Membership> {
    enter(pool, &potluck.slug, member).map(|(_, membership)| membership)
}

fn as_admin(pool: &Pool, slug: &str, visitor: &Visitor) -> Reply<Potluck> {
    let (potluck, membership) = enter(pool, slug, visitor.member()?)?;
    if membership.role != Role::Admin {
        return Err(Refusal(
            StatusCode::FORBIDDEN,
            "only an admin can do that".into(),
        ));
    }
    Ok(potluck)
}

/// Whether a member may let people in.
fn opens(potluck: &Potluck, membership: &Membership) -> bool {
    potluck.door != Door::Admins || membership.role == Role::Admin
}

fn as_opener(pool: &Pool, slug: &str, visitor: &Visitor) -> Reply<Potluck> {
    let (potluck, membership) = enter(pool, slug, visitor.member()?)?;
    if !opens(&potluck, &membership) {
        return Err(Refusal(
            StatusCode::FORBIDDEN,
            "only an admin lets people in here".into(),
        ));
    }
    Ok(potluck)
}

async fn let_in(
    State(app): State<App>,
    visitor: Visitor,
    Path(slug): Path<String>,
    Json(body): Json<TheMember>,
) -> Reply<Json<()>> {
    let mut pool = app.pool();
    let potluck = as_opener(&pool, &slug, &visitor)?;
    pool.let_in(potluck.id, body.member, now())?;
    Ok(Json(()))
}

async fn turn_away(
    State(app): State<App>,
    visitor: Visitor,
    Path(slug): Path<String>,
    Json(body): Json<TheMember>,
) -> Reply<Json<()>> {
    let mut pool = app.pool();
    let potluck = as_opener(&pool, &slug, &visitor)?;
    pool.turn_away(potluck.id, body.member)?;
    Ok(Json(()))
}

#[derive(Deserialize)]
struct SetDoor {
    door: Door,
}

async fn door(
    State(app): State<App>,
    visitor: Visitor,
    Path(slug): Path<String>,
    Json(body): Json<SetDoor>,
) -> Reply<Json<()>> {
    let mut pool = app.pool();
    let potluck = as_admin(&pool, &slug, &visitor)?;
    pool.set_door(potluck.id, body.door)?;
    Ok(Json(()))
}

async fn rotate(
    State(app): State<App>,
    visitor: Visitor,
    Path(slug): Path<String>,
) -> Reply<Json<()>> {
    let mut pool = app.pool();
    let potluck = as_admin(&pool, &slug, &visitor)?;
    pool.rotate(&potluck)?;
    Ok(Json(()))
}

/// What the front page says about everybody.
#[derive(Clone, Serialize)]
struct Everybody {
    totals: Totals,
    listed: Vec<Listed>,
}

/// The public list, as it was made for a visitor a moment ago.
#[derive(Default)]
pub struct KeptList(Option<(Time, Everybody)>);

/// For anybody, signed in or not. Every visitor of the front page asks,
/// and the answer goes through all that is listed.
async fn listed(State(app): State<App>) -> Reply<Json<Everybody>> {
    let now = now();
    let mut kept = app.listed();
    if let Some((made, everybody)) = &kept.0
        && now - made < LISTED_LASTS
    {
        return Ok(Json(everybody.clone()));
    }

    let pool = app.pool();
    let mut listed = pool.listed(now)?;
    listed.truncate(LISTED_SHOWN);
    let everybody = Everybody {
        totals: pool.totals(now)?,
        listed,
    };
    kept.0 = Some((now, everybody.clone()));
    Ok(Json(everybody))
}

#[derive(Deserialize)]
struct SetListing {
    listing: Listing,
}

async fn listing(
    State(app): State<App>,
    visitor: Visitor,
    Path(slug): Path<String>,
    Json(body): Json<SetListing>,
) -> Reply<Json<()>> {
    let pool = app.pool();
    let potluck = as_admin(&pool, &slug, &visitor)?;
    pool.set_listing(potluck.id, body.listing)?;
    drop(pool);
    // Whoever wants off the list is off at once.
    *app.listed() = KeptList::default();
    Ok(Json(()))
}

#[derive(Deserialize)]
struct Promote {
    member: MemberId,
    admin: bool,
}

async fn admin(
    State(app): State<App>,
    visitor: Visitor,
    Path(slug): Path<String>,
    Json(body): Json<Promote>,
) -> Reply<Json<()>> {
    let mut pool = app.pool();
    let potluck = as_admin(&pool, &slug, &visitor)?;
    let role = if body.admin {
        Role::Admin
    } else {
        Role::Member
    };
    pool.set_role(potluck.id, body.member, role)?;
    Ok(Json(()))
}

#[derive(Deserialize)]
struct TheMember {
    member: MemberId,
}

/// Admins remove anybody, and everybody can leave.
async fn remove_member(
    State(app): State<App>,
    visitor: Visitor,
    Path(slug): Path<String>,
    Json(body): Json<TheMember>,
) -> Reply<Json<()>> {
    let mut pool = app.pool();
    let potluck = if visitor.member()? == body.member {
        enter(&pool, &slug, body.member)?.0
    } else {
        as_admin(&pool, &slug, &visitor)?
    };
    pool.remove_member(potluck.id, body.member, now())?;
    Ok(Json(()))
}

async fn bar_machine(
    State(app): State<App>,
    visitor: Visitor,
    Path(slug): Path<String>,
    Json(body): Json<TheMachine>,
) -> Reply<Json<()>> {
    let mut pool = app.pool();
    let potluck = as_admin(&pool, &slug, &visitor)?;
    pool.bar_machine(potluck.id, body.key, now())?;
    Ok(Json(()))
}

/// Tells a page that something changed. The page asks for the rest, so
/// that nothing is sent here that the page may not see.
async fn events(
    State(app): State<App>,
    visitor: Visitor,
) -> Reply<Sse<impl Stream<Item = Result<Event, Infallible>>>> {
    let member = visitor.member()?;
    let changes = BroadcastStream::new(app.pool().changes());
    let mut potlucks = potlucks_of(&app, member)?;

    let mut concerns = move |change: Change| {
        if change.member == Some(member) {
            // The member may have joined another potluck, or left one.
            potlucks = potlucks_of(&app, member).unwrap_or_default();
            return true;
        }
        change.potlucks.iter().any(|one| potlucks.contains(one))
    };
    let news = || Ok(Event::default().data("changed"));
    let later = changes.filter_map(move |change| {
        // Whoever is too far behind has missed something.
        let told = change.map_or(true, &mut concerns);
        ready(told.then(news))
    });

    // A page that connects again may have missed something, too.
    let events = stream::once(ready(news())).chain(later);
    Ok(Sse::new(events).keep_alive(KeepAlive::default()))
}

fn potlucks_of(app: &App, member: MemberId) -> anyhow::Result<BTreeSet<PotluckId>> {
    let potlucks = app.pool().store.potlucks(member)?;
    Ok(potlucks.iter().map(|potluck| potluck.id).collect())
}

/// What people call a derivation: its file name, without the hash.
fn label(derivation: &str) -> String {
    let file = derivation.rsplit('/').next().unwrap_or(derivation);
    let file = file.strip_suffix(".drv").unwrap_or(file);
    match file.split_once('-') {
        Some((_, name)) => name.to_string(),
        None => file.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // A store path is shown by its name, and a path with no hash as is.
    #[test]
    fn a_derivation_is_shown_by_its_name() {
        assert_eq!(label("/nix/store/abc123-hello-2.12.drv"), "hello-2.12");
        assert_eq!(label("plain"), "plain");
    }
}
