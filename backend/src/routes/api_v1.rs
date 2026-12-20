//! Versioned JSON API (`/api/v1/*`) for the decoupled Astro frontend.
//!
//! Keeps the Rust/Axum server strictly separated from presentation so the
//! standalone Astro SSR app can render every public, reader, library, auth,
//! and settings view against a typed JSON contract.

use axum::{
    extract::{Path, Query, State},
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Json, Response},
};
use mangaread_core::domain::{Role, Shelf};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::sync::Arc;

use crate::{
    AppState,
    auth::{
        AuthUser, SESSION_COOKIE, hash_password, lifetime_for_remember, new_token,
        session_expires_at, set_cookie_value, token_from_headers, verify_password,
    },
};

#[derive(Serialize)]
pub struct UserDto {
    pub id: i64,
    pub name: String,
    pub role: String,
    pub locale: String,
}

#[derive(Serialize)]
pub struct OAuthProviderDto {
    pub key: &'static str,
    pub label: &'static str,
}

#[derive(Serialize)]
pub struct MetaResponse {
    pub site_title: String,
    pub tagline: String,
    pub accent: String,
    pub bg_page: String,
    pub home_sections: Vec<String>,
    pub oauth_providers: Vec<OAuthProviderDto>,
    pub user: Option<UserDto>,
    pub needs_setup: bool,
    pub signup_mode: &'static str,
    pub password_reset: bool,
}

#[derive(Serialize)]
pub struct SeriesCardDto {
    pub id: i64,
    pub title: String,
    pub cover_url: Option<String>,
    pub chapter_count: i64,
}

#[derive(Serialize)]
pub struct ContinueDto {
    pub series_id: i64,
    pub series_title: String,
    pub cover_url: Option<String>,
    pub manga_id: i64,
    pub chapter_id: i64,
    pub chapter_number: f64,
    pub page: i64,
    pub is_next: bool,
}

#[derive(Serialize)]
pub struct RecentChapterDto {
    pub series_id: i64,
    pub manga_id: i64,
    pub chapter_id: i64,
    pub series_title: String,
    pub cover_url: Option<String>,
    pub chapter_number: f64,
    pub chapter_title: Option<String>,
    pub created_at: String,
}

#[derive(Serialize)]
pub struct HomeResponse {
    pub continuing: Vec<ContinueDto>,
    pub library_new: Vec<RecentChapterDto>,
    pub recent: Vec<RecentChapterDto>,
    pub featured: Vec<SeriesCardDto>,
}

#[derive(Serialize)]
pub struct SeriesListResponse {
    pub cards: Vec<SeriesCardDto>,
    pub next: Option<String>,
    pub sort: String,
    pub q: String,
    /// Number of matches for a search; `null` when browsing (no `q`).
    pub total: Option<i64>,
}

#[derive(Serialize)]
pub struct ChapterLinkDto {
    pub manga_id: i64,
    pub chapter_id: i64,
    pub number: f64,
}

#[derive(Serialize)]
pub struct SeriesDetailResponse {
    pub id: i64,
    pub title: String,
    pub description: Option<String>,
    pub author: Option<String>,
    pub cover_url: Option<String>,
    pub hidden: bool,
    pub fresh: bool,
    pub primary_manga_id: i64,
    pub chapter_count: usize,
    pub current_shelf: Option<String>,
    pub first_chapter: Option<ChapterLinkDto>,
    pub chapters: Vec<ChapterLinkDto>,
}

#[derive(Serialize)]
pub struct ReaderPageDto {
    pub index: usize,
    pub url: String,
}

#[derive(Serialize)]
pub struct ReaderChapterStubDto {
    pub id: i64,
    pub manga_id: i64,
    pub number: f64,
}

#[derive(Serialize)]
pub struct ReaderUpcomingDto {
    pub id: i64,
    pub number: f64,
    pub prefetch_urls: Vec<String>,
}

#[derive(Serialize)]
pub struct ReaderNoteDto {
    pub id: i64,
    pub page: i64,
    pub body: String,
    pub created_at: String,
}

