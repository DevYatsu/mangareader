//! JSON Admin & Moderation API (`/api/v1/admin/*`, `/api/v1/mod/*`) for the
//! standalone Astro frontend. Every route strictly enforces `Role::Admin` (or
//! `Role::Moderator` for moderation routes).

use axum::{
    body::Bytes,
    extract::{Path, Query, State},
    http::StatusCode,
    response::{IntoResponse, Json, Response},
};
use mangaread_core::domain::Role;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::sync::Arc;

use crate::{
    AppState,
    auth::{AuthUser, now_utc_string, require_role},
};

fn forbidden() -> Response {
    (
        StatusCode::FORBIDDEN,
        Json(serde_json::json!({ "ok": false, "error": "forbidden" })),
    )
        .into_response()
}

fn bad_request(msg: &str) -> Response {
    (
        StatusCode::BAD_REQUEST,
        Json(serde_json::json!({ "ok": false, "error": msg })),
    )
        .into_response()
}

fn valid_hex(s: &str) -> bool {
    let hex = s.trim().trim_start_matches('#');
    hex.len() == 6 && hex.bytes().all(|b| b.is_ascii_hexdigit())
}

// ── Overview ──

#[derive(Serialize)]
pub struct AdminOverviewResponse {
    pub series_count: i64,
    pub manga_count: i64,
    pub chapter_count: i64,
    pub user_count: i64,
    pub open_reports: i64,
    pub cache_used_mb: f64,
    pub cache_cap_mb: u64,
    pub sync_running: bool,
    pub sync_current: i64,
    pub sync_total: i64,
    pub sync_last_finished: Option<String>,
}

pub async fn overview(State(state): State<Arc<AppState>>, user: AuthUser) -> Response {
    if require_role(&user, Role::Admin).is_err() {
        return forbidden();
    }
    let (series_count, manga_count, chapter_count, user_count, open_reports, cache_cap_mb) = {
        let db = state.db.lock().await;
        let count = |sql: &str| -> i64 {
            db.query_row(sql, [], |r| r.get(0)).unwrap_or(0)
        };
        (
            count("SELECT COUNT(*) FROM series"),
            count("SELECT COUNT(*) FROM manga"),
            count("SELECT COUNT(*) FROM chapters"),
            count("SELECT COUNT(*) FROM users"),
            count("SELECT COUNT(*) FROM comment_reports WHERE resolved_at IS NULL"),
            crate::routes::images::cache_cap_mb(&db),
        )
    };
    let sync = state.auto_sync.lock().await;
    let cache_used_mb = (state.images.used_bytes() as f64) / (1024.0 * 1024.0);
    Json(AdminOverviewResponse {
        series_count,
        manga_count,
        chapter_count,
        user_count,
        open_reports,
        cache_used_mb: (cache_used_mb * 10.0).round() / 10.0,
        cache_cap_mb,
        sync_running: sync.running,
        sync_current: sync.current,
        sync_total: sync.total,
        sync_last_finished: sync.last_finished.clone(),
    })
    .into_response()
}

// ── Branding ──

#[derive(Serialize, Deserialize)]
pub struct BrandingPayload {
    pub site_title: String,
    pub site_tagline: String,
    pub site_accent: String,
    pub site_bg: String,
    pub seo_description: String,
    pub legal_terms: String,
    pub legal_privacy: String,
    pub home_sections: Vec<String>,
}

pub async fn get_branding(State(state): State<Arc<AppState>>, user: AuthUser) -> Response {
    if require_role(&user, Role::Admin).is_err() {
        return forbidden();
    }
    let db = state.db.lock().await;
    let map = mangaread_core::db::all_settings(&db).unwrap_or_default();
    let cfg = crate::config::SiteConfig::from_settings(&map);
    let get = |k: &str| map.get(k).cloned().unwrap_or_default();
    let home_sections = get("home_sections")
        .split(',')
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect();

    Json(BrandingPayload {
        site_title: cfg.site_title,
        site_tagline: get("site_tagline"),
        site_accent: cfg.accent,
        site_bg: cfg.bg_page,
        seo_description: get("seo_description"),
        legal_terms: get("legal_terms"),
        legal_privacy: get("legal_privacy"),
        home_sections,
    })
    .into_response()
}

