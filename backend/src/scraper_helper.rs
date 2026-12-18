//! Background scraper helpers that spawn chromedriver-based sync tasks.
//!
//! Each sync runs on a dedicated OS thread with its own tokio runtime to
//! work around rusqlite's `!Send` constraint on `&Connection`.

use std::collections::VecDeque;
use std::sync::Arc;
use std::time::Duration;
use thirtyfour::CapabilitiesHelper;
use thirtyfour::ChromiumLikeCapabilities;
use thirtyfour::manager::BrowserKind;
use tokio::sync::watch;

use crate::AppState;

/// How often (in seconds) to re-scan and re-sync.
const SYNC_INTERVAL_SECS: u64 = 6 * 3600; // 6 hours
/// Default concurrent WebDriver workers for parallel syncing.
const DEFAULT_CONCURRENT_SYNCS: usize = 5;
/// Recycle a worker's browser after this many jobs to keep memory bounded.
const MAX_JOBS_PER_DRIVER: usize = 40;
/// Staleness threshold for incremental re-sync (minutes).
const STALE_MINUTES: i64 = 120;
/// Max concurrent image downloads per chapter during pre-warming.
const WARM_PER_CHAPTER: usize = 6;
/// Global cap on concurrent image downloads across all chapters.
const WARM_GLOBAL_PERMITS: usize = 8;

fn scraper_concurrency() -> usize {
    std::env::var("SCRAPER_CONCURRENCY")
        .ok()
        .and_then(|v| v.parse::<usize>().ok())
        .unwrap_or(DEFAULT_CONCURRENT_SYNCS)
        .clamp(1, 12)
}

/// `SCRAPER_CHAPTER_BATCH` if set to a positive value, else `None` to loop
/// batches until no unscraped chapters remain.
fn scraper_chapter_batch() -> Option<i64> {
    std::env::var("SCRAPER_CHAPTER_BATCH")
        .ok()
        .and_then(|v| v.parse::<i64>().ok())
        .filter(|&n| n > 0)
}

/// Global semaphore bounding total concurrent image downloads during warming.
static WARM_SEMAPHORE: std::sync::LazyLock<Arc<tokio::sync::Semaphore>> =
    std::sync::LazyLock::new(|| Arc::new(tokio::sync::Semaphore::new(WARM_GLOBAL_PERMITS)));

/// Weak reference to the app state, set when the sync loop starts, so
/// on-demand `spawn_job` tasks can warm images without holding a strong ref.
static APP_STATE_WEAK: std::sync::LazyLock<std::sync::Mutex<Option<std::sync::Weak<AppState>>>> =
    std::sync::LazyLock::new(|| std::sync::Mutex::new(None));

/// Shutdown broadcast receiver, set when the sync loop starts so on-demand
/// `run_job` tasks (each on its own OS thread) observe shutdown the same way
/// pool workers do.
static SHUTDOWN_RX: std::sync::LazyLock<std::sync::Mutex<Option<watch::Receiver<bool>>>> =
    std::sync::LazyLock::new(|| std::sync::Mutex::new(None));

/// Shutdown receiver for scraper threads that did not inherit one, or a
/// never-firing receiver when the sync loop never started.
fn current_shutdown_rx() -> watch::Receiver<bool> {
    SHUTDOWN_RX
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone()
        .unwrap_or_else(|| watch::channel(false).1)
}

/// True when an error message indicates the WebDriver session or chromedriver
/// process died (connection refused, invalid session, timeout, etc.).
fn is_driver_dead_error(msg: &str) -> bool {
    let lower = msg.to_lowercase();
    [
        "error sending request for url",
        "connection refused",
        "connection reset",
        "broken pipe",
        "invalid session id",
        "session deleted",
        "timed out",
        "timeout",
        "chrome not reachable",
        "disconnected",
    ]
    .iter()
    .any(|pat| lower.contains(pat))
}

fn app_state() -> Option<Arc<AppState>> {
    APP_STATE_WEAK
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .as_ref()
        .and_then(|w| w.upgrade())
}

// ── Chrome / WebDriver helpers ──