#[derive(Serialize)]
pub struct ReaderChapterResponse {
    pub manga_id: i64,
    pub series_id: Option<i64>,
    pub manga_title: String,
    pub back_url: String,
    pub chapter_id: i64,
    pub chapter_number: f64,
    pub chapter_title: Option<String>,
    pub syncing: bool,
    pub total_pages: usize,
    pub pages: Vec<ReaderPageDto>,
    pub prev_chapter: Option<ReaderChapterStubDto>,
    pub next_chapter: Option<ReaderChapterStubDto>,
    pub upcoming: Vec<ReaderUpcomingDto>,
    pub prefs: mangaread_core::ReaderPrefs,
    pub notes: Vec<ReaderNoteDto>,
    pub comment_count: i64,
}

#[derive(Serialize)]
pub struct ShelfCountDto {
    pub shelf: &'static str,
    pub label: &'static str,
    pub count: i64,
}

#[derive(Serialize)]
pub struct LibraryResponse {
    pub authenticated: bool,
    pub active: &'static str,
    pub counts: Vec<ShelfCountDto>,
    pub cards: Vec<SeriesCardDto>,
}

#[derive(Deserialize)]
pub struct ShelfUpdateRequest {
    pub shelf: String,
}

#[derive(Deserialize)]
pub struct LoginRequest {
    pub email: String,
    pub password: String,
    #[serde(default)]
    pub remember: bool,
}

#[derive(Deserialize)]
pub struct SetupPayload {
    pub token: String,
    pub name: String,
    pub email: String,
    pub password: String,
}

#[derive(Deserialize)]
pub struct ProfileUpdateRequest {
    pub name: String,
    pub locale: String,
}

#[derive(Deserialize)]
pub struct PasswordUpdateRequest {
    pub current: String,
    pub new: String,
}

fn role_str(r: Role) -> &'static str {
    match r {
        Role::Admin => "admin",
        Role::Moderator => "moderator",
        Role::Member => "member",
    }
}

fn user_locale(conn: &rusqlite::Connection, user_id: i64) -> String {
    conn.query_row(
        "SELECT locale FROM users WHERE id = ?1",
        rusqlite::params![user_id],
        |row| row.get::<_, String>(0),
    )
    .unwrap_or_else(|_| "en".into())
}

fn map_card(c: mangaread_core::domain::SeriesCard) -> SeriesCardDto {
    SeriesCardDto {
        id: c.id,
        title: c.title,
        cover_url: c.cover_url,
        chapter_count: c.chapter_count,
    }
}

fn map_recent(r: mangaread_core::domain::RecentChapter) -> RecentChapterDto {
    RecentChapterDto {
        series_id: r.series_id,
        manga_id: r.manga_id,
        chapter_id: r.chapter_id,
        series_title: r.series_title,
        cover_url: r.cover_url,
        chapter_number: r.chapter_number,
        chapter_title: r.chapter_title,
        created_at: r.created_at,
    }
}