pub async fn save_branding(
    State(state): State<Arc<AppState>>,
    user: AuthUser,
    Json(body): Json<BrandingPayload>,
) -> Response {
    if require_role(&user, Role::Admin).is_err() {
        return forbidden();
    }
    let title = body.site_title.trim();
    if title.is_empty() || title.chars().count() > 64 {
        return bad_request("Site title must be 1-64 characters.");
    }
    if !body.site_accent.trim().is_empty() && !valid_hex(&body.site_accent) {
        return bad_request("Accent must be a #rrggbb hex color.");
    }
    if !body.site_bg.trim().is_empty() && !valid_hex(&body.site_bg) {
        return bad_request("Background must be a #rrggbb hex color.");
    }
    let sections = body
        .home_sections
        .iter()
        .map(|s| s.trim())
        .filter(|s| matches!(*s, "continue" | "latest" | "popular"))
        .collect::<Vec<_>>()
        .join(",");

    let db = state.db.lock().await;
    let pairs = [
        ("site_title", title),
        ("site_tagline", body.site_tagline.trim()),
        ("site_accent", body.site_accent.trim()),
        ("site_bg", body.site_bg.trim()),
        ("seo_description", body.seo_description.trim()),
        ("legal_terms", body.legal_terms.as_str()),
        ("legal_privacy", body.legal_privacy.as_str()),
        ("home_sections", sections.as_str()),
    ];
    for (k, v) in pairs {
        if mangaread_core::db::set_setting(&db, k, v, user.id).is_err() {
            return StatusCode::INTERNAL_SERVER_ERROR.into_response();
        }
    }
    let _ = mangaread_core::db::insert_mod_log(&db, user.id, "branding", None, title);
    Json(serde_json::json!({ "ok": true })).into_response()
}

// ── Series management ──

#[derive(Serialize)]
pub struct AdminSeriesItemDto {
    pub id: i64,
    pub title: String,
    pub hidden: bool,
    pub title_locked: bool,
    pub chapter_count: i64,
    pub manga_count: i64,
    pub cover_url: Option<String>,
}

/// Resolve the display cover for a series: the admin `cover_override` wins,
/// otherwise the cover of the source entry with the most chapters.
fn series_cover_url(db: &rusqlite::Connection, series_id: i64) -> Option<String> {
    if let Ok(series) = mangaread_core::db::get_series_by_id(db, series_id) {
        if let Some(url) = series.cover_override {
            return Some(url);
        }
    }
    db.query_row(
        "SELECT m.cover_url FROM manga m
         LEFT JOIN chapters c ON c.manga_id = m.id
         WHERE m.series_id = ?1
         GROUP BY m.id
         ORDER BY COUNT(c.id) DESC, m.id ASC
         LIMIT 1",
        rusqlite::params![series_id],
        |row| row.get(0),
    )
    .ok()
}

pub async fn list_series(
    State(state): State<Arc<AppState>>,
    user: AuthUser,
    Query(q): Query<HashMap<String, String>>,
) -> Response {
    if require_role(&user, Role::Admin).is_err() {
        return forbidden();
    }
    let search = q.get("q").map(|s| s.trim()).unwrap_or("");
    let db = state.db.lock().await;
    let rows =
        mangaread_core::db::admin_list_series(&db, (!search.is_empty()).then_some(search), 150)
            .unwrap_or_default()
            .into_iter()
            .map(|r| {
                let cover_url = series_cover_url(&db, r.id);
                AdminSeriesItemDto {
                    id: r.id,
                    title: r.title,
                    hidden: r.hidden,
                    title_locked: r.title_locked,
                    chapter_count: r.chapter_count,
                    manga_count: r.manga_count,
                    cover_url,
                }
            })
            .collect::<Vec<_>>();
    Json(serde_json::json!({ "series": rows })).into_response()
}

#[derive(Deserialize)]
pub struct AdminSeriesAction {
    pub action: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub cover_url: String,
    #[serde(default)]
    pub hidden: bool,
    #[serde(default)]
    pub into: i64,
}

