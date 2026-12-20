//! Per-user server sync APIs: bookmarks, progress, history, migrate.
//!
//! Every endpoint requires `AuthUser` (missing auth → `401` JSON via the
//! extractor). `updated_at` timestamps use `%Y-%m-%d %H:%M:%S` UTC (same
//! format as the session helpers in `crate::auth`).

use axum::{
    Json,
    extract::{Query, State},
    http::StatusCode,
    response::{IntoResponse, Response},
};
use mangaread_core::{db, domain::Progress};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::sync::Arc;

use crate::{AppState, auth::AuthUser};

/// Current UTC time formatted `%Y-%m-%d %H:%M:%S` (matches SQLite datetime).
fn now_utc_string() -> String {
    time::OffsetDateTime::now_utc()
        .format(&time::macros::format_description!(
            "[year]-[month]-[day] [hour]:[minute]:[second]"
        ))
        .expect("UTC timestamp formats")
}

/// Whether `s` is a valid `YYYY-MM-DD HH:MM:SS` timestamp.
fn is_sqlite_timestamp(s: &str) -> bool {
    if s.len() != 19 {
        return false;
    }
    let chars: Vec<char> = s.chars().collect();
    // Positions: 0-3 year, 4 '-', 5-6 month, 7 '-', 8-9 day,
    // 10 ' ', 11-12 hour, 13 ':', 14-15 minute, 16 ':', 17-18 second
    for (i, c) in chars.iter().enumerate() {
        match i {
            4 | 7 => {
                if *c != '-' {
                    return false;
                }
            }
            10 => {
                if *c != ' ' {
                    return false;
                }
            }
            13 | 16 => {
                if *c != ':' {
                    return false;
                }
            }
            _ => {
                if !c.is_ascii_digit() {
                    return false;
                }
            }
        }
    }
    true
}

/// Convert ISO 8601 (`YYYY-MM-DDTHH:MM:SS(.sss)?Z`) to SQLite format.
/// Returns `None` for anything else.
fn iso_to_sqlite(s: &str) -> Option<String> {
    if !s.ends_with('Z') {
        return None;
    }
    let without_z = &s[..s.len() - 1];
    if without_z.len() < 19 || without_z.chars().nth(10) != Some('T') {
        return None;
    }
    let with_space = without_z.replacen('T', " ", 1);
    // Strip fractional seconds if present
    let result = match with_space.find('.') {
        Some(dot_pos) => with_space[..dot_pos].to_string(),
        None => with_space,
    };
    if is_sqlite_timestamp(&result) {
        Some(result)
    } else {
        None
    }
}

/// Normalise a timestamp to `YYYY-MM-DD HH:MM:SS` UTC.
/// Accepts the SQLite format and ISO 8601 (e.g. `2026-12-20T16:26:55.758Z`).
/// Clamps future timestamps to now. Returns `Err(())` for anything else.
fn normalize_timestamp(input: &str) -> Result<String, ()> {
    let input = input.trim();
    let normalized = if is_sqlite_timestamp(input) {
        input.to_string()
    } else if let Some(iso) = iso_to_sqlite(input) {
        iso
    } else {
        return Err(());
    };
    // String comparison works for this format (lexicographic = chronological).
    let now = now_utc_string();
    if normalized > now {
        Ok(now)
    } else {
        Ok(normalized)
    }
}

fn ok() -> Response {
    Json(serde_json::json!({"ok": true})).into_response()
}

fn db_error(e: impl std::fmt::Display) -> Response {
    tracing::warn!("sync api db error: {e}");
    (
        StatusCode::INTERNAL_SERVER_ERROR,
        Json(serde_json::json!({"ok": false, "error": "database error"})),
    )
        .into_response()
}

fn bad_request(msg: &str) -> Response {
    (
        StatusCode::BAD_REQUEST,
        Json(serde_json::json!({"ok": false, "error": msg})),
    )
        .into_response()
}

/// Reading statuses accepted from the frontend client.
fn valid_status(s: &str) -> bool {
    matches!(s, "unread" | "started" | "finished")
}

fn validate_progress(page: i64, status: &str) -> Option<Response> {
    if page < 1 {
        return Some(bad_request("page must be >= 1"));
    }
    if !valid_status(status) {
        return Some(bad_request("invalid status"));
    }
    None
}