/// `GET /api/v1/meta`
pub async fn meta(State(state): State<Arc<AppState>>, user: Option<AuthUser>) -> Response {
    let db = state.db.lock().await;
    let cfg = crate::config::site_config(&db);
    let tagline = mangaread_core::db::get_setting(&db, "site_tagline")
        .ok()
        .flatten()
        .filter(|t| !t.trim().is_empty())
        .unwrap_or_else(|| "Read, track, and discover manga.".into());
    let home_sections = mangaread_core::db::get_setting(&db, "home_sections")
        .ok()
        .flatten()
        .unwrap_or_default()
        .split(',')
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect();
    let user_dto = user.map(|u| UserDto {
        locale: user_locale(&db, u.id),
        id: u.id,
        name: u.name,
        role: role_str(u.role).into(),
    });
    let needs_setup = mangaread_core::db::count_users(&db).unwrap_or(0) == 0;
    let signup_mode = match crate::email::signup_mode(&db) {
        crate::email::SignupMode::Email => "email",
        crate::email::SignupMode::Direct => "direct",
        crate::email::SignupMode::Closed => "closed",
    };
    let password_reset = crate::email::MailSettings::load(&db).is_some();
    let oauth_providers = crate::oauth::configured_providers()
        .into_iter()
        .map(|p| OAuthProviderDto {
            key: p.key(),
            label: match p {
                crate::oauth::Provider::Google => "Google",
                crate::oauth::Provider::Github => "GitHub",
                crate::oauth::Provider::Discord => "Discord",
            },
        })
        .collect();

    let cache = if user_dto.is_none() {
        "public, max-age=15, stale-while-revalidate=60"
    } else {
        "private, no-cache"
    };

    (
        [(header::CACHE_CONTROL, cache)],
        Json(MetaResponse {
            site_title: cfg.site_title,
            tagline,
            accent: cfg.accent,
            bg_page: cfg.bg_page,
            home_sections,
            oauth_providers,
            user: user_dto,
            needs_setup,
            signup_mode,
            password_reset,
        }),
    )
        .into_response()
}

/// `GET /api/v1/home`
pub async fn home(
    State(state): State<Arc<AppState>>,
    user: Option<AuthUser>,
) -> Json<HomeResponse> {
    let db = state.db.lock().await;
    let recent = mangaread_core::db::list_recent_chapters(&db, 30)
        .unwrap_or_default()
        .into_iter()
        .map(map_recent)
        .collect();
    let (continuing, library_new) = match &user {
        Some(u) => (
            mangaread_core::db::continue_reading(&db, u.id, 12)
                .unwrap_or_default()
                .into_iter()
                .map(|i| ContinueDto {
                    series_id: i.series_id,
                    series_title: i.series_title,
                    cover_url: i.cover_url,
                    manga_id: i.manga_id,
                    chapter_id: i.chapter_id,
                    chapter_number: i.chapter_number,
                    page: i.page,
                    is_next: i.is_next,
                })
                .collect(),
            mangaread_core::db::library_updates(&db, u.id, 10)
                .unwrap_or_default()
                .into_iter()
                .map(map_recent)
                .collect(),
        ),
        None => (Vec::new(), Vec::new()),
    };
    let featured =
        mangaread_core::db::browse_series(&db, mangaread_core::db::BrowseSort::Updated, None, 12)
            .map(|p| p.cards.into_iter().map(map_card).collect())
            .unwrap_or_default();

    Json(HomeResponse {
        continuing,
        library_new,
        recent,
        featured,
    })
}

/// `GET /api/v1/series?q=&sort=&after=`
pub async fn series_list(
    State(state): State<Arc<AppState>>,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    let search = query.get("q").map(|s| s.trim()).unwrap_or("");
    let sort_param = query.get("sort").map(String::as_str).unwrap_or("");
    let after = query.get("after").map(String::as_str);
    let db = state.db.lock().await;

    let (cards, next, total, sort_echo) = if search.is_empty() {
        let sort = mangaread_core::db::BrowseSort::from_param(sort_param);
        let page = mangaread_core::db::browse_series(&db, sort, after, 48).unwrap_or(
            mangaread_core::db::BrowsePage {
                cards: Vec::new(),
                next: None,
            },
        );
        (page.cards, page.next, None, sort.param().to_string())
    } else {
        let sort = mangaread_core::db::SearchSort::from_param(sort_param);
        let page = mangaread_core::db::search_series_cards_paged(&db, search, sort, after, 48)
            .unwrap_or(mangaread_core::db::SearchPage {
                cards: Vec::new(),
                next: None,
                total: 0,
            });
        (
            page.cards,
            page.next,
            Some(page.total),
            sort.param().to_string(),
        )
    };

    (
        [(
            header::CACHE_CONTROL,
            "public, max-age=15, stale-while-revalidate=60",
        )],
        Json(SeriesListResponse {
            cards: cards.into_iter().map(map_card).collect(),
            next,
            sort: sort_echo,
            q: search.into(),
            total,
        }),
    )
        .into_response()
}