pub async fn mutate_series(
    State(state): State<Arc<AppState>>,
    user: AuthUser,
    Path(id): Path<i64>,
    Json(body): Json<AdminSeriesAction>,
) -> Response {
    if require_role(&user, Role::Admin).is_err() {
        return forbidden();
    }
    let db = state.db.lock().await;
    match body.action.as_str() {
        "rename" => {
            let t = body.title.trim();
            if t.is_empty() || t.chars().count() > 200 {
                return bad_request("Title must be 1-200 characters.");
            }
            if mangaread_core::db::rename_series(&db, id, t).is_err() {
                return StatusCode::INTERNAL_SERVER_ERROR.into_response();
            }
            let _ = mangaread_core::db::rebuild_search_index(&db);
            let _ = mangaread_core::db::insert_mod_log(&db, user.id, "rename", None, t);
            Json(serde_json::json!({ "ok": true })).into_response()
        }
        "cover" => {
            let url = body.cover_url.trim();
            if !url.is_empty()
                && !url.starts_with("http://")
                && !url.starts_with("https://")
                && !url.starts_with("/img/cover/")
            {
                return bad_request(
                    "Cover URL must start with http://, https://, or /img/cover/",
                );
            }
            if mangaread_core::db::set_series_cover(&db, id, (!url.is_empty()).then_some(url))
                .is_err()
            {
                return StatusCode::INTERNAL_SERVER_ERROR.into_response();
            }
            let _ = mangaread_core::db::insert_mod_log(&db, user.id, "cover", None, url);
            Json(serde_json::json!({ "ok": true })).into_response()
        }
        "hide" => {
            let now = now_utc_string();
            let hidden_at = body.hidden.then_some(now.as_str());
            if mangaread_core::db::set_series_hidden(&db, id, hidden_at).is_err() {
                return StatusCode::INTERNAL_SERVER_ERROR.into_response();
            }
            let act = if body.hidden { "hide" } else { "unhide" };
            let _ = mangaread_core::db::insert_mod_log(&db, user.id, act, None, &format!("#{id}"));
            Json(serde_json::json!({ "ok": true })).into_response()
        }
        "merge" => {
            if body.into <= 0 || body.into == id {
                return bad_request("Invalid target series id.");
            }
            if let Err(e) = mangaread_core::db::merge_series(&db, id, body.into) {
                return bad_request(&e.to_string());
            }
            let _ = mangaread_core::db::rebuild_search_index(&db);
            let _ = mangaread_core::db::insert_mod_log(
                &db,
                user.id,
                "merge",
                None,
                &format!("#{id} -> #{}", body.into),
            );
            Json(serde_json::json!({ "ok": true })).into_response()
        }
        _ => bad_request("Unknown action."),
    }
}

/// Largest accepted cover upload (8 MiB).
const MAX_COVER_BYTES: usize = 8 * 1024 * 1024;

/// Detect image format from magic bytes. Returns `(extension, mime)`.
fn sniff_cover(body: &[u8]) -> Option<(&'static str, &'static str)> {
    if body.starts_with(&[0xFF, 0xD8, 0xFF]) {
        Some(("jpg", "image/jpeg"))
    } else if body.starts_with(&[0x89, 0x50, 0x4E, 0x47]) {
        Some(("png", "image/png"))
    } else if body.starts_with(b"GIF87a") || body.starts_with(b"GIF89a") {
        Some(("gif", "image/gif"))
    } else if body.len() >= 12 && &body[0..4] == b"RIFF" && &body[8..12] == b"WEBP" {
        Some(("webp", "image/webp"))
    } else if body.len() >= 12
        && &body[4..8] == b"ftyp"
        && (body[8..12] == *b"avif" || body[8..12] == *b"avis")
    {
        Some(("avif", "image/avif"))
    } else {
        None
    }
}

