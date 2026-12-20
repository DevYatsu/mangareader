//! API endpoints for sync management, progress tracking, and health checks.
//!
//! Provides:
//! - `GET /api/sync-status` — current sync state (errors, active manga IDs)
//! - `POST /api/sync-manga/{id}` — trigger a background manga sync
//! - `GET /api/progress-series?ids=1,2,3` — series info for continue-reading

use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Json, Response};
use mangaread_core::domain::Role;
use serde::{Deserialize, Serialize};
use std::sync::Arc;

use crate::{
    AppState,
    auth::{AuthUser, require_role},
};

/// Response for the sync-status endpoint.
#[derive(Serialize)]
pub struct SyncStatusResponse {
    /// Whether any sync is currently in progress.
    pub syncing: bool,
    /// IDs of manga currently being synced.
    pub manga_ids: Vec<i64>,
    /// The most recent sync error (cleared after reading).
    pub last_error: Option<String>,
    /// Whether the automatic sequential sync loop is running.
    pub auto_sync_running: bool,
    /// Total manga to sync in this pass.
    pub auto_sync_total: i64,
    /// Manga synced so far in this pass.
    pub auto_sync_current: i64,
}

/// Response for the sync-manga trigger endpoint.
#[derive(Serialize)]
pub struct SyncMangaResponse {
    pub ok: bool,
}

/// A series entry for the continue-reading section.
#[derive(Serialize)]
pub struct ProgressSeriesItem {
    pub id: i64,
    pub title: String,
    pub cover_url: Option<String>,
    pub manga_id: i64,
    pub chapter_id: i64,
    pub chapter_number: f64,
    pub page: i64,
    pub total_pages: i64,
}

/// Query parameters for the progress-series endpoint.
#[derive(Deserialize)]
pub struct ProgressQuery {
    /// Comma-separated series IDs.
    pub ids: String,
    /// Optional comma-separated chapter IDs, parallel to `ids` by position.
    /// When present, each series resumes at the chapter at the same position
    /// if that chapter belongs to any manga entry of the series.
    pub chapters: Option<String>,
}

/// Parse `ids` and optional `chapters` into aligned `(series_id, chapter_id)`
/// pairs. Invalid series IDs are dropped, but their raw position is preserved
/// for pairing: `chapters` entry *i* pairs with the *i*-th raw `ids` entry,
/// even if that entry was not a valid number.
fn parse_ids_and_chapters(ids: &str, chapters: Option<&str>) -> Vec<(i64, Option<i64>)> {
    let raw_ids: Vec<Option<i64>> = ids.split(',').map(|s| s.trim().parse().ok()).collect();
    let raw_chapters: Vec<Option<i64>> = chapters
        .map(|c| c.split(',').map(|s| s.trim().parse().ok()).collect())
        .unwrap_or_default();
    raw_ids
        .into_iter()
        .enumerate()
        .filter_map(|(pos, id)| id.map(|id| (id, raw_chapters.get(pos).copied().flatten())))
        .collect()
}

/// `GET /api/sync-status` — return current sync state and drain any stored error.
pub async fn sync_status(State(state): State<Arc<AppState>>) -> Json<SyncStatusResponse> {
    let error = state.sync_error.lock().await.take();
    let manga_ids = state.syncing_manga_ids.lock().await.clone();
    let auto_progress = state.auto_sync.lock().await;
    Json(SyncStatusResponse {
        syncing: !manga_ids.is_empty(),
        manga_ids,
        last_error: error,
        auto_sync_running: auto_progress.running,
        auto_sync_total: auto_progress.total,
        auto_sync_current: auto_progress.current,
    })
}

/// `POST /api/sync-manga/{id}` — trigger a full manga sync in the background.
///
/// The server starts syncing and returns immediately. Callers can poll
/// `/api/sync-status` or rely on the auto-reload on the series page.
///
/// Admin-only: every call launches a headless browser, so an open endpoint
/// lets any visitor exhaust the host's memory. A manga already syncing is
/// not started twice.
pub async fn sync_manga(
    State(state): State<Arc<AppState>>,
    user: AuthUser,
    Path(id): Path<i64>,
) -> Response {
    if require_role(&user, Role::Admin).is_err() {
        return StatusCode::FORBIDDEN.into_response();
    }
    {
        let mut ids = state.syncing_manga_ids.lock().await;
        if ids.contains(&id) {
            return Json(SyncMangaResponse { ok: true }).into_response();
        }
        ids.push(id);
    }

    let state_clone = state.clone();
    std::thread::spawn(move || {
        let rt = tokio::runtime::Runtime::new().expect("bg sync rt");
        rt.block_on(async move {
            let job = crate::scraper_helper::Job::Manga(id);
            if let Err(e) = crate::scraper_helper::run_job(job).await {
                *state_clone.sync_error.lock().await =
                    Some(format!("Sync failed for manga {id}: {e}"));
            }
            state_clone
                .syncing_manga_ids
                .lock()
                .await
                .retain(|&x| x != id);
        });
    });

    Json(SyncMangaResponse { ok: true }).into_response()
}