/// `GET /api/v1/series/{id}`
pub async fn series_detail(
    State(state): State<Arc<AppState>>,
    Path(id): Path<i64>,
    user: Option<AuthUser>,
) -> Response {
    let is_admin = user.as_ref().is_some_and(|u| u.role == Role::Admin);
    let db = state.db.lock().await;
    let Ok(s) = mangaread_core::db::get_series_by_id(&db, id) else {
        return (
            StatusCode::NOT_FOUND,
            Json(serde_json::json!({ "ok": false, "error": "series not found" })),
        )
            .into_response();
    };
    if s.hidden && !is_admin {
        return (
            StatusCode::NOT_FOUND,
            Json(serde_json::json!({ "ok": false, "error": "series not found" })),
        )
            .into_response();
    }
    let manga_entries = mangaread_core::db::list_manga_by_series(&db, id).unwrap_or_default();
    let Some(primary) = mangaread_core::service::series::pick_primary(&manga_entries, &db)
        .or_else(|| manga_entries.first())
    else {
        return (
            StatusCode::NOT_FOUND,
            Json(serde_json::json!({ "ok": false, "error": "series has no entries" })),
        )
            .into_response();
    };

    let fresh = mangaread_core::service::series::is_series_fresh(&manga_entries, &db, 30);
    if !fresh {
        (state.spawn_job)(crate::scraper_helper::Job::Manga(primary.id));
    }

    let pref_src = mangaread_core::service::series::preferred_source(&manga_entries, &db)
        .unwrap_or("")
        .to_string();
    let merged = mangaread_core::service::series::merge_chapters(&manga_entries, &pref_src, &db);
    let chapters: Vec<ChapterLinkDto> = merged
        .iter()
        .map(|c| ChapterLinkDto {
            manga_id: c.manga_id,
            chapter_id: c.chapter_id,
            number: c.number,
        })
        .collect();
    let first_chapter =
        mangaread_core::service::series::first_chapter(&manga_entries, &db).map(|fc| {
            ChapterLinkDto {
                manga_id: fc.manga_id,
                chapter_id: fc.chapter_id,
                number: fc.number,
            }
        });
    let cover_url = s
        .cover_override
        .clone()
        .or_else(|| primary.cover_url.clone());
    let current_shelf = user.as_ref().and_then(|u| {
        mangaread_core::db::get_shelf(&db, u.id, s.id)
            .ok()
            .flatten()
            .map(|sh| sh.as_str().to_string())
    });

    Json(SeriesDetailResponse {
        id: s.id,
        title: s.title,
        description: primary
            .description
            .as_deref()
            .and_then(mangaread_core::domain::clean_description),
        author: primary.author.clone(),
        cover_url,
        hidden: s.hidden,
        fresh,
        primary_manga_id: primary.id,
        chapter_count: chapters.len(),
        current_shelf,
        first_chapter,
        chapters,
    })
    .into_response()
}

