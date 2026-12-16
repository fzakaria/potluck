//! The coordinator. It knows who is in which potluck, decides who builds
//! what, keeps the ledger, and serves the pages. Builds go from machine
//! to machine and never pass through here.

mod credit;
mod pool;
mod schedule;
mod socket;
mod store;
mod web;

use std::{
    net::SocketAddr,
    path::PathBuf,
    sync::{Arc, Mutex, MutexGuard},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use anyhow::{Context, Result};
use axum::{
    Router,
    http::{HeaderName, HeaderValue, header::CACHE_CONTROL},
    routing::any,
};
use clap::Parser;
use pool::Pool;
use store::{Store, Time};
use tokio::{net::TcpListener, time};
use tower::ServiceBuilder;
use tower_http::{
    services::{ServeDir, ServeFile},
    set_header::SetResponseHeaderLayer,
};

/// How often to pay the machines that are ready.
const TICK: Duration = Duration::from_secs(10);

#[derive(Parser)]
#[command(version, about = "Coordinate potlucks and serve their pages")]
struct Cli {
    #[arg(long, env = "POTLUCK_LISTEN", default_value = "127.0.0.1:8080")]
    listen: SocketAddr,
    /// The address people use, as in `https://potluck.example`.
    #[arg(long, env = "POTLUCK_URL", default_value = "http://127.0.0.1:8080")]
    url: String,
    /// The SQLite file.
    #[arg(long, env = "POTLUCK_DATABASE", default_value = "potluck.db")]
    database: PathBuf,
    /// The relay that tabs meet their clients on. The default is n0's
    /// public ones.
    #[arg(long, env = "POTLUCK_RELAY")]
    relay: Option<String>,
    /// The directory with the pages.
    #[arg(long, env = "POTLUCK_SITE")]
    site: PathBuf,
}

#[derive(Clone)]
pub struct App {
    pool: Arc<Mutex<Pool>>,
    url: Arc<str>,
    relay: Option<Arc<str>>,
}

impl App {
    /// The pool is one lock. Nothing waits while holding it, and a panic
    /// in the middle of a change is a reason to stop.
    pub fn pool(&self) -> MutexGuard<'_, Pool> {
        self.pool.lock().expect("the pool is not poisoned")
    }
}

pub fn now() -> Time {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_secs() as Time)
}

#[tokio::main]
async fn main() -> Result<()> {
    let cli = Cli::parse();
    let store = Store::open(&cli.database)
        .with_context(|| format!("opening {}", cli.database.display()))?;
    let app = App {
        pool: Arc::new(Mutex::new(Pool::new(store, now())?)),
        url: cli.url.trim_end_matches('/').into(),
        relay: cli.relay.map(Arc::from),
    };

    tokio::spawn(tick(app.clone()));

    // A page's path names what it shows, and the same file shows any.
    let page = |name: &str| ServeFile::new(cli.site.join(name));
    let pages = ServeDir::new(&cli.site).append_index_html_on_directories(true);
    // The directories in here are named after what is in them.
    let assets = ServiceBuilder::new()
        .layer(header(
            "cache-control",
            "public, max-age=31536000, immutable",
        ))
        .service(ServeDir::new(cli.site.join("assets")));
    let router = Router::new()
        .nest("/api", web::routes())
        .route(potluck_protocol::SOCKET_PATH, any(socket::open))
        .route_service("/p/{slug}", page("potluck.html"))
        .route_service("/join/{invite}", page("join.html"))
        .route_service("/code/{code}", page("code.html"))
        .route_service("/me", page("me.html"))
        .route_service("/tab", page("tab.html"))
        .route_service("/how", page("how.html"))
        .nest_service("/assets", assets)
        .fallback_service(pages)
        // The guest in a tab needs memory that its threads share, which
        // browsers give only to an isolated page.
        .layer(header("cross-origin-opener-policy", "same-origin"))
        .layer(header("cross-origin-embedder-policy", "require-corp"))
        .layer(header("referrer-policy", "no-referrer"))
        // Every file in the Nix store is from 1970, so a browser that
        // asked whether a page is newer would be told no for ever.
        .layer(SetResponseHeaderLayer::if_not_present(
            CACHE_CONTROL,
            HeaderValue::from_static("no-store"),
        ))
        .with_state(app);

    let listener = TcpListener::bind(cli.listen).await?;
    eprintln!("listening on {}", listener.local_addr()?);
    axum::serve(listener, router).await?;
    Ok(())
}

fn header(name: &'static str, value: &'static str) -> SetResponseHeaderLayer<HeaderValue> {
    SetResponseHeaderLayer::overriding(
        HeaderName::from_static(name),
        HeaderValue::from_static(value),
    )
}

async fn tick(app: App) {
    let mut interval = time::interval(TICK);
    let mut last = Instant::now();
    loop {
        interval.tick().await;
        let elapsed = last.elapsed().as_secs_f64();
        last = Instant::now();
        if let Err(error) = app.pool().tick(now(), elapsed) {
            eprintln!("the clock's work failed: {error:#}");
        }
    }
}