/// GET /api/bookmarks → `{"series":[ids]}`.
pub async fn get_bookmarks(State(state): State<Arc<AppState>>, user: AuthUser) -> Response {
    let series = {
        let conn = state.db.lock().await;
        db::list_bookmarks(&conn, user.id)
    };
    match series {
        Ok(series) => Json(serde_json::json!({"series": series})).into_response(),
        Err(e) => db_error(e),
    }
}

#[derive(Deserialize)]
pub struct SetBookmark {
    pub series_id: i64,
    pub bookmarked: bool,
}

/// POST /api/bookmarks `{"series_id":1,"bookmarked":true}` → `{"ok":true}`.
pub async fn set_bookmark(
    State(state): State<Arc<AppState>>,
    user: AuthUser,
    Json(body): Json<SetBookmark>,
) -> Response {
    let res = {
        let conn = state.db.lock().await;
        db::set_bookmark(&conn, user.id, body.series_id, body.bookmarked)
    };
    match res {
        Ok(()) => ok(),
        Err(e) => db_error(e),
    }
}

#[derive(Deserialize)]
pub struct ProgressQuery {
    pub series_id: i64,
}

#[derive(Serialize)]
struct ChapterProgress {
    page: i64,
    status: String,
    updated_at: String,
    /// The chapter's number, so the series page can match progress
    /// saved on another source's copy of the same chapter.
    number: f64,
}

/// GET /api/progress?series_id=1 → `{"chapters":{"<id>":{...}}}`.
pub async fn get_progress(
    State(state): State<Arc<AppState>>,
    user: AuthUser,
    Query(q): Query<ProgressQuery>,
) -> Response {
    let rows = {
        let conn = state.db.lock().await;
        db::list_progress_by_series(&conn, user.id, q.series_id)
    };
    match rows {
        Ok(rows) => {
            let chapters: HashMap<String, ChapterProgress> = rows
                .into_iter()
                .map(|p| {
                    (
                        p.chapter_id.to_string(),
                        ChapterProgress {
                            page: p.page,
                            status: p.status,
                            updated_at: p.updated_at,
                            number: p.number,
                        },
                    )
                })
                .collect();
            Json(serde_json::json!({"chapters": chapters})).into_response()
        }
        Err(e) => db_error(e),
    }
}

#[derive(Deserialize)]
pub struct PostProgress {
    pub chapter_id: i64,
    pub page: i64,
    pub status: String,
}

/// POST /api/progress → server stamps `updated_at` = now UTC.
pub async fn post_progress(
    State(state): State<Arc<AppState>>,
    user: AuthUser,
    Json(body): Json<PostProgress>,
) -> Response {
    if let Some(resp) = validate_progress(body.page, &body.status) {
        return resp;
    }
    let stamped = now_utc_string();
    let res = {
        let conn = state.db.lock().await;
        db::upsert_progress(
            &conn,
            &Progress {
                user_id: user.id,
                chapter_id: body.chapter_id,
                page: body.page,
                status: body.status,
                updated_at: stamped,
            },
        )
    };
    match res {
        Ok(()) => ok(),
        Err(e) => db_error(e),
    }
}

#[derive(Deserialize)]
pub struct PostHistory {
    pub chapter_id: i64,
}

/// POST /api/history `{"chapter_id":12}` → `{"ok":true}`.
pub async fn post_history(
    State(state): State<Arc<AppState>>,
    user: AuthUser,
    Json(body): Json<PostHistory>,
) -> Response {
    let at = now_utc_string();
    let res = {
        let conn = state.db.lock().await;
        db::add_history(&conn, user.id, body.chapter_id, &at)
    };
    match res {
        Ok(()) => ok(),
        Err(e) => db_error(e),
    }
}

#[derive(Deserialize)]
pub struct MigrateProgress {
    pub chapter_id: i64,
    pub page: i64,
    pub status: String,
    pub updated_at: String,
}

#[derive(Deserialize)]
pub struct MigrateRequest {
    #[serde(default)]
    pub bookmarks: Vec<i64>,
    #[serde(default)]
    pub progress: Vec<MigrateProgress>,
}