/// Create Chrome capabilities tuned for fast headless DOM scraping, applying
/// any extra CLI flags from `CHROMIUM_FLAGS` (e.g. for Docker).
pub(crate) fn build_chrome_caps() -> thirtyfour::ChromeCapabilities {
    let mut caps = thirtyfour::DesiredCapabilities::chrome();
    // Resolve navigation on DOMContentLoaded instead of waiting for stalled
    // third-party ad/tracker scripts (prevents renderer timeout errors).
    let _ = caps.set_page_load_strategy(thirtyfour::PageLoadStrategy::Eager);
    let user_flags = std::env::var("CHROMIUM_FLAGS").unwrap_or_default();
    let has_headless = user_flags
        .split_whitespace()
        .any(|f| f.starts_with("--headless"));

    // Fast headless defaults: adapters only parse HTML/DOM attributes and never
    // need Chrome to download/decode remote images or extensions.
    if !has_headless {
        let _ = caps.add_arg("--headless=new");
    }
    for flag in [
        "--disable-gpu",
        "--disable-extensions",
        "--no-first-run",
        "--disable-background-networking",
        "--blink-settings=imagesEnabled=false",
    ] {
        let _ = caps.add_arg(flag);
    }

    for flag in user_flags.split_whitespace() {
        let _ = caps.add_arg(flag);
    }
    caps
}

/// Serializes the one-time chromedriver binary resolution so concurrent
/// workers don't race network lookups to googlechromelabs.github.io.
static DRIVER_RESOLVE_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// Cached path to the resolved chromedriver binary. Once set, all subsequent
/// `create_webdriver` calls use `driver_binary` to skip all network lookups.
static RESOLVED_DRIVER_PATH: std::sync::OnceLock<std::path::PathBuf> = std::sync::OnceLock::new();

/// Launch a WebDriver session, retrying transient startup failures (driver
/// not ready in time, connection refused, timeouts) up to 2 times with
/// 1s/2s backoff.
async fn launch_with_retry<F, Fut>(
    mut launch: F,
) -> thirtyfour::error::WebDriverResult<thirtyfour::WebDriver>
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = thirtyfour::error::WebDriverResult<thirtyfour::WebDriver>>,
{
    let mut last_err = None;
    for attempt in 0..3u32 {
        match launch().await {
            Ok(driver) => return Ok(driver),
            Err(e) => {
                let msg = e.to_string().to_lowercase();
                let transient = [
                    "did not become ready",
                    "timed out",
                    "timeout",
                    "connection refused",
                    "error sending request",
                ]
                .iter()
                .any(|pat| msg.contains(pat));
                if transient && attempt < 2 {
                    let backoff = Duration::from_secs(1 << attempt);
                    tracing::warn!(
                        "WebDriver launch attempt {} failed (transient), retrying in {:?}: {}",
                        attempt + 1,
                        backoff,
                        e
                    );
                    tokio::time::sleep(backoff).await;
                    last_err = Some(e);
                    continue;
                }
                return Err(e);
            }
        }
    }
    Err(last_err.expect("loop always returns or sets last_err"))
}

pub(crate) async fn create_webdriver(
    caps: thirtyfour::ChromeCapabilities,
) -> thirtyfour::error::WebDriverResult<thirtyfour::WebDriver> {
    // When CHROMEDRIVER_PATH is explicitly set (e.g. Docker), honor it offline.
    if let Ok(path) = std::env::var("CHROMEDRIVER_PATH")
        && !path.trim().is_empty()
    {
        let path = std::path::PathBuf::from(path);
        return launch_with_retry(|| {
            let path = path.clone();
            let caps = caps.clone();
            async move {
                let manager = thirtyfour::manager::WebDriverManager::builder()
                    .driver_binary(BrowserKind::Chrome, path)
                    .offline()
                    .build();
                manager.launch(caps).await
            }
        })
        .await;
    }

    // Fast path: reuse the already-resolved binary path, skipping all
    // network lookups to googlechromelabs.github.io.
    if let Some(path) = RESOLVED_DRIVER_PATH.get() {
        let path = path.clone();
        return launch_with_retry(|| {
            let path = path.clone();
            let caps = caps.clone();
            async move {
                let manager = thirtyfour::manager::WebDriverManager::builder()
                    .driver_binary(BrowserKind::Chrome, path)
                    .build();
                manager.launch(caps).await
            }
        })
        .await;
    }

    // First resolution: serialize so only one worker hits the network.
    let _guard = DRIVER_RESOLVE_LOCK.lock().await;

    // Double-check after acquiring the lock — another worker may have resolved.
    if let Some(path) = RESOLVED_DRIVER_PATH.get() {
        let path = path.clone();
        return launch_with_retry(|| {
            let path = path.clone();
            let caps = caps.clone();
            async move {
                let manager = thirtyfour::manager::WebDriverManager::builder()
                    .driver_binary(BrowserKind::Chrome, path)
                    .build();
                manager.launch(caps).await
            }
        })
        .await;
    }

    // First resolution: launch once to resolve + download the driver,
    // capturing the binary path from status events so later workers skip
    // the network lookup.
    let captured: Arc<std::sync::Mutex<Option<std::path::PathBuf>>> =
        Arc::new(std::sync::Mutex::new(None));
    let driver = launch_with_retry(|| {
        let captured = captured.clone();
        let caps = caps.clone();
        async move {
            let manager = thirtyfour::manager::WebDriverManager::builder()
                .on_status(move |status| {
                    use thirtyfour::manager::Status;
                    let path = match status {
                        Status::DriverCacheHit { path, .. }
                        | Status::DriverArchiveExtracted { path, .. } => Some(path.clone()),
                        _ => None,
                    };
                    if let Some(p) = path {
                        *captured.lock().unwrap() = Some(p);
                    }
                })
                .build();
            manager.launch(caps).await
        }
    })
    .await?;
    if let Some(path) = captured.lock().unwrap().take() {
        let _ = RESOLVED_DRIVER_PATH.set(path);
    }
    Ok(driver)
}