/// `GET /api/progress-series?ids=1,2,3` — fetch series info for continue-reading.
///
/// Given a comma-separated list of series IDs, returns the series title,
/// cover image, and first chapter info for each. The frontend uses this
/// to build the "Continue Reading" row on the home page.
///
/// An optional `chapters` parameter (comma-separated chapter IDs parallel to
/// `ids` by position) lets signed-out visitors resume at a specific chapter:
/// when the chapter at the same position exists in any manga entry of that
/// series, it is returned with that manga's id; otherwise the first chapter
/// of the primary entry is used as before.
pub async fn progress_series(
    State(state): State<Arc<AppState>>,
    query: Query<ProgressQuery>,
) -> Json<Vec<ProgressSeriesItem>> {
    let pairs = parse_ids_and_chapters(&query.ids, query.chapters.as_deref());

    if pairs.is_empty() {
        return Json(vec![]);
    }

    let db = state.db.lock().await;
    let mut results = Vec::new();

    for (series_id, chapter_id) in pairs {
        let Ok(series) = mangaread_core::db::get_series_by_id(&db, series_id) else {
            continue;
        };
        if series.hidden {
            continue;
        }
        let manga_entries =
            mangaread_core::db::list_manga_by_series(&db, series_id).unwrap_or_default();

        // If a chapter id was provided for this position, look for it in any
        // manga entry of this series.
        let mut found: Option<(
            &mangaread_core::domain::Manga,
            mangaread_core::domain::Chapter,
        )> = None;
        if let Some(ch_id) = chapter_id {
            for m in &manga_entries {
                let chapters =
                    mangaread_core::db::list_chapters_by_manga(&db, m.id).unwrap_or_default();
                if let Some(ch) = chapters.iter().find(|c| c.id == ch_id) {
                    found = Some((m, ch.clone()));
                    break;
                }
            }
        }

        // Fall back to the current behaviour: primary entry's first chapter.
        let (m, ch) = match found {
            Some(pair) => pair,
            None => {
                let primary = mangaread_core::service::series::pick_primary(&manga_entries, &db)
                    .or_else(|| manga_entries.first());
                let Some(m) = primary else {
                    continue;
                };
                let chapters =
                    mangaread_core::db::list_chapters_by_manga(&db, m.id).unwrap_or_default();
                let Some(ch) = chapters.first() else {
                    continue;
                };
                (m, ch.clone())
            }
        };

        let pages = mangaread_core::db::list_pages_by_chapter(&db, ch.id).unwrap_or_default();
        results.push(ProgressSeriesItem {
            id: series_id,
            title: series.title,
            cover_url: series
                .cover_override
                .clone()
                .or_else(|| m.cover_url.clone()),
            manga_id: m.id,
            chapter_id: ch.id,
            chapter_number: ch.number,
            page: 1,
            total_pages: pages.len() as i64,
        });
    }

    Json(results)
}

#[cfg(test)]
mod tests {
    use super::parse_ids_and_chapters;
    use crate::test_support::app_with_admin;

    #[test]
    fn parse_ids_and_chapters_aligns_by_raw_position() {
        // Valid ids, valid chapters.
        assert_eq!(
            parse_ids_and_chapters("1,2,3", Some("10,20,30")),
            vec![(1, Some(10)), (2, Some(20)), (3, Some(30))]
        );
        // Invalid id at position 1: its chapter entry is still consumed,
        // so position 2 pairs with the third chapter, not the second.
        assert_eq!(
            parse_ids_and_chapters("1,abc,3", Some("10,20,30")),
            vec![(1, Some(10)), (3, Some(30))]
        );
        // Invalid chapter entry becomes None but keeps its position.
        assert_eq!(
            parse_ids_and_chapters("1,2", Some("10,xyz")),
            vec![(1, Some(10)), (2, None)]
        );
        // Absent chapters: all None.
        assert_eq!(
            parse_ids_and_chapters("1,2", None),
            vec![(1, None), (2, None)]
        );
        // Shorter chapters list: missing positions are None.
        assert_eq!(
            parse_ids_and_chapters("1,2,3", Some("10")),
            vec![(1, Some(10)), (2, None), (3, None)]
        );
    }