/// POST /api/migrate: union bookmarks (insert-or-ignore, preserving shelves),
/// upsert progress with the same last-write-wins rule as live writes.
///
/// Tolerant: rows whose series or chapter no longer exists are skipped,
/// not fatal. The transaction is kept for real database errors.
/// `updated_at` accepts `YYYY-MM-DD HH:MM:SS` or ISO 8601, is normalised,
/// and future timestamps are clamped to now. Requests are limited to
/// 2000 bookmarks and 2000 progress rows.
pub async fn post_migrate(
    State(state): State<Arc<AppState>>,
    user: AuthUser,
    Json(body): Json<MigrateRequest>,
) -> Response {
    const MAX_ROWS: usize = 2000;
    if body.bookmarks.len() > MAX_ROWS || body.progress.len() > MAX_ROWS {
        return bad_request("too many rows (max 2000 bookmarks, 2000 progress)");
    }
    for p in &body.progress {
        if let Some(resp) = validate_progress(p.page, &p.status) {
            return resp;
        }
    }
    // Normalise timestamps up front; reject anything unparseable.
    let mut progress_rows: Vec<(i64, i64, String, String)> = Vec::new();
    for p in &body.progress {
        match normalize_timestamp(&p.updated_at) {
            Ok(ts) => progress_rows.push((p.chapter_id, p.page, p.status.clone(), ts)),
            Err(()) => return bad_request("invalid updated_at format"),
        }
    }

    let mut conn = state.db.lock().await;
    let tx = match conn.transaction() {
        Ok(tx) => tx,
        Err(e) => return db_error(e),
    };

    let mut imported_bookmarks = 0usize;
    let mut imported_progress = 0usize;

    // Import bookmarks: skip unknown series, preserve existing shelves.
    for series_id in &body.bookmarks {
        let exists: bool = tx
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM series WHERE id = ?1)",
                rusqlite::params![series_id],
                |row| row.get(0),
            )
            .unwrap_or(false);
        if !exists {
            continue;
        }
        // INSERT OR IGNORE: an existing bookmark keeps its shelf.
        match tx.execute(
            "INSERT OR IGNORE INTO bookmarks (user_id, series_id) VALUES (?1, ?2)",
            rusqlite::params![user.id, series_id],
        ) {
            Ok(_) => imported_bookmarks += 1,
            Err(e) => return db_error(e),
        }
    }

    // Import progress: skip unknown chapters, upsert with normalised time.
    for (chapter_id, page, status, updated_at) in progress_rows {
        let exists: bool = tx
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM chapters WHERE id = ?1)",
                rusqlite::params![chapter_id],
                |row| row.get(0),
            )
            .unwrap_or(false);
        if !exists {
            continue;
        }
        match db::upsert_progress(
            &tx,
            &Progress {
                user_id: user.id,
                chapter_id,
                page,
                status,
                updated_at,
            },
        ) {
            Ok(()) => imported_progress += 1,
            Err(e) => return db_error(e),
        }
    }

    match tx.commit() {
        Ok(()) => Json(serde_json::json!({
            "ok": true,
            "bookmarks": imported_bookmarks,
            "progress": imported_progress
        }))
        .into_response(),
        Err(e) => db_error(e),
    }
}

#[cfg(test)]
mod tests {
    use super::{
        is_sqlite_timestamp, iso_to_sqlite, normalize_timestamp, valid_status, validate_progress,
    };

    #[test]
    fn progress_validation_rejects_bad_status_and_page() {
        assert!(valid_status("started"));
        assert!(valid_status("finished"));
        assert!(valid_status("unread"));
        assert!(!valid_status("bogus"));
        assert!(validate_progress(1, "started").is_none());
        assert!(validate_progress(0, "started").is_some());
        assert!(validate_progress(-1, "finished").is_some());
        assert!(validate_progress(1, "bogus").is_some());
    }