// ── DB connection ──

/// Open a dedicated read-write connection for a background scraper task.
pub(crate) fn open_db() -> rusqlite::Result<rusqlite::Connection> {
    let path = mangaread_core::db::database_path();
    let conn = rusqlite::Connection::open(&path)?;
    conn.execute_batch(
        "PRAGMA journal_mode = WAL;
         PRAGMA synchronous = NORMAL;
         PRAGMA busy_timeout = 10000;
         PRAGMA cache_size = -16000;
         PRAGMA temp_store = MEMORY;",
    )?;
    Ok(conn)
}

// ── Scraper runner ──

/// Spawn a scraper future on a dedicated OS thread.
///
/// We use `std::thread::spawn` + a private tokio runtime because the scraper
/// methods hold `&Connection` across `.await` points, and `&Connection` is
/// not `Send` (rusqlite uses `RefCell` internally).
fn spawn_scraper<F, R>(f: F)
where
    F: FnOnce() -> R + Send + 'static,
    R: std::future::Future<Output = ()> + 'static,
{
    std::thread::spawn(move || {
        let rt = tokio::runtime::Runtime::new().expect("bg rt");
        rt.block_on(f());
    });
}

/// Build an engine over every registered source.
pub(crate) fn build_engine() -> scraper::engine::ScraperEngine {
    scraper::engine::ScraperEngine::from_adapters(scraper::adapters::all())
}

/// Names of every registered source, in scan order.
pub(crate) fn source_names() -> Vec<String> {
    build_engine().source_names()
}

/// `(name, base URL)` of every registered source, for the admin list.
pub(crate) fn source_list() -> Vec<(String, String)> {
    scraper::adapters::all()
        .iter()
        .map(|a| (a.source_name().to_string(), a.base_url().to_string()))
        .collect()
}

/// `site_settings` key holding the comma-separated disabled source names.
pub(crate) const SOURCES_DISABLED_KEY: &str = "sources_disabled";

/// Sources an admin switched off. They are not scanned or synced.
pub(crate) fn disabled_sources(conn: &rusqlite::Connection) -> Vec<String> {
    mangaread_core::db::get_setting(conn, SOURCES_DISABLED_KEY)
        .ok()
        .flatten()
        .unwrap_or_default()
        .split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(String::from)
        .collect()
}

// ── Tracked jobs ──

/// One unit of scraping work. Every job is recorded in `sync_runs`, so the
/// admin pages show its outcome.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Job {
    /// Discover listings on one source.
    Scan(String),
    /// Fetch one manga's metadata and chapters.
    Manga(i64),
    /// Fetch one chapter's page URLs.
    Chapter(i64),
}

impl Job {
    fn kind(&self) -> mangaread_core::db::SyncKind {
        use mangaread_core::db::SyncKind;
        match self {
            Job::Scan(_) => SyncKind::Scan,
            Job::Manga(_) => SyncKind::Manga,
            Job::Chapter(_) => SyncKind::Chapter,
        }
    }

    fn target_id(&self) -> Option<i64> {
        match self {
            Job::Scan(_) => None,
            Job::Manga(id) | Job::Chapter(id) => Some(*id),
        }
    }

