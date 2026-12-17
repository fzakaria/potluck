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
    extract::{Request, State},
    http::{HeaderName, HeaderValue, Method, header::HOST},
    middleware::{self, Next},
    response::{IntoResponse, Redirect, Response},
    routing::any,
};
use clap::Parser;
use pool::Pool;
use store::{Store, Time};
use tokio::{net::TcpListener, time};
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
    /// The directory with the pages.
    #[arg(long, env = "POTLUCK_SITE")]
    site: PathBuf,
}

#[derive(Clone)]
pub struct App {
    pool: Arc<Mutex<Pool>>,
    listed: Arc<Mutex<web::KeptList>>,
    url: Arc<str>,
}

impl App {
    /// The pool is one lock. Nothing waits while holding it, and a panic
    /// in the middle of a change is a reason to stop.
    pub fn pool(&self) -> MutexGuard<'_, Pool> {
        self.pool.lock().expect("the pool is not poisoned")
    }

    /// Never taken while holding the pool.
    pub fn listed(&self) -> MutexGuard<'_, web::KeptList> {
        self.listed.lock().expect("the list is not poisoned")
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
        listed: Arc::default(),
        url: cli.url.trim_end_matches('/').into(),
    };

    tokio::spawn(tick(app.clone()));

    // A page's path names what it shows, and the same file shows any.
    let page = |name: &str| ServeFile::new(cli.site.join(name));
    let pages = ServeDir::new(&cli.site).append_index_html_on_directories(true);
    let router = Router::new()
        .nest("/api", web::routes())
        .route(potluck_protocol::SOCKET_PATH, any(socket::open))
        .route_service("/p/{slug}", page("potluck.html"))
        .route_service("/join/{invite}", page("join.html"))
        .route_service("/code/{code}", page("code.html"))
        .route_service("/me", page("me.html"))
        .route_service("/how", page("how.html"))
        .fallback_service(pages)
        .layer(middleware::from_fn_with_state(app.clone(), to_our_address))
        .layer(header("referrer-policy", "no-referrer"))
        // Every file in the Nix store is from 1970, so a browser that
        // asked whether a page is newer would be told no for ever.
        .layer(header("cache-control", "no-store"))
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

/// A coordinator can be reached by an address it had before. Pages go to
/// the one it has now. Machines stay where they are, as they speak to the
/// API and would gain nothing.
async fn to_our_address(State(app): State<App>, request: Request, next: Next) -> Response {
    let host = request
        .headers()
        .get(HOST)
        .and_then(|host| host.to_str().ok());
    let page = request.method() == Method::GET && !request.uri().path().starts_with("/api/");
    match elsewhere(&app.url, host, &request.uri().to_string()) {
        Some(address) if page => Redirect::permanent(&address).into_response(),
        _ => next.run(request).await,
    }
}

/// Where a page is, if `host` is not the one it is at. Only an address with
/// HTTPS is somebody's public one, and others are for trying things out.
fn elsewhere(url: &str, host: Option<&str>, path: &str) -> Option<String> {
    let ours = url.strip_prefix("https://")?;
    (host? != ours).then(|| format!("{url}{path}"))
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

#[cfg(test)]
mod tests {
    use super::*;

    // A page at an old address is sent to the same page at the new one. The
    // right address, and one without HTTPS, are left alone.
    #[test]
    fn an_old_address_leads_to_the_new_one() {
        let url = "https://new.example";
        let went = elsewhere(url, Some("old.example"), "/code/abc?x=1");
        assert_eq!(went.unwrap(), "https://new.example/code/abc?x=1");
        assert_eq!(elsewhere(url, Some("new.example"), "/"), None);
        assert_eq!(
            elsewhere("http://localhost:1", Some("127.0.0.1:1"), "/"),
            None
        );
    }
}