pub async fn upload_series_cover(
    State(state): State<Arc<AppState>>,
    user: AuthUser,
    Path(id): Path<i64>,
    body: Bytes,
) -> Response {
    if require_role(&user, Role::Admin).is_err() {
        return forbidden();
    }
    if body.is_empty() || body.len() > MAX_COVER_BYTES {
        return bad_request("Cover must be non-empty and at most 8 MiB.");
    }
    let Some((ext, _mime)) = sniff_cover(&body) else {
        return bad_request("Unsupported image format. Use JPG, PNG, WebP, GIF, or AVIF.");
    };

    // Verify the series exists before writing anything to disk.
    {
        let db = state.db.lock().await;
        if mangaread_core::db::get_series_by_id(&db, id).is_err() {
            return StatusCode::NOT_FOUND.into_response();
        }
    }

    let hash = Sha256::digest(&body);
    let hash12: String = hash.iter().take(6).map(|b| format!("{b:02x}")).collect();
    let filename = format!("series-{id}-{hash12}.{ext}");
    let covers_dir = state.images.covers_dir();
    let path = covers_dir.join(&filename);

    // Write atomically: temp file + rename.
    if let Err(e) = tokio::fs::create_dir_all(&covers_dir).await {
        tracing::error!(error = %e, "failed to create covers dir");
        return StatusCode::INTERNAL_SERVER_ERROR.into_response();
    }
    let tmp = covers_dir.join(format!(".tmp-{}", uuid::Uuid::new_v4()));
    if let Err(e) = tokio::fs::write(&tmp, &body).await {
        tracing::error!(error = %e, "failed to write cover temp file");
        return StatusCode::INTERNAL_SERVER_ERROR.into_response();
    }
    if let Err(e) = tokio::fs::rename(&tmp, &path).await {
        let _ = tokio::fs::remove_file(&tmp).await;
        tracing::error!(error = %e, "failed to rename cover file");
        return StatusCode::INTERNAL_SERVER_ERROR.into_response();
    }

    let url = format!("/img/cover/{filename}");
    {
        let db = state.db.lock().await;
        if mangaread_core::db::set_series_cover(&db, id, Some(&url)).is_err() {
            return StatusCode::INTERNAL_SERVER_ERROR.into_response();
        }
        let _ = mangaread_core::db::insert_mod_log(
            &db,
            user.id,
            "cover_upload",
            Some(id),
            &url,
        );
    }

    Json(serde_json::json!({ "ok": true, "cover_url": url })).into_response()
}

// ── Sources & Cache ──

#[derive(Serialize)]
pub struct SourceStatusDto {
    pub name: String,
    pub base_url: String,
    pub disabled: bool,
    pub last_ok_at: Option<String>,
    pub consecutive_failures: i64,
    pub last_error: Option<String>,
}

pub async fn list_sources(State(state): State<Arc<AppState>>, user: AuthUser) -> Response {
    if require_role(&user, Role::Admin).is_err() {
        return forbidden();
    }
    let db = state.db.lock().await;
    let disabled = crate::scraper_helper::disabled_sources(&db);
    let cap_mb = crate::routes::images::cache_cap_mb(&db);
    let sources: Vec<SourceStatusDto> = crate::scraper_helper::source_list()
        .into_iter()
        .map(|(name, base_url)| {
            let h = mangaread_core::db::source_health(&db, &name).unwrap_or_default();
            SourceStatusDto {
                disabled: disabled.contains(&name),
                name,
                base_url,
                last_ok_at: h.last_success,
                consecutive_failures: h.failure_streak,
                last_error: h.last_error,
            }
        })
        .collect();
    let used_mb = (state.images.used_bytes() as f64) / (1024.0 * 1024.0);
    Json(serde_json::json!({
        "sources": sources,
        "cache_used_mb": (used_mb * 10.0).round() / 10.0,
        "cache_cap_mb": cap_mb,
    }))
    .into_response()
}

pub async fn toggle_source(
    State(state): State<Arc<AppState>>,
    user: AuthUser,
    Path(name): Path<String>,
) -> Response {
    if require_role(&user, Role::Admin).is_err() {
        return forbidden();
    }
    let known = crate::scraper_helper::source_names();
    if !known.iter().any(|s| s == &name) {
        return bad_request("Unknown source.");
    }
    let db = state.db.lock().await;
    let mut disabled = crate::scraper_helper::disabled_sources(&db);
    let now_disabled = if let Some(pos) = disabled.iter().position(|s| s == &name) {
        disabled.remove(pos);
        false
    } else {
        disabled.push(name.clone());
        true
    };
    if mangaread_core::db::set_setting(
        &db,
        crate::scraper_helper::SOURCES_DISABLED_KEY,
        &disabled.join(","),
        user.id,
    )
    .is_err()
    {
        return StatusCode::INTERNAL_SERVER_ERROR.into_response();
    }
    let act = if now_disabled { "disable" } else { "enable" };
    let _ = mangaread_core::db::insert_mod_log(&db, user.id, &format!("source_{act}"), None, &name);
    Json(serde_json::json!({ "ok": true, "disabled": now_disabled })).into_response()
}