    /// The source this job scrapes, for the run record.
    fn source(&self, db: &rusqlite::Connection) -> Result<String, String> {
        let manga_source = |id: i64| {
            mangaread_core::db::get_manga_by_id(db, id)
                .map(|m| m.source)
                .map_err(|e| e.to_string())
        };
        match self {
            Job::Scan(source) => Ok(source.clone()),
            Job::Manga(id) => manga_source(*id),
            Job::Chapter(id) => mangaread_core::db::get_chapter_by_id(db, *id)
                .map_err(|e| e.to_string())
                .and_then(|c| manga_source(c.manga_id)),
        }
    }
}

/// Run one job against an existing WebDriver and DB connection, recording it
/// in `sync_runs`. Returns the item count or error message.
async fn run_job_with_driver(
    job: &Job,
    engine: &scraper::engine::ScraperEngine,
    driver: &thirtyfour::WebDriver,
    db: &rusqlite::Connection,
    shutdown_rx: &watch::Receiver<bool>,
) -> Result<usize, String> {
    if *shutdown_rx.borrow() {
        tracing::debug!("{job:?} skipped: shutting down");
        return Err("shutting down".to_string());
    }
    let source = job.source(db)?;
    // Not recorded as a run: nothing was attempted.
    if disabled_sources(db).contains(&source) {
        tracing::debug!("{job:?} skipped: source {source} is disabled");
        return Err(format!("source {source} is disabled"));
    }
    let run = mangaread_core::db::start_sync_run(db, &source, job.kind(), job.target_id())
        .map_err(|e| format!("DB error: {e}"))?;
    let outcome = match job {
        Job::Scan(src) => engine.scan_source(src, driver, db).await,
        Job::Manga(id) => engine.sync_manga(driver, db, *id).await,
        Job::Chapter(id) => engine.sync_chapter(driver, db, *id).await,
    }
    .map_err(|e| format!("{e:#}"));

    let shutting_down = *shutdown_rx.borrow();
    let conn_error = outcome
        .as_ref()
        .err()
        .map(|e| is_driver_dead_error(e))
        .unwrap_or(false);

    match &outcome {
        Ok(n) => tracing::debug!("{job:?} on {source}: ok ({n} items)"),
        Err(e) => {
            if shutting_down && conn_error {
                tracing::debug!("{job:?} on {source}: stopping worker on shutdown: {e}");
            } else if conn_error {
                tracing::warn!("{job:?} on {source}: driver connection lost: {e}");
            } else {
                tracing::error!("{job:?} on {source}: {e}");
            }
        }
    }

    // Do not record a bogus failure for connection errors: the caller
    // (run_job_pool) will recycle the driver and retry. The orphaned
    // `running` row is cleaned up by fail_interrupted_sync_runs on next boot.
    let skip_record = conn_error && outcome.is_err();
    if !skip_record {
        let recorded = outcome.as_ref().map(|n| *n as i64).map_err(String::as_str);
        if let Err(e) = mangaread_core::db::finish_sync_run(db, run, recorded) {
            tracing::error!("could not record sync run {run}: {e}");
        }
    }
    // Scans add series; make them searchable right away.
    if matches!(job, Job::Scan(_)) && outcome.is_ok() {
        refresh_search_index(db);
    }
    outcome
}

/// Quit a WebDriver with a hard bound so a hung chromedriver cannot stall
/// shutdown; thirtyfour sees the session quit and skips its fallback
/// synchronous-teardown warning.
async fn quit_driver(driver: thirtyfour::WebDriver) {
    let _ = tokio::time::timeout(Duration::from_secs(2), driver.quit()).await;
}

/// Run one job with its own browser and DB connection, recording it in
/// `sync_runs`. Returns the item count or the error message.
///
/// Must run on a scraper thread (see [`spawn_scraper`]): the engine holds a
/// `!Send` `&Connection` across awaits.
pub(crate) async fn run_job(job: Job) -> Result<usize, String> {
    let db = open_db().map_err(|e| format!("DB error: {e}"))?;
    let engine = build_engine();
    let driver = create_webdriver(build_chrome_caps())
        .await
        .map_err(|e| format!("WebDriver error: {e}"))?;
    let shutdown_rx = current_shutdown_rx();
    let outcome = run_job_with_driver(&job, &engine, &driver, &db, &shutdown_rx).await;
    quit_driver(driver).await;
    if let Ok(n) = &outcome {
        warm_chapter_if_needed(app_state(), &db, &job, *n);
    }
    outcome
}

/// Rebuild the search index, logging instead of failing: a stale index only
/// costs search freshness until the next rebuild.
pub(crate) fn refresh_search_index(db: &rusqlite::Connection) {
    if let Err(e) = mangaread_core::db::rebuild_search_index(db) {
        tracing::error!("search index rebuild failed: {e}");
    }
}