/// `GET /api/v1/read/{manga_id}/{chapter_id}`
pub async fn read_chapter(
    State(state): State<Arc<AppState>>,
    user: Option<AuthUser>,
    Path((manga_id, chapter_id)): Path<(i64, i64)>,
) -> Response {
    let (manga, chapter, needs_sync) = {
        let db = state.db.lock().await;
        let Ok(manga) = mangaread_core::db::get_manga_by_id(&db, manga_id) else {
            return (
                StatusCode::NOT_FOUND,
                Json(serde_json::json!({ "ok": false, "error": "manga not found" })),
            )
                .into_response();
        };
        let Ok(chapter) = mangaread_core::db::get_chapter_by_id(&db, chapter_id) else {
            return (
                StatusCode::NOT_FOUND,
                Json(serde_json::json!({ "ok": false, "error": "chapter not found" })),
            )
                .into_response();
        };
        if chapter.manga_id != manga_id {
            return (
                StatusCode::NOT_FOUND,
                Json(serde_json::json!({ "ok": false, "error": "chapter mismatch" })),
            )
                .into_response();
        }
        let is_admin = user.as_ref().is_some_and(|u| u.role == Role::Admin);
        let hidden = manga.series_id.is_some_and(|sid| {
            mangaread_core::db::get_series_by_id(&db, sid).is_ok_and(|s| s.hidden)
        });
        if hidden && !is_admin {
            return (
                StatusCode::NOT_FOUND,
                Json(serde_json::json!({ "ok": false, "error": "chapter not found" })),
            )
                .into_response();
        }
        let pages = mangaread_core::db::list_pages_by_chapter(&db, chapter.id).unwrap_or_default();
        (manga, chapter, pages.is_empty())
    };

    if needs_sync {
        (state.spawn_job)(crate::scraper_helper::Job::Chapter(chapter_id));
    }

    let db = state.db.lock().await;
    let pages = mangaread_core::db::list_pages_by_chapter(&db, chapter.id).unwrap_or_default();
    let back_url = match manga.series_id {
        Some(sid) => format!("/series/{sid}"),
        None => "/series".into(),
    };
    let all_chapters =
        mangaread_core::db::list_chapters_by_manga(&db, manga_id).unwrap_or_default();
    let current_idx = all_chapters.iter().position(|c| c.id == chapter.id);
    let prev_chapter = current_idx
        .and_then(|i| i.checked_sub(1))
        .and_then(|i| all_chapters.get(i))
        .map(|c| ReaderChapterStubDto {
            id: c.id,
            manga_id,
            number: c.number,
        });
    let next_chapter =
        current_idx
            .and_then(|i| all_chapters.get(i + 1))
            .map(|c| ReaderChapterStubDto {
                id: c.id,
                manga_id,
                number: c.number,
            });
    let upcoming: Vec<ReaderUpcomingDto> = current_idx
        .map(|i| all_chapters.iter().skip(i + 1).take(3).collect::<Vec<_>>())
        .unwrap_or_default()
        .into_iter()
        .map(|c| {
            let prefetch_urls = mangaread_core::db::list_pages_by_chapter(&db, c.id)
                .unwrap_or_default()
                .into_iter()
                .take(3)
                .map(|p| crate::image_proxy::page_src(&p))
                .collect();
            ReaderUpcomingDto {
                id: c.id,
                number: c.number,
                prefetch_urls,
            }
        })
        .collect();

    let prefs = match user.as_ref() {
        Some(u) => mangaread_core::db::get_reader_prefs(&db, u.id).unwrap_or_default(),
        None => mangaread_core::ReaderPrefs::default(),
    };
    let notes = match user.as_ref() {
        Some(u) => mangaread_core::db::list_notes(&db, u.id, chapter.id)
            .unwrap_or_default()
            .into_iter()
            .map(|n| ReaderNoteDto {
                id: n.id,
                page: n.page,
                body: n.body,
                created_at: n.created_at,
            })
            .collect(),
        None => Vec::new(),
    };
    let comment_count = manga
        .series_id
        .map(|sid| {
            mangaread_core::db::count_visible_comments(&db, sid, chapter.number).unwrap_or(0)
        })
        .unwrap_or(0);

    let page_dtos: Vec<ReaderPageDto> = pages
        .iter()
        .enumerate()
        .map(|(i, p)| ReaderPageDto {
            index: i + 1,
            url: crate::image_proxy::page_src(p),
        })
        .collect();

    Json(ReaderChapterResponse {
        manga_id,
        series_id: manga.series_id,
        manga_title: manga.title,
        back_url,
        chapter_id: chapter.id,
        chapter_number: chapter.number,
        chapter_title: chapter.title,
        syncing: needs_sync,
        total_pages: page_dtos.len(),
        pages: page_dtos,
        prev_chapter,
        next_chapter,
        upcoming,
        prefs,
        notes,
        comment_count,
    })
    .into_response()
}