pub async fn scan_source(
    State(state): State<Arc<AppState>>,
    user: AuthUser,
    Path(name): Path<String>,
) -> Response {
    if require_role(&user, Role::Admin).is_err() {
        return forbidden();
    }
    let started = (state.spawn_job)(crate::scraper_helper::Job::Scan(name));
    Json(serde_json::json!({ "ok": true, "started": started })).into_response()
}

#[derive(Deserialize)]
pub struct CacheCapPayload {
    pub max_mb: u64,
}

pub async fn set_cache_cap(
    State(state): State<Arc<AppState>>,
    user: AuthUser,
    Json(body): Json<CacheCapPayload>,
) -> Response {
    if require_role(&user, Role::Admin).is_err() {
        return forbidden();
    }
    if body.max_mb < 64 || body.max_mb > 1_048_576 {
        return bad_request("Cache cap must be between 64 and 1048576 MiB.");
    }
    let db = state.db.lock().await;
    if mangaread_core::db::set_setting(
        &db,
        crate::image_proxy::CACHE_MAX_MB_KEY,
        &body.max_mb.to_string(),
        user.id,
    )
    .is_err()
    {
        return StatusCode::INTERNAL_SERVER_ERROR.into_response();
    }
    Json(serde_json::json!({ "ok": true, "max_mb": body.max_mb })).into_response()
}

// ── Sync runs ──

#[derive(Serialize)]
pub struct SyncRunDto {
    pub id: i64,
    pub source: String,
    pub kind: String,
    pub target_id: Option<i64>,
    pub status: String,
    pub items: Option<i64>,
    pub error: Option<String>,
    pub started_at: String,
    pub finished_at: Option<String>,
}

pub async fn list_sync_runs(
    State(state): State<Arc<AppState>>,
    user: AuthUser,
    Query(q): Query<HashMap<String, String>>,
) -> Response {
    if require_role(&user, Role::Admin).is_err() {
        return forbidden();
    }
    let failed_only = q.get("failed").is_some_and(|v| v == "1" || v == "true");
    let runs: Vec<SyncRunDto> = {
        let db = state.db.lock().await;
        mangaread_core::db::list_sync_runs(&db, failed_only, 100)
            .unwrap_or_default()
            .into_iter()
            .map(|r| SyncRunDto {
                id: r.id,
                source: r.source,
                kind: r.kind,
                target_id: r.target_id,
                status: r.status,
                items: r.items,
                error: r.error,
                started_at: r.started_at,
                finished_at: r.finished_at,
            })
            .collect()
    };
    let progress = state.auto_sync.lock().await;
    Json(serde_json::json!({
        "running": progress.running,
        "current": progress.current,
        "total": progress.total,
        "last_finished": progress.last_finished,
        "runs": runs,
    }))
    .into_response()
}

pub async fn run_sync_now(State(state): State<Arc<AppState>>, user: AuthUser) -> Response {
    if require_role(&user, Role::Admin).is_err() {
        return forbidden();
    }
    state.sync_wake.notify_one();
    Json(serde_json::json!({ "ok": true })).into_response()
}

pub async fn retry_sync_run(
    State(state): State<Arc<AppState>>,
    user: AuthUser,
    Path(id): Path<i64>,
) -> Response {
    if require_role(&user, Role::Admin).is_err() {
        return forbidden();
    }
    let run = {
        let db = state.db.lock().await;
        mangaread_core::db::get_sync_run(&db, id).ok()
    };
    let Some(r) = run else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let job = match (r.kind.as_str(), r.target_id) {
        ("manga", Some(tid)) => crate::scraper_helper::Job::Manga(tid),
        ("chapter", Some(tid)) => crate::scraper_helper::Job::Chapter(tid),
        _ => return bad_request("Only manga or chapter runs can be retried."),
    };
    let started = (state.spawn_job)(job);
    Json(serde_json::json!({ "ok": true, "started": started })).into_response()
}

// ── Users ──

#[derive(Serialize)]
pub struct AdminUserDto {
    pub id: i64,
    pub name: String,
    pub email: String,
    pub role: String,
    pub banned: bool,
    pub created_at: String,
}