    #[tokio::test]
    async fn progress_series_returns_matching_chapter() {
        let (app, _) = app_with_admin().await;
        let (sid, mid, cid) = {
            let db = app.state.db.lock().await;
            let sid = mangaread_core::db::insert_series(&db, "Alpha").unwrap();
            db.execute(
                "INSERT INTO manga (source, source_id, title, detail_url, series_id)
                 VALUES ('src', 'alpha', 'Alpha', 'https://source.example/alpha', ?1)",
                [sid],
            )
            .unwrap();
            let mid = db.last_insert_rowid();
            // Chapter 1 (first) and chapter 2 (the one we'll request).
            db.execute(
                "INSERT INTO chapters (manga_id, source_id, number, url) VALUES (?1, '1', 1, 'u')",
                [mid],
            )
            .unwrap();
            db.execute(
                "INSERT INTO chapters (manga_id, source_id, number, url) VALUES (?1, '2', 2, 'u')",
                [mid],
            )
            .unwrap();
            let cid: i64 = db
                .query_row(
                    "SELECT id FROM chapters WHERE manga_id = ?1 AND number = 2",
                    [mid],
                    |r| r.get(0),
                )
                .unwrap();
            (sid, mid, cid)
        };
        let body = app
            .get(
                &format!("/api/progress-series?ids={sid}&chapters={cid}"),
                None,
            )
            .await
            .body;
        let items: Vec<serde_json::Value> = serde_json::from_str(&body).unwrap();
        assert_eq!(items.len(), 1);
        assert_eq!(items[0]["manga_id"].as_i64().unwrap(), mid);
        assert_eq!(items[0]["chapter_id"].as_i64().unwrap(), cid);
        assert_eq!(items[0]["chapter_number"].as_f64().unwrap(), 2.0);
    }

    #[tokio::test]
    async fn progress_series_ignores_chapter_from_different_series() {
        let (app, _) = app_with_admin().await;
        let (sid_a, _mid_a, cid_b) = {
            let db = app.state.db.lock().await;
            // Series A with its own chapter.
            let sid_a = mangaread_core::db::insert_series(&db, "Alpha").unwrap();
            db.execute(
                "INSERT INTO manga (source, source_id, title, detail_url, series_id)
                 VALUES ('src', 'alpha', 'Alpha', 'https://source.example/alpha', ?1)",
                [sid_a],
            )
            .unwrap();
            let mid_a = db.last_insert_rowid();
            db.execute(
                "INSERT INTO chapters (manga_id, source_id, number, url) VALUES (?1, '1', 1, 'u')",
                [mid_a],
            )
            .unwrap();
            // Series B with a chapter we will (wrongly) request for A.
            let sid_b = mangaread_core::db::insert_series(&db, "Beta").unwrap();
            db.execute(
                "INSERT INTO manga (source, source_id, title, detail_url, series_id)
                 VALUES ('src', 'beta', 'Beta', 'https://source.example/beta', ?1)",
                [sid_b],
            )
            .unwrap();
            let mid_b = db.last_insert_rowid();
            db.execute(
                "INSERT INTO chapters (manga_id, source_id, number, url) VALUES (?1, '1', 1, 'u')",
                [mid_b],
            )
            .unwrap();
            let cid_b: i64 = db.last_insert_rowid();
            (sid_a, mid_a, cid_b)
        };
        // Request series A with a chapter id that belongs to series B.
        // Should fall back to A's first chapter.
        let body = app
            .get(
                &format!("/api/progress-series?ids={sid_a}&chapters={cid_b}"),
                None,
            )
            .await
            .body;
        let items: Vec<serde_json::Value> = serde_json::from_str(&body).unwrap();
        assert_eq!(items.len(), 1);
        // chapter_number should be 1.0 (A's first chapter), not the B chapter.
        assert_eq!(items[0]["chapter_number"].as_f64().unwrap(), 1.0);
    }

    #[tokio::test]
    async fn progress_series_without_chapters_param_behaves_as_before() {
        let (app, _) = app_with_admin().await;
        let (sid, mid, first_cid, second_cid) = {
            let db = app.state.db.lock().await;
            let sid = mangaread_core::db::insert_series(&db, "Alpha").unwrap();
            db.execute(
                "INSERT INTO manga (source, source_id, title, detail_url, series_id)
                 VALUES ('src', 'alpha', 'Alpha', 'https://source.example/alpha', ?1)",
                [sid],
            )
            .unwrap();
            let mid = db.last_insert_rowid();
            db.execute(
                "INSERT INTO chapters (manga_id, source_id, number, url) VALUES (?1, '1', 1, 'u')",
                [mid],
            )
            .unwrap();
            let first_cid: i64 = db.last_insert_rowid();
            db.execute(
                "INSERT INTO chapters (manga_id, source_id, number, url) VALUES (?1, '2', 2, 'u')",
                [mid],
            )
            .unwrap();
            let second_cid: i64 = db.last_insert_rowid();
            (sid, mid, first_cid, second_cid)
        };
        // No chapters param: should return the first chapter (number 1.0).
        let body = app
            .get(&format!("/api/progress-series?ids={sid}"), None)
            .await
            .body;
        let items: Vec<serde_json::Value> = serde_json::from_str(&body).unwrap();
        assert_eq!(items.len(), 1);
        assert_eq!(items[0]["manga_id"].as_i64().unwrap(), mid);
        assert_eq!(items[0]["chapter_number"].as_f64().unwrap(), 1.0);
        assert_eq!(items[0]["chapter_id"].as_i64().unwrap(), first_cid);
        assert_ne!(items[0]["chapter_id"].as_i64().unwrap(), second_cid);
    }
}