// ── Image pre-warming ──

/// Collect `(source, cap_bytes, image_urls)` for a chapter's pages, or `None`
/// if the chapter has no pages. Runs on the caller's DB connection.
fn collect_warm_targets(
    db: &rusqlite::Connection,
    chapter_id: i64,
) -> Option<(String, u64, Vec<String>)> {
    let chapter = mangaread_core::db::get_chapter_by_id(db, chapter_id).ok()?;
    let manga = mangaread_core::db::get_manga_by_id(db, chapter.manga_id).ok()?;
    let pages = mangaread_core::db::list_pages_by_chapter(db, chapter_id).ok()?;
    if pages.is_empty() {
        return None;
    }
    let cap_bytes = crate::routes::images::cache_cap_mb(db) * 1024 * 1024;
    let urls: Vec<String> = pages.into_iter().map(|p| p.image_url).collect();
    Some((manga.source, cap_bytes, urls))
}

/// Spawn non-blocking tasks that download and cache a chapter's page images.
/// Bounded by [`WARM_PER_CHAPTER`] tasks per chapter and the global
/// [`WARM_SEMAPHORE`] across all chapters.
fn spawn_warm_tasks(state: Arc<AppState>, source: String, cap_bytes: u64, urls: Vec<String>) {
    let semaphore = WARM_SEMAPHORE.clone();
    for chunk in urls.chunks(WARM_PER_CHAPTER) {
        let state = state.clone();
        let semaphore = semaphore.clone();
        let source = source.clone();
        let urls: Vec<String> = chunk.to_vec();
        tokio::spawn(async move {
            for url in urls {
                let _permit = semaphore.acquire().await;
                state.images.warm_one(&url, &source, cap_bytes).await;
            }
        });
    }
}

/// After a `Job::Chapter` succeeds, warm its page images in the background.
/// No-op when the chapter has no pages or the app state is unavailable.
fn warm_chapter_if_needed(
    state: Option<Arc<AppState>>,
    db: &rusqlite::Connection,
    job: &Job,
    page_count: usize,
) {
    let Job::Chapter(chapter_id) = job else {
        return;
    };
    if page_count == 0 {
        return;
    }
    let Some(state) = state else {
        return;
    };
    if let Some((source, cap_bytes, urls)) = collect_warm_targets(db, *chapter_id) {
        spawn_warm_tasks(state, source, cap_bytes, urls);
    }
}

// ── Public API ──

/// Cap on concurrent page-view-triggered syncs. Each one runs a headless
/// browser, so the cap bounds memory no matter how many pages visitors open.
/// It matches the sync loop's 3 parallel drivers.
const MAX_ON_DEMAND_SYNCS: usize = 3;