/// `GET /api/v1/library?shelf=`
pub async fn library(
    State(state): State<Arc<AppState>>,
    user: Option<AuthUser>,
    Query(q): Query<HashMap<String, String>>,
) -> Json<LibraryResponse> {
    let active = q
        .get("shelf")
        .and_then(|s| Shelf::parse(s))
        .unwrap_or(Shelf::Reading);

    let Some(u) = user else {
        return Json(LibraryResponse {
            authenticated: false,
            active: active.as_str(),
            counts: Shelf::ALL
                .into_iter()
                .map(|s| ShelfCountDto {
                    shelf: s.as_str(),
                    label: s.label(),
                    count: 0,
                })
                .collect(),
            cards: Vec::new(),
        });
    };

    let db = state.db.lock().await;
    let counts = mangaread_core::db::library_counts(&db, u.id)
        .unwrap_or_default()
        .into_iter()
        .map(|(s, n)| ShelfCountDto {
            shelf: s.as_str(),
            label: s.label(),
            count: n,
        })
        .collect();
    let cards = mangaread_core::db::list_shelf(&db, u.id, active)
        .unwrap_or_default()
        .into_iter()
        .map(map_card)
        .collect();

    Json(LibraryResponse {
        authenticated: true,
        active: active.as_str(),
        counts,
        cards,
    })
}

/// `POST /api/v1/library/{series_id}`
pub async fn set_shelf(
    State(state): State<Arc<AppState>>,
    user: AuthUser,
    Path(series_id): Path<i64>,
    Json(body): Json<ShelfUpdateRequest>,
) -> Response {
    let db = state.db.lock().await;
    let visible = mangaread_core::db::get_series_by_id(&db, series_id).is_ok_and(|s| !s.hidden);
    if !visible {
        return (
            StatusCode::NOT_FOUND,
            Json(serde_json::json!({ "ok": false, "error": "series not found" })),
        )
            .into_response();
    }
    if body.shelf == "remove" {
        if mangaread_core::db::set_bookmark(&db, user.id, series_id, false).is_err() {
            return StatusCode::INTERNAL_SERVER_ERROR.into_response();
        }
        return Json(serde_json::json!({ "ok": true, "shelf": null })).into_response();
    }
    let Some(shelf) = Shelf::parse(&body.shelf) else {
        return (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({ "ok": false, "error": "invalid shelf" })),
        )
            .into_response();
    };
    if mangaread_core::db::set_shelf(&db, user.id, series_id, shelf).is_err() {
        return StatusCode::INTERNAL_SERVER_ERROR.into_response();
    }
    Json(serde_json::json!({ "ok": true, "shelf": shelf.as_str() })).into_response()
}

/// `POST /api/v1/auth/login`
pub async fn auth_login(
    State(state): State<Arc<AppState>>,
    Json(form): Json<LoginRequest>,
) -> Response {
    let email_key = format!("login_fail:{}", form.email.trim().to_lowercase());
    const FAIL_WINDOW: std::time::Duration = std::time::Duration::from_secs(15 * 60);
    const MAX_FAILS: usize = 10;
    if !state.rate_limiter.check(&email_key, MAX_FAILS, FAIL_WINDOW) {
        return (
            StatusCode::TOO_MANY_REQUESTS,
            Json(serde_json::json!({
                "ok": false,
                "code": "rate_limited",
                "error": "Too many failed attempts. Please try again later."
            })),
        )
            .into_response();
    }
    let found = {
        let db = state.db.lock().await;
        match mangaread_core::db::find_user_by_email(&db, form.email.trim()) {
            Ok(u) => (u.id, u.name, u.role, u.password_hash, u.banned_at.is_some()),
            Err(_) => {
                state.rate_limiter.allow(&email_key, MAX_FAILS, FAIL_WINDOW);
                return (
                    StatusCode::UNAUTHORIZED,
                    Json(serde_json::json!({ "ok": false, "code": "invalid_credentials", "error": "Invalid email or password" })),
                )
                    .into_response();
            }
        }
    };
    if !verify_password(&form.password, &found.3) {
        state.rate_limiter.allow(&email_key, MAX_FAILS, FAIL_WINDOW);
        return (
            StatusCode::UNAUTHORIZED,
            Json(serde_json::json!({ "ok": false, "code": "invalid_credentials", "error": "Invalid email or password" })),
        )
            .into_response();
    }
    if found.4 {
        return (
            StatusCode::FORBIDDEN,
            Json(serde_json::json!({ "ok": false, "code": "suspended", "error": "This account is suspended." })),
        )
            .into_response();
    }
    let token = new_token();
    let max_age = lifetime_for_remember(form.remember);
    let locale = {
        let db = state.db.lock().await;
        if mangaread_core::db::insert_session(
            &db,
            found.0,
            &token,
            &session_expires_at(max_age),
            "web",
        )
        .is_err()
        {
            return StatusCode::INTERNAL_SERVER_ERROR.into_response();
        }
        user_locale(&db, found.0)
    };
    let cookie = set_cookie_value(&token, max_age);
    (
        StatusCode::OK,
        [(header::SET_COOKIE, cookie)],
        Json(serde_json::json!({
            "ok": true,
            "user": UserDto {
                id: found.0,
                name: found.1,
                role: role_str(found.2).into(),
                locale,
            }
        })),
    )
        .into_response()
}

