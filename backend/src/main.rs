//! HTTP JSON API & image proxy server for MangaRead.
//!
//! Serves `/api/*`, `/api/v1/*`, `/img/*`, `/auth/*`, and `/health` for the
//! standalone Astro frontend (`frontend/`).

mod auth;
mod config;
mod email;
mod image_proxy;
mod oauth;
mod rate_limit;
mod routes;
mod scraper_helper;
#[cfg(test)]
mod test_support;

use axum::{
    Router,
    routing::{get, post},
};
use mangaread_core::db;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::Mutex;
use tokio::sync::watch;
use tower_http::compression::CompressionLayer;
use tracing_subscriber::EnvFilter;

/// Progress for the automatic sequential sync loop.
pub struct SyncProgress {
    /// Whether the loop is currently running.
    pub running: bool,
    /// How many manga we need to sync this pass.
    pub total: i64,
    /// How many we have synced so far.
    pub current: i64,
    /// When the last full pass finished (UTC, SQLite format).
    pub last_finished: Option<String>,
}

/// Shared application state.
pub struct AppState {
    pub db: Mutex<rusqlite::Connection>,
    /// One-time token for first-admin setup. `None` once setup is complete
    /// or when the instance already has users.
    pub setup_token: std::sync::Mutex<Option<String>>,
    /// Last sync error message (cleared on read).
    pub sync_error: Mutex<Option<String>>,
    /// IDs of manga currently being synced in the background.
    pub syncing_manga_ids: Mutex<Vec<i64>>,
    /// Progress of the automatic sequential sync loop.
    pub auto_sync: Mutex<SyncProgress>,
    /// Wakes the sync loop early ("Run full sync now").
    pub sync_wake: tokio::sync::Notify,
    /// Starts a background scrape job; returns whether it started.
    pub spawn_job: Arc<dyn Fn(crate::scraper_helper::Job) -> bool + Send + Sync>,
    /// Outbound mail (SMTP in production, in-memory in tests).
    pub mailer: Arc<dyn crate::email::Mailer>,
    /// Sliding-window limits for mail-sending and auth endpoints.
    pub rate_limiter: crate::rate_limit::RateLimiter,
    /// Fetches and caches reader page images (`/img/{page_id}`).
    pub images: crate::image_proxy::ImageProxy,
}

impl AppState {
    /// Fresh state over an initialized connection, with empty sync bookkeeping.
    pub fn new(conn: rusqlite::Connection) -> Self {
        AppState {
            db: Mutex::new(conn),
            setup_token: std::sync::Mutex::new(None),
            sync_error: Mutex::new(None),
            syncing_manga_ids: Mutex::new(Vec::new()),
            auto_sync: Mutex::new(SyncProgress {
                running: false,
                total: 0,
                current: 0,
                last_finished: None,
            }),
            sync_wake: tokio::sync::Notify::new(),
            spawn_job: Arc::new(crate::scraper_helper::spawn_job),
            mailer: Arc::new(crate::email::ResendMailer),
            rate_limiter: crate::rate_limit::RateLimiter::default(),
            images: crate::image_proxy::ImageProxy::from_env(),
        }
    }
}