/// Syncs started by page views, keyed by `(kind, id)`.
static IN_FLIGHT: std::sync::LazyLock<
    std::sync::Mutex<std::collections::HashSet<(&'static str, i64)>>,
> = std::sync::LazyLock::new(Default::default);

/// RAII claim on one on-demand sync slot. Dropping it frees the slot, so
/// every early return in the sync task releases it.
struct InFlight {
    key: (&'static str, i64),
}

impl InFlight {
    /// `None` when the same item is already syncing or all slots are busy.
    /// The caller then skips; the next page view retries.
    fn try_claim(kind: &'static str, id: i64) -> Option<Self> {
        let mut set = IN_FLIGHT.lock().unwrap_or_else(|e| e.into_inner());
        if set.len() >= MAX_ON_DEMAND_SYNCS || !set.insert((kind, id)) {
            return None;
        }
        Some(Self { key: (kind, id) })
    }
}

impl Drop for InFlight {
    fn drop(&mut self) {
        IN_FLIGHT
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&self.key);
    }
}

/// Run `job` in the background unless the same item is already running or
/// the on-demand cap is reached. Returns whether it started.
pub(crate) fn spawn_job(job: Job) -> bool {
    let key = match &job {
        // Scans are keyed by source position, so each source scans once at a time.
        Job::Scan(source) => (
            "scan",
            source_names()
                .iter()
                .position(|s| s == source)
                .unwrap_or(usize::MAX) as i64,
        ),
        Job::Manga(id) => ("manga", *id),
        Job::Chapter(id) => ("chapter", *id),
    };
    let Some(claim) = InFlight::try_claim(key.0, key.1) else {
        tracing::debug!("{job:?} skipped (in flight or at cap)");
        return false;
    };
    spawn_scraper(move || async move {
        let _claim = claim;
        let _ = run_job(job).await;
    });
    true
}

/// Days of sync history kept for the admin pages.
const SYNC_HISTORY_DAYS: i64 = 30;

/// Start the automatic sync loop on the caller's runtime, returning its task
/// handle. The blocking worker-pool joins are offloaded via `spawn_blocking`.
///
/// # Flow
/// 1. **Scan** — each source is scanned as its own recorded job, so one
///    broken source cannot block the others
/// 2. **Sync** — manga that are unsynced or stale sync in parallel, at most
///    `scraper_concurrency()` at a time, each on its own OS thread
/// 3. **Sleep** — waits [`SYNC_INTERVAL_SECS`], or until an admin presses
///    "Run full sync now" ([`AppState::sync_wake`]) or shutdown is broadcast
///    on `shutdown_rx`, which wakes the sleep immediately
pub fn start_sync_loop(
    state: Arc<AppState>,
    shutdown_rx: watch::Receiver<bool>,
) -> tokio::task::JoinHandle<()> {
    *APP_STATE_WEAK.lock().unwrap_or_else(|e| e.into_inner()) = Some(Arc::downgrade(&state));
    *SHUTDOWN_RX.lock().unwrap_or_else(|e| e.into_inner()) = Some(shutdown_rx.clone());
    tokio::spawn(async move {
        if let Ok(db) = open_db() {
            match mangaread_core::db::fail_interrupted_sync_runs(&db) {
                Ok(n) if n > 0 => tracing::warn!("marked {n} interrupted sync runs as failed"),
                _ => {}
            }
        }
        let mut shutdown_rx = shutdown_rx;
        loop {
            if *shutdown_rx.borrow() {
                tracing::info!("sync loop: shutting down");
                break;
            }
            run_pass(&state, &shutdown_rx).await;
            tokio::select! {
                _ = tokio::time::sleep(Duration::from_secs(SYNC_INTERVAL_SECS)) => {}
                _ = state.sync_wake.notified() => {
                    tracing::info!("sync loop: woken by admin");
                }
                _ = shutdown_rx.changed() => {}
            }
        }
    })
}

/// Process a queue of jobs using a work-stealing pool of persistent browser
/// workers. Each worker reuses a single ChromeDriver session across up to
/// [`MAX_JOBS_PER_DRIVER`] jobs before recycling, eliminating per-job browser
/// startup overhead.
///
/// Workers watch `shutdown_rx`: they stop pulling jobs, abandon in-flight
/// jobs on shutdown, and quit their driver before exiting. The worker threads
/// are joined via `spawn_blocking` so a long pass never stalls the async
/// executor.
async fn run_job_pool(
    state: Arc<AppState>,
    jobs: Vec<Job>,
    workers: usize,
    track_progress: bool,
    progress_base: i64,
    shutdown_rx: watch::Receiver<bool>,
) {
    if jobs.is_empty() {
        return;
    }
    let worker_count = workers.min(jobs.len()).max(1);
    let queue = Arc::new(std::sync::Mutex::new(VecDeque::from(jobs)));
    let completed = Arc::new(std::sync::atomic::AtomicI64::new(0));

    let handles: Vec<_> = (0..worker_count)
        .map(|worker_idx| {
            let queue = queue.clone();
            let state = state.clone();
            let completed = completed.clone();
            let shutdown_rx = shutdown_rx.clone();
            std::thread::spawn(move || {
                let rt = tokio::runtime::Runtime::new().expect("sync worker rt");
                rt.block_on(async move {
                    let Ok(db) = open_db() else {
                        tracing::error!("sync worker {worker_idx}: failed to open DB");
                        return;
                    };
                    let engine = build_engine();
                    let mut driver: Option<thirtyfour::WebDriver> = None;
                    let mut jobs_on_driver: usize = 0;
                    let mut initial_launch = true;

                    loop {
                        if *shutdown_rx.borrow() {
                            tracing::debug!(
                                "sync worker {worker_idx}: shutting down, stopping"
                            );
                            break;
                        }
                        let next_job = queue
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .pop_front();
                        let Some(job) = next_job else {
                            break;
                        };

                        if driver.is_none() || jobs_on_driver >= MAX_JOBS_PER_DRIVER {
                            if let Some(old) = driver.take() {
                                quit_driver(old).await;
                            }
                            if initial_launch {
                                initial_launch = false;
                                // Stagger workers' first launch so concurrent
                                // ChromeDriver+Chrome processes don't slam
                                // CPU/disk/ports at the same millisecond.
                                if worker_idx > 0 {
                                    tokio::time::sleep(
                                        Duration::from_millis(worker_idx as u64 * 350),
                                    )
                                    .await;
                                }
                            }
                            match create_webdriver(build_chrome_caps()).await {
                                Ok(d) => {
                                    driver = Some(d);
                                    jobs_on_driver = 0;
                                }
                                Err(e) => {
                                    tracing::error!(
                                        "sync worker {worker_idx}: WebDriver launch failed: {e}"
                                    );
                                    // Record failed run and stop this worker rather than spinning.
                                    break;
                                }
                            }
                        }

                        if let Some(ref d) = driver {
                            // Wake immediately on shutdown instead of waiting
                            // out a slow page load; the run row left `running`
                            // is cleaned up by fail_interrupted_sync_runs on
                            // next boot.
                            let mut wake = shutdown_rx.clone();
                            let mut res = tokio::select! {
                                res = run_job_with_driver(&job, &engine, d, &db, &shutdown_rx) => res,
                                _ = wake.changed() => {
                                    tracing::debug!(
                                        "sync worker {worker_idx}: shutdown during {job:?}, stopping"
                                    );
                                    break;
                                }
                            };
                            jobs_on_driver += 1;

                            // Dead driver (chromedriver crashed, session lost):
                            // recycle the browser and retry the job once.
                            if let Err(ref msg) = res
                                && is_driver_dead_error(msg)
                                && !*shutdown_rx.borrow()
                            {
                                tracing::warn!(
                                    "sync worker {worker_idx}: driver died, recycling: {msg}"
                                );
                                if let Some(old) = driver.take() {
                                    quit_driver(old).await;
                                }
                                jobs_on_driver = 0;
                                match create_webdriver(build_chrome_caps()).await {
                                    Ok(d) => {
                                        driver = Some(d);
                                        let mut wake = shutdown_rx.clone();
                                        res = tokio::select! {
                                            res = run_job_with_driver(
                                                &job,
                                                &engine,
                                                driver.as_ref().unwrap(),
                                                &db,
                                                &shutdown_rx,
                                            ) => res,
                                            _ = wake.changed() => {
                                                tracing::debug!(
                                                    "sync worker {worker_idx}: shutdown during retry of {job:?}, stopping"
                                                );
                                                break;
                                            }
                                        };
                                        jobs_on_driver += 1;
                                    }
                                    Err(e) => {
                                        tracing::error!(
                                            "sync worker {worker_idx}: WebDriver relaunch failed: {e}"
                                        );
                                    }
                                }
                            }
                            if let Ok(n) = &res {
                                warm_chapter_if_needed(Some(state.clone()), &db, &job, *n);
                            }
                        }

                        if track_progress {
                            let done = progress_base
                                + completed.fetch_add(1, std::sync::atomic::Ordering::SeqCst)
                                + 1;
                            state.auto_sync.lock().await.current = done;
                        }
                    }

                    if let Some(old) = driver.take() {
                        quit_driver(old).await;
                    }
                });
            })
        })
        .collect();

    let _ = tokio::task::spawn_blocking(move || {
        for h in handles {
            let _ = h.join();
        }
    })
    .await;
}

/// One full scan + manga + chapter sync pass. After catalog sync, all
/// chapters without scraped pages are fetched and their images pre-warmed
/// in the background so readers never wait on a cold cache.
async fn run_pass(state: &Arc<AppState>, shutdown_rx: &watch::Receiver<bool>) {
    {
        let mut p = state.auto_sync.lock().await;
        p.running = true;
        p.total = 0;
        p.current = 0;
    }

    let concurrency = scraper_concurrency();
    let disabled = open_db()
        .map(|db| disabled_sources(&db))
        .unwrap_or_default();

    // ── 1. Scan all enabled sources in parallel ──
    let scan_jobs: Vec<Job> = source_names()
        .into_iter()
        .filter(|source| !disabled.contains(source))
        .map(Job::Scan)
        .collect();
    run_job_pool(
        state.clone(),
        scan_jobs,
        concurrency,
        false,
        0,
        shutdown_rx.clone(),
    )
    .await;

    if *shutdown_rx.borrow() {
        tracing::info!("sync loop: shutting down after scan phase");
        let mut p = state.auto_sync.lock().await;
        p.running = false;
        return;
    }

    // ── 2. Manga needing metadata/chapter-list sync ──
    let manga_ids = match open_db().map_err(|e| e.to_string()).and_then(|db| {
        let _ = mangaread_core::db::prune_sync_runs(&db, SYNC_HISTORY_DAYS);
        mangaread_core::db::list_manga_ids_needing_sync(&db, STALE_MINUTES, &disabled)
            .map_err(|e| e.to_string())
    }) {
        Ok(ids) => ids,
        Err(e) => {
            tracing::error!("sync loop: could not list stale manga: {e}");
            Vec::new()
        }
    };
    let manga_total = manga_ids.len() as i64;
    tracing::info!("sync loop: syncing {manga_total} manga ({concurrency} persistent workers)");
    state.auto_sync.lock().await.total = manga_total;

    let manga_jobs: Vec<Job> = manga_ids.into_iter().map(Job::Manga).collect();
    run_job_pool(
        state.clone(),
        manga_jobs,
        concurrency,
        true,
        0,
        shutdown_rx.clone(),
    )
    .await;

    if *shutdown_rx.borrow() {
        tracing::info!("sync loop: shutting down after manga phase");
        let mut p = state.auto_sync.lock().await;
        p.running = false;
        return;
    }

    // ── 3. Chapters needing page sync (eager background scrape + warm) ──
    let mut chapters_done: i64 = 0;
    match scraper_chapter_batch() {
        Some(batch) => {
            // Single batch mode: respect the explicit env override.
            let chapter_ids = open_db()
                .map_err(|e| e.to_string())
                .and_then(|db| {
                    mangaread_core::db::list_chapters_needing_pages(&db, batch, &disabled)
                        .map_err(|e| e.to_string())
                })
                .unwrap_or_else(|e| {
                    tracing::error!("sync loop: could not list chapters needing pages: {e}");
                    Vec::new()
                });
            let n = chapter_ids.len() as i64;
            if n > 0 {
                tracing::info!("sync loop: scraping {n} chapters needing pages");
                state.auto_sync.lock().await.total = manga_total + n;
                let chapter_jobs: Vec<Job> = chapter_ids.into_iter().map(Job::Chapter).collect();
                run_job_pool(
                    state.clone(),
                    chapter_jobs,
                    concurrency,
                    true,
                    manga_total,
                    shutdown_rx.clone(),
                )
                .await;
                chapters_done = n;
            }
        }
        None => {
            // Drain all: one large query so the persistent worker pool reuses
            // its warm Chrome sessions across every chapter, instead of
            // tearing down and respawning all browsers per 200-chapter batch.
            let chapter_ids = open_db()
                .map_err(|e| e.to_string())
                .and_then(|db| {
                    mangaread_core::db::list_chapters_needing_pages(&db, i64::MAX, &disabled)
                        .map_err(|e| e.to_string())
                })
                .unwrap_or_else(|e| {
                    tracing::error!("sync loop: could not list chapters needing pages: {e}");
                    Vec::new()
                });
            let n = chapter_ids.len() as i64;
            if n > 0 {
                tracing::info!("sync loop: scraping {n} chapters needing pages");
                state.auto_sync.lock().await.total = manga_total + n;
                let chapter_jobs: Vec<Job> = chapter_ids.into_iter().map(Job::Chapter).collect();
                run_job_pool(
                    state.clone(),
                    chapter_jobs,
                    concurrency,
                    true,
                    manga_total,
                    shutdown_rx.clone(),
                )
                .await;
                chapters_done = n;
            }
        }
    }

    if let Ok(db) = open_db() {
        refresh_search_index(&db);
    }

    let mut p = state.auto_sync.lock().await;
    p.running = false;
    p.last_finished = Some(crate::auth::now_utc_string());
    tracing::info!("sync loop: pass complete ({manga_total} manga, {chapters_done} chapters)");
}

#[cfg(test)]
mod in_flight_tests {
    use super::*;

    #[test]
    fn claims_dedupe_cap_and_release_on_drop() {
        // Distinct kind so parallel tests in this binary cannot collide.
        let a = InFlight::try_claim("test", 1).expect("first claim");
        assert!(
            InFlight::try_claim("test", 1).is_none(),
            "duplicate refused"
        );
        let b = InFlight::try_claim("test", 2).expect("second");
        let c = InFlight::try_claim("test", 3).expect("third");
        assert!(InFlight::try_claim("test", 4).is_none(), "cap reached");
        drop(a);
        let d = InFlight::try_claim("test", 1).expect("slot freed on drop");
        drop((b, c, d));
    }
}