/// `POST /api/v1/setup` — first-admin setup. Protected by a one-time token
/// printed in the server logs at boot when the user table is empty.
pub async fn complete_setup(
    State(state): State<Arc<AppState>>,
    Json(body): Json<SetupPayload>,
) -> Response {
    {
        let setup_token = state.setup_token.lock().unwrap();
        match setup_token.as_ref() {
            Some(t) if t == body.token.trim() => {}
            _ => {
                return (
                    StatusCode::FORBIDDEN,
                    Json(serde_json::json!({ "ok": false, "error": "Invalid or expired setup token." })),
                )
                    .into_response();
            }
        }
    }

    let name = body.name.trim().to_string();
    if name.is_empty() || name.chars().count() > 80 {
        return (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({ "ok": false, "error": "Name must be 1-80 characters." })),
        )
            .into_response();
    }

    let email = body.email.trim().to_lowercase();
    if !email.contains('@') || !email.contains('.') {
        return (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({ "ok": false, "error": "Invalid email address." })),
        )
            .into_response();
    }

    if body.password.len() < 8 {
        return (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({ "ok": false, "error": "Password must be at least 8 characters." })),
        )
            .into_response();
    }

    let password_hash = match hash_password(&body.password) {
        Ok(h) => h,
        Err(_) => return StatusCode::INTERNAL_SERVER_ERROR.into_response(),
    };

    let db = state.db.lock().await;

    let user_count = mangaread_core::db::count_users(&db).unwrap_or(0);
    if user_count > 0 {
        *state.setup_token.lock().unwrap() = None;
        return (
            StatusCode::CONFLICT,
            Json(serde_json::json!({ "ok": false, "error": "Setup is already complete." })),
        )
            .into_response();
    }

    let user_id = match mangaread_core::db::create_user(
        &db,
        &mangaread_core::domain::NewUser {
            name: name.clone(),
            email: email.clone(),
            password_hash,
            role: Role::Admin,
        },
    ) {
        Ok(id) => id,
        Err(_) => return StatusCode::INTERNAL_SERVER_ERROR.into_response(),
    };

    let token = new_token();
    let max_age = lifetime_for_remember(true);
    if mangaread_core::db::insert_session(&db, user_id, &token, &session_expires_at(max_age), "web")
        .is_err()
    {
        return StatusCode::INTERNAL_SERVER_ERROR.into_response();
    }

    let locale = user_locale(&db, user_id);
    drop(db);

    *state.setup_token.lock().unwrap() = None;

    let cookie = set_cookie_value(&token, max_age);
    (
        StatusCode::OK,
        [(header::SET_COOKIE, cookie)],
        Json(serde_json::json!({
            "ok": true,
            "user": UserDto {
                id: user_id,
                name,
                role: "admin".into(),
                locale,
            }
        })),
    )
        .into_response()
}