/// Build the full API router.
pub fn app(state: Arc<AppState>) -> Router {
    Router::new()
        .route("/auth/{provider}", get(crate::routes::oauth::oauth_start))
        .route(
            "/auth/{provider}/callback",
            get(crate::routes::oauth::oauth_callback),
        )
        .route(
            "/api/check-manga/{id}",
            get(crate::routes::check::check_manga),
        )
        .route(
            "/api/check-chapter/{id}",
            get(crate::routes::check::check_chapter),
        )
        .route("/api/sync-status", get(crate::routes::api::sync_status))
        .route("/api/sync-manga/{id}", post(crate::routes::api::sync_manga))
        .route(
            "/api/progress-series",
            get(crate::routes::api::progress_series),
        )
        .route(
            "/api/bookmarks",
            get(crate::routes::sync::get_bookmarks).post(crate::routes::sync::set_bookmark),
        )
        .route(
            "/api/progress",
            get(crate::routes::sync::get_progress).post(crate::routes::sync::post_progress),
        )
        .route("/api/history", post(crate::routes::sync::post_history))
        .route("/api/migrate", post(crate::routes::sync::post_migrate))
        .route(
            "/api/reader-prefs",
            get(crate::routes::reader_prefs::get_prefs)
                .post(crate::routes::reader_prefs::post_prefs),
        )
        .route(
            "/api/notes",
            get(crate::routes::notes::list_notes).post(crate::routes::notes::create_note),
        )
        .route(
            "/api/comments",
            get(crate::routes::comments::list).post(crate::routes::comments::create),
        )
        .route(
            "/api/comments/{id}/edit",
            post(crate::routes::comments::edit),
        )
        .route(
            "/api/comments/{id}/delete",
            post(crate::routes::comments::delete),
        )
        .route(
            "/api/comments/{id}/report",
            post(crate::routes::comments::report),
        )
        .route(
            "/api/comments/{id}/hide",
            post(crate::routes::comments::hide),
        )
        .route(
            "/api/comments/{id}/restore",
            post(crate::routes::comments::restore),
        )
        .route("/img/{page_id}", get(crate::routes::images::page_image))
        .route(
            "/img/cover/{filename}",
            get(crate::routes::images::cover_image),
        )
        .route("/api/v1/meta", get(crate::routes::api_v1::meta))
        .route("/api/v1/setup", post(crate::routes::api_v1::complete_setup))
        .route("/api/v1/home", get(crate::routes::api_v1::home))
        .route("/api/v1/series", get(crate::routes::api_v1::series_list))
        .route(
            "/api/v1/series/{id}",
            get(crate::routes::api_v1::series_detail),
        )
        .route(
            "/api/v1/read/{manga_id}/{chapter_id}",
            get(crate::routes::api_v1::read_chapter),
        )
        .route("/api/v1/library", get(crate::routes::api_v1::library))
        .route(
            "/api/v1/library/{series_id}",
            post(crate::routes::api_v1::set_shelf),
        )
        .route(
            "/api/v1/auth/login",
            post(crate::routes::api_v1::auth_login),
        )
        .route(
            "/api/v1/auth/register",
            post(crate::routes::account::register),
        )
        .route(
            "/api/v1/auth/register/{token}",
            get(crate::routes::account::register_peek)
                .post(crate::routes::account::register_complete),
        )
        .route("/api/v1/auth/forgot", post(crate::routes::account::forgot))
        .route(
            "/api/v1/auth/reset/{token}",
            post(crate::routes::account::reset),
        )
        .route(
            "/api/v1/auth/logout",
            post(crate::routes::api_v1::auth_logout),
        )
        .route(
            "/api/v1/settings/profile",
            post(crate::routes::api_v1::update_profile),
        )
        .route(
            "/api/v1/settings/password",
            post(crate::routes::api_v1::update_password),
        )
        .route("/api/v1/legal/{kind}", get(crate::routes::api_v1::legal))
        .route(
            "/api/v1/admin/overview",
            get(crate::routes::api_v1_admin::overview),
        )
        .route(
            "/api/v1/admin/branding",
            get(crate::routes::api_v1_admin::get_branding)
                .post(crate::routes::api_v1_admin::save_branding),
        )
        .route(
            "/api/v1/admin/series",
            get(crate::routes::api_v1_admin::list_series),
        )
        .route(
            "/api/v1/admin/series/{id}",
            post(crate::routes::api_v1_admin::mutate_series),
        )
        .route(
            "/api/v1/admin/series/{id}/cover",
            post(crate::routes::api_v1_admin::upload_series_cover)
                .layer(axum::extract::DefaultBodyLimit::max(9 * 1024 * 1024)),
        )
        .route(
            "/api/v1/admin/sources",
            get(crate::routes::api_v1_admin::list_sources),
        )
        .route(
            "/api/v1/admin/sources/{name}/toggle",
            post(crate::routes::api_v1_admin::toggle_source),
        )
        .route(
            "/api/v1/admin/sources/{name}/scan",
            post(crate::routes::api_v1_admin::scan_source),
        )
        .route(
            "/api/v1/admin/image-cache",
            post(crate::routes::api_v1_admin::set_cache_cap),
        )
        .route(
            "/api/v1/admin/sync",
            get(crate::routes::api_v1_admin::list_sync_runs),
        )
        .route(
            "/api/v1/admin/sync/run",
            post(crate::routes::api_v1_admin::run_sync_now),
        )
        .route(
            "/api/v1/admin/sync/retry/{id}",
            post(crate::routes::api_v1_admin::retry_sync_run),
        )
        .route(
            "/api/v1/admin/users",
            get(crate::routes::api_v1_admin::list_users),
        )
        .route(
            "/api/v1/admin/users/{id}/role",
            post(crate::routes::api_v1_admin::set_user_role),
        )
        .route(
            "/api/v1/admin/users/{id}/ban",
            post(crate::routes::api_v1_admin::set_user_ban),
        )
        .route(
            "/api/v1/admin/email",
            get(crate::routes::api_v1_admin::get_email)
                .post(crate::routes::api_v1_admin::save_email),
        )
        .route(
            "/api/v1/admin/email/test",
            post(crate::routes::api_v1_admin::test_email),
        )
        .route(
            "/api/v1/mod/reports",
            get(crate::routes::api_v1_admin::list_reports),
        )
        .route(
            "/api/v1/mod/comments/{id}/hide",
            post(crate::routes::api_v1_admin::hide_comment),
        )
        .route(
            "/api/v1/mod/comments/{id}/dismiss",
            post(crate::routes::api_v1_admin::dismiss_report),
        )
        .route("/health", get(crate::routes::health::health))
        .layer(CompressionLayer::new())
        .with_state(state)
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(EnvFilter::try_from_default_env().unwrap_or_else(|_| {
            EnvFilter::new(
                "info,thirtyfour=warn,hyper=warn,h2=warn,reqwest=warn,tower_http=warn,scraper=warn",
            )
        }))
        .init();

    let conn = db::open_db()?;
    db::init_db(&conn)?;
    db::rebuild_search_index(&conn)?;

    let boot = crate::config::SiteConfig::from_env();
    tracing::info!(site_title = %boot.site_title, accent = %boot.accent, "boot defaults loaded");

    let state = Arc::new(AppState::new(conn));
    {
        let db = state.db.lock().await;
        if mangaread_core::db::count_users(&db).unwrap_or(0) == 0 {
            let token = std::env::var("SETUP_TOKEN")
                .ok()
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(crate::auth::new_token);
            *state.setup_token.lock().unwrap() = Some(token.clone());
            tracing::info!(
                "First-time setup required. Open /setup?token={} or use token: {}",
                token,
                token
            );
        }
    }
    {
        let state = state.clone();
        tokio::task::spawn_blocking(move || state.images.scan_usage());
    }

    // Shutdown broadcast: a single signal-handler task flips this watch
    // channel; the HTTP server, the sync loop, and the scraper workers all
    // observe it.
    let (shutdown_tx, shutdown_rx) = watch::channel(false);
    tokio::spawn(async move {
        wait_for_exit_signal().await;
        let _ = shutdown_tx.send(true);
        tracing::info!("shutdown signal received");
    });

    tracing::info!("starting background sync loop...");
    let sync_handle = crate::scraper_helper::start_sync_loop(state.clone(), shutdown_rx.clone());

    let app = app(state);
    let listener = tokio::net::TcpListener::bind("0.0.0.0:3000").await?;
    tracing::info!("API listening on http://0.0.0.0:3000");
    axum::serve(
        listener,
        app.into_make_service_with_connect_info::<std::net::SocketAddr>(),
    )
    .with_graceful_shutdown(wait_for_shutdown(shutdown_rx))
    .await?;

    // Bounded wait for the sync loop and its workers to quit their drivers.
    if tokio::time::timeout(Duration::from_secs(5), sync_handle)
        .await
        .is_err()
    {
        tracing::warn!("sync loop did not stop within 5s of shutdown");
    }
    tracing::info!("shutdown complete");

    Ok(())
}

/// Resolve on Ctrl+C, or SIGTERM on Unix.
async fn wait_for_exit_signal() {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};
        if let Ok(mut sigterm) = signal(SignalKind::terminate()) {
            tokio::select! {
                _ = tokio::signal::ctrl_c() => {}
                _ = sigterm.recv() => {}
            }
            return;
        }
    }
    let _ = tokio::signal::ctrl_c().await;
}

/// Resolve once the shutdown broadcast fires (or the sender is gone).
async fn wait_for_shutdown(mut rx: watch::Receiver<bool>) {
    while !*rx.borrow() {
        if rx.changed().await.is_err() {
            return;
        }
    }
}