pub async fn list_users(State(state): State<Arc<AppState>>, user: AuthUser) -> Response {
    if require_role(&user, Role::Admin).is_err() {
        return forbidden();
    }
    let db = state.db.lock().await;
    let users: Vec<AdminUserDto> = mangaread_core::db::list_users(&db)
        .unwrap_or_default()
        .into_iter()
        .map(|u| AdminUserDto {
            id: u.id,
            name: u.name,
            email: u.email,
            role: u.role.as_str().into(),
            banned: u.banned_at.is_some(),
            created_at: u.created_at,
        })
        .collect();
    Json(serde_json::json!({ "users": users, "self_id": user.id })).into_response()
}

#[derive(Deserialize)]
pub struct RolePayload {
    pub role: String,
}

pub async fn set_user_role(
    State(state): State<Arc<AppState>>,
    user: AuthUser,
    Path(id): Path<i64>,
    Json(body): Json<RolePayload>,
) -> Response {
    if require_role(&user, Role::Admin).is_err() {
        return forbidden();
    }
    let role = match body.role.as_str() {
        "member" => Role::Member,
        "moderator" => Role::Moderator,
        "admin" => Role::Admin,
        _ => return bad_request("Invalid role."),
    };
    let db = state.db.lock().await;
    if let Err(e) = mangaread_core::db::set_user_role(&db, id, &role) {
        return bad_request(&e.to_string());
    }
    let _ = mangaread_core::db::insert_mod_log(&db, user.id, "role", Some(id), role.as_str());
    Json(serde_json::json!({ "ok": true })).into_response()
}

#[derive(Deserialize)]
pub struct BanPayload {
    pub banned: bool,
}

pub async fn set_user_ban(
    State(state): State<Arc<AppState>>,
    user: AuthUser,
    Path(id): Path<i64>,
    Json(body): Json<BanPayload>,
) -> Response {
    if require_role(&user, Role::Admin).is_err() {
        return forbidden();
    }
    if id == user.id {
        return bad_request("Cannot ban yourself.");
    }
    let now = now_utc_string();
    let db = state.db.lock().await;
    if let Err(e) = mangaread_core::db::set_user_banned(&db, id, body.banned, &now) {
        return bad_request(&e.to_string());
    }
    let act = if body.banned { "ban" } else { "unban" };
    let _ = mangaread_core::db::insert_mod_log(&db, user.id, act, Some(id), "");
    Json(serde_json::json!({ "ok": true })).into_response()
}

// ── Email (Resend) ──

#[derive(Deserialize)]
pub struct EmailPayload {
    #[serde(default)]
    pub resend_api_key: String,
    #[serde(default)]
    pub clear_key: bool,
    #[serde(default)]
    pub email_from: String,
    #[serde(default)]
    pub allow_unverified: bool,
}

pub async fn get_email(State(state): State<Arc<AppState>>, user: AuthUser) -> Response {
    if require_role(&user, Role::Admin).is_err() {
        return forbidden();
    }
    let db = state.db.lock().await;
    let map = mangaread_core::db::all_settings(&db).unwrap_or_default();
    let has_resend_key = crate::email::MailSettings::load(&db).is_some();
    let email_from = map
        .get(crate::email::EMAIL_FROM_SETTING)
        .cloned()
        .unwrap_or_default();
    let allow_unverified = map
        .get(crate::email::ALLOW_UNVERIFIED_KEY)
        .is_some_and(|s| s == "1" || s == "true");
    Json(serde_json::json!({
        "has_resend_key": has_resend_key,
        "email_from": email_from,
        "allow_unverified": allow_unverified,
    }))
    .into_response()
}

pub async fn save_email(
    State(state): State<Arc<AppState>>,
    user: AuthUser,
    Json(body): Json<EmailPayload>,
) -> Response {
    if require_role(&user, Role::Admin).is_err() {
        return forbidden();
    }
    let key = body.resend_api_key.trim();
    if !body.clear_key && !key.is_empty() && !key.starts_with("re_") {
        return bad_request("Resend API key should start with re_");
    }
    let db = state.db.lock().await;
    if body.clear_key {
        let _ = mangaread_core::db::set_setting(
            &db,
            crate::email::RESEND_API_KEY_SETTING,
            "",
            user.id,
        );
    } else if !key.is_empty() {
        let _ = mangaread_core::db::set_setting(
            &db,
            crate::email::RESEND_API_KEY_SETTING,
            key,
            user.id,
        );
    }
    let _ = mangaread_core::db::set_setting(
        &db,
        crate::email::EMAIL_FROM_SETTING,
        body.email_from.trim(),
        user.id,
    );
    let _ = mangaread_core::db::set_setting(
        &db,
        crate::email::ALLOW_UNVERIFIED_KEY,
        if body.allow_unverified { "1" } else { "0" },
        user.id,
    );
    Json(serde_json::json!({ "ok": true })).into_response()
}