/// `POST /api/v1/auth/logout`
pub async fn auth_logout(State(state): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    if let Some(token) = token_from_headers(&headers) {
        let db = state.db.lock().await;
        let _ = mangaread_core::db::delete_session(&db, &token);
    }
    let clear = format!("{SESSION_COOKIE}=; Path=/; HttpOnly; SameSite=Lax; Max-Age=0");
    (
        StatusCode::OK,
        [(header::SET_COOKIE, clear)],
        Json(serde_json::json!({ "ok": true })),
    )
        .into_response()
}

/// `POST /api/v1/settings/profile`
pub async fn update_profile(
    State(state): State<Arc<AppState>>,
    user: AuthUser,
    Json(body): Json<ProfileUpdateRequest>,
) -> Response {
    let name = body.name.trim().to_string();
    if name.is_empty() || name.chars().count() > 32 {
        return (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({ "ok": false, "error": "Name must be 1-32 characters." })),
        )
            .into_response();
    }
    if !matches!(
        body.locale.as_str(),
        "en" | "fr"
            | "es"
            | "de"
            | "ja"
            | "ko"
            | "zh"
            | "pt"
            | "it"
            | "ar"
            | "ru"
            | "id"
            | "vi"
            | "tr"
            | "pl"
    ) {
        return (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({ "ok": false, "error": "Unknown locale." })),
        )
            .into_response();
    }
    let db = state.db.lock().await;
    if mangaread_core::db::update_user_profile(&db, user.id, &name, &body.locale).is_err() {
        return StatusCode::INTERNAL_SERVER_ERROR.into_response();
    }
    Json(serde_json::json!({ "ok": true })).into_response()
}

/// `POST /api/v1/settings/password`
pub async fn update_password(
    State(state): State<Arc<AppState>>,
    user: AuthUser,
    Json(body): Json<PasswordUpdateRequest>,
) -> Response {
    let stored_hash = {
        let db = state.db.lock().await;
        match db.query_row(
            "SELECT password_hash FROM users WHERE id = ?1",
            rusqlite::params![user.id],
            |row| row.get::<_, String>(0),
        ) {
            Ok(h) => h,
            Err(_) => {
                return (
                    StatusCode::BAD_REQUEST,
                    Json(serde_json::json!({ "ok": false, "error": "Invalid current password or new password too short." })),
                )
                    .into_response();
            }
        }
    };
    if !verify_password(&body.current, &stored_hash) || body.new.len() < 8 {
        return (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({ "ok": false, "error": "Invalid current password or new password too short." })),
        )
            .into_response();
    }
    let Ok(new_hash) = hash_password(&body.new) else {
        return StatusCode::INTERNAL_SERVER_ERROR.into_response();
    };
    let db = state.db.lock().await;
    if mangaread_core::db::update_user_password(&db, user.id, &new_hash).is_err() {
        return StatusCode::INTERNAL_SERVER_ERROR.into_response();
    }
    Json(serde_json::json!({ "ok": true })).into_response()
}

/// `GET /api/v1/legal/{kind}`
pub async fn legal(State(state): State<Arc<AppState>>, Path(kind): Path<String>) -> Response {
    let (key, title, fallback) = match kind.as_str() {
        "terms" => (
            "legal_terms",
            "Terms of Service",
            "No terms have been published yet.",
        ),
        "privacy" => (
            "legal_privacy",
            "Privacy Policy",
            "No privacy policy has been published yet.",
        ),
        _ => {
            return (
                StatusCode::NOT_FOUND,
                Json(serde_json::json!({ "ok": false, "error": "not found" })),
            )
                .into_response();
        }
    };
    let db = state.db.lock().await;
    let body = mangaread_core::db::get_setting(&db, key)
        .ok()
        .flatten()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| fallback.into());
    Json(serde_json::json!({ "title": title, "body": body })).into_response()
}