    #[test]
    fn timestamp_validation_and_normalisation() {
        // SQLite format accepted as-is
        assert!(is_sqlite_timestamp("2026-12-20 16:26:55"));
        assert_eq!(
            normalize_timestamp("2020-01-01 12:00:00").unwrap(),
            "2020-01-01 12:00:00"
        );
        // ISO 8601 converted
        assert_eq!(
            iso_to_sqlite("2020-01-01T12:00:00Z").unwrap(),
            "2020-01-01 12:00:00"
        );
        assert_eq!(
            iso_to_sqlite("2020-01-01T12:00:00.758Z").unwrap(),
            "2020-01-01 12:00:00"
        );
        assert_eq!(
            normalize_timestamp("2020-01-01T12:00:00.758Z").unwrap(),
            "2020-01-01 12:00:00"
        );
        // Invalid formats rejected
        assert!(normalize_timestamp("not a date").is_err());
        assert!(normalize_timestamp("2026/12/20 16:26:55").is_err());
        assert!(normalize_timestamp("").is_err());
        // Future timestamps clamped to now
        let future = normalize_timestamp("2099-12-31 23:59:59").unwrap();
        let now = super::now_utc_string();
        assert!(future <= now, "future clamped to now: {future} <= {now}");
    }

    #[tokio::test]
    async fn migrate_skips_unknown_ids_and_preserves_shelf() {
        let (app, _admin_cookie) = crate::test_support::app_with_admin().await;
        let (sid, cid) = {
            let db = app.state.db.lock().await;
            let sid = mangaread_core::db::insert_series(&db, "Test Series").unwrap();
            db.execute(
                "INSERT INTO manga (source, source_id, title, detail_url, series_id)
                 VALUES ('src', 'test', 'Test', 'u', ?1)",
                [sid],
            )
            .unwrap();
            let mid = db.last_insert_rowid();
            db.execute(
                "INSERT INTO chapters (manga_id, source_id, number, url) VALUES (?1, '1', 1.0, 'u')",
                [mid],
            )
            .unwrap();
            let cid = db.last_insert_rowid();
            (sid, cid)
        };
        let (user_id, cookie) = app.member("reader@example.com").await;

        // Set a shelf on an existing series, then migrate a bookmark for it
        {
            let db = app.state.db.lock().await;
            mangaread_core::db::set_shelf(
                &db,
                user_id,
                sid,
                mangaread_core::domain::Shelf::Completed,
            )
            .unwrap();
        }

        let body = serde_json::json!({
            "bookmarks": [sid, 9999],
            "progress": [
                {"chapter_id": cid, "page": 5, "status": "started", "updated_at": "2020-01-01T12:00:00.758Z"},
                {"chapter_id": 8888, "page": 1, "status": "started", "updated_at": "2020-01-01 12:00:00"}
            ]
        });
        let res = app.post_json("/api/migrate", body, Some(&cookie)).await;
        assert_eq!(res.status, 200);
        let json: serde_json::Value = serde_json::from_str(&res.body).unwrap();
        assert_eq!(json["ok"], true);
        assert_eq!(
            json["bookmarks"], 1,
            "one valid bookmark imported, unknown skipped"
        );
        assert_eq!(
            json["progress"], 1,
            "one valid progress imported, unknown skipped"
        );

        // Shelf preserved (was Completed, migrate must not change it)
        {
            let db = app.state.db.lock().await;
            let shelf = mangaread_core::db::get_shelf(&db, user_id, sid).unwrap();
            assert_eq!(shelf, Some(mangaread_core::domain::Shelf::Completed));
        }

        // Progress imported with normalised timestamp
        {
            let db = app.state.db.lock().await;
            let updated_at: String = db
                .query_row(
                    "SELECT updated_at FROM progress WHERE user_id = ?1 AND chapter_id = ?2",
                    rusqlite::params![user_id, cid],
                    |r| r.get(0),
                )
                .unwrap();
            assert_eq!(updated_at, "2020-01-01 12:00:00");
        }
    }

    #[tokio::test]
    async fn migrate_rejects_invalid_timestamp_and_excess_rows() {
        let (app, cookie) = crate::test_support::app_with_admin().await;
        let (_uid, _) = app.member("reader@example.com").await;

        // Invalid timestamp → 400
        let body = serde_json::json!({
            "progress": [
                {"chapter_id": 1, "page": 1, "status": "started", "updated_at": "garbage"}
            ]
        });
        let res = app.post_json("/api/migrate", body, Some(&cookie)).await;
        assert_eq!(res.status, 400);

        // Too many rows → 400
        let body = serde_json::json!({
            "bookmarks": vec![1; 2001]
        });
        let res = app.post_json("/api/migrate", body, Some(&cookie)).await;
        assert_eq!(res.status, 400);
    }
}