pub async fn test_email(State(state): State<Arc<AppState>>, user: AuthUser) -> Response {
    if require_role(&user, Role::Admin).is_err() {
        return forbidden();
    }
    let (settings, to, site_title) = {
        let db = state.db.lock().await;
        let Some(settings) = crate::email::MailSettings::load(&db) else {
            return bad_request("Configure a Resend API key first.");
        };
        let Ok(u) = mangaread_core::db::find_user_by_id(&db, user.id) else {
            return StatusCode::INTERNAL_SERVER_ERROR.into_response();
        };
        let cfg = crate::config::site_config(&db);
        (settings, u.email, cfg.site_title)
    };
    match state
        .mailer
        .send(
            &settings,
            &to,
            &format!("{site_title} — Resend test"),
            "Resend is configured and working.",
        )
        .await
    {
        Ok(()) => Json(serde_json::json!({ "ok": true, "to": to })).into_response(),
        Err(e) => bad_request(&e),
    }
}

// ── Moderation ──

#[derive(Serialize)]
pub struct ReportItemDto {
    pub comment_id: i64,
    pub series_title: String,
    pub chapter_number: f64,
    pub chapter_href: Option<String>,
    pub author_id: i64,
    pub author_name: String,
    pub body: String,
    pub report_count: i64,
    pub reasons: Vec<String>,
}

pub async fn list_reports(State(state): State<Arc<AppState>>, user: AuthUser) -> Response {
    if require_role(&user, Role::Moderator).is_err() {
        return forbidden();
    }
    let db = state.db.lock().await;
    let reports: Vec<ReportItemDto> = mangaread_core::db::list_open_reports(&db, 50)
        .unwrap_or_default()
        .into_iter()
        .map(|r| {
            let chapter_href = mangaread_core::db::find_chapter_in_series(
                &db,
                r.comment.series_id,
                r.comment.chapter_number,
            )
            .ok()
            .flatten()
            .map(|(mid, cid)| format!("/read/{mid}/{cid}"));
            ReportItemDto {
                comment_id: r.comment.id,
                series_title: r.series_title,
                chapter_number: r.comment.chapter_number,
                chapter_href,
                author_id: r.comment.user_id,
                author_name: r.comment.author,
                body: r.comment.body,
                report_count: r.report_count,
                reasons: r.reasons,
            }
        })
        .collect();
    Json(serde_json::json!({ "reports": reports })).into_response()
}

pub async fn hide_comment(
    State(state): State<Arc<AppState>>,
    user: AuthUser,
    Path(id): Path<i64>,
) -> Response {
    if require_role(&user, Role::Moderator).is_err() {
        return forbidden();
    }
    let db = state.db.lock().await;
    if mangaread_core::db::set_comment_hidden(&db, id, user.id, true).is_err() {
        return StatusCode::INTERNAL_SERVER_ERROR.into_response();
    }
    let _ = mangaread_core::db::resolve_reports(&db, id, user.id);
    let _ = mangaread_core::db::insert_mod_log(&db, user.id, "hide_comment", None, &format!("#{id}"));
    Json(serde_json::json!({ "ok": true })).into_response()
}

pub async fn dismiss_report(
    State(state): State<Arc<AppState>>,
    user: AuthUser,
    Path(id): Path<i64>,
) -> Response {
    if require_role(&user, Role::Moderator).is_err() {
        return forbidden();
    }
    let db = state.db.lock().await;
    if mangaread_core::db::resolve_reports(&db, id, user.id).is_err() {
        return StatusCode::INTERNAL_SERVER_ERROR.into_response();
    }
    let _ = mangaread_core::db::insert_mod_log(
        &db,
        user.id,
        "dismiss_report",
        None,
        &format!("#{id}"),
    );
    Json(serde_json::json!({ "ok": true })).into_response()
}
