//! OAuth login entry + callback for google/github/discord.

use axum::{
    extract::{Path, Query, State},
    http::{HeaderMap, StatusCode, header},
    response::{AppendHeaders, IntoResponse, Response},
};
use mangaread_core::domain::{NewUser, Role};
use serde::Deserialize;
use std::sync::Arc;

use crate::{
    AppState,
    auth::{AuthUser, lifetime_for_remember, new_token, session_expires_at, set_cookie_value},
    oauth::{self, Provider},
};

const STATE_COOKIE: &str = "oauth_state";
const NEXT_COOKIE: &str = "oauth_next";

/// State cookie header value. Mirrors `auth.rs`' `MANGAREAD_COOKIE_SECURE`
/// decision so the state and session cookies share one convention.
fn state_cookie_value(value: &str, max_age_secs: i64) -> String {
    let secure = std::env::var("MANGAREAD_COOKIE_SECURE").as_deref() == Ok("1");
    state_cookie_with_secure(value, max_age_secs, secure)
}

/// Pure cookie builder; `secure` is passed in so the logic is testable without
/// mutating process environment variables.
fn state_cookie_with_secure(value: &str, max_age_secs: i64, secure: bool) -> String {
    let mut cookie =
        format!("{STATE_COOKIE}={value}; Path=/; HttpOnly; SameSite=Lax; Max-Age={max_age_secs}");
    if secure {
        cookie.push_str("; Secure");
    }
    cookie
}

/// Validate a `next` return path: must be a local absolute path (starts with
/// a single `/`, no backslash, no control characters, at most 512 bytes).
/// Anything else falls back to `/`.
fn safe_return_path(raw: &str) -> String {
    let path = raw.trim();
    if path.len() > 512
        || !path.starts_with('/')
        || path.starts_with("//")
        || path.contains('\\')
        || path.chars().any(|c| c.is_control())
    {
        return "/".to_string();
    }
    path.to_string()
}

/// Return-path cookie header value. The path is percent-encoded so `;` and
/// non-ASCII bytes cannot break the cookie header.
fn next_cookie_value(value: &str, max_age_secs: i64) -> String {
    let secure = std::env::var("MANGAREAD_COOKIE_SECURE").as_deref() == Ok("1");
    let encoded: String = form_urlencoded::byte_serialize(value.as_bytes()).collect();
    let mut cookie =
        format!("{NEXT_COOKIE}={encoded}; Path=/; HttpOnly; SameSite=Lax; Max-Age={max_age_secs}");
    if secure {
        cookie.push_str("; Secure");
    }
    cookie
}

/// Read and percent-decode the `oauth_next` cookie from request headers.
fn next_from_headers(headers: &HeaderMap) -> Option<String> {
    for raw in headers.get_all(axum::http::header::COOKIE).iter() {
        let Ok(s) = raw.to_str() else { continue };
        for part in s.split(';') {
            let part = part.trim();
            let Some((name, value)) = part.split_once('=') else {
                continue;
            };
            if name.trim() == NEXT_COOKIE {
                let decoded = form_urlencoded::parse(format!("x={value}").as_bytes())
                    .next()
                    .map(|(_, v)| v.into_owned())
                    .unwrap_or_default();
                return Some(decoded);
            }
        }
    }
    None
}

fn error_page(_cfg: &crate::config::SiteConfig, msg: &str, _user: Option<&AuthUser>) -> Response {
    (
        StatusCode::BAD_REQUEST,
        axum::Json(serde_json::json!({ "ok": false, "error": msg })),
    )
        .into_response()
}

#[derive(Deserialize)]
pub struct StartQuery {
    next: Option<String>,
}

/// GET `/auth/{provider}` — set a state cookie, redirect to the provider.
/// No state needed (pure redirect); `user` is accepted and ignored so logged-in
/// users can link-state identically — the callback links by email when matched.
/// An optional `?next=/path` is stored in a short-lived cookie and honoured
/// by the callback as the post-login redirect target.
pub async fn oauth_start(
    Path(provider_key): Path<String>,
    Query(q): Query<StartQuery>,
    user: Option<AuthUser>,
) -> Response {
    let _ = user;
    let Some(p) = Provider::from_key(&provider_key) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let Some((client_id, _)) = oauth::credentials(p) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let state_token = new_token();
    let url = oauth::authorize_url(&p, &oauth::base_url(), &state_token, &client_id);
    // Always written, so an abandoned attempt's path cannot leak into this one.
    let next = safe_return_path(q.next.as_deref().unwrap_or("/"));
    (
        StatusCode::SEE_OTHER,
        AppendHeaders([
            (header::LOCATION, url),
            (header::SET_COOKIE, state_cookie_value(&state_token, 600)),
            (header::SET_COOKIE, next_cookie_value(&next, 600)),
        ]),
        "",
    )
        .into_response()
}

#[derive(Deserialize)]
pub struct CallbackQuery {
    code: Option<String>,
    state: Option<String>,
    error: Option<String>,
}

fn state_from_headers(headers: &HeaderMap) -> Option<String> {
    for raw in headers.get_all(axum::http::header::COOKIE).iter() {
        let Ok(s) = raw.to_str() else { continue };
        for part in s.split(';') {
            let part = part.trim();
            let Some((name, value)) = part.split_once('=') else {
                continue;
            };
            if name.trim() == STATE_COOKIE {
                return Some(value.trim().to_string());
            }
        }
    }
    None
}

/// GET `/auth/{provider}/callback` — verify state, exchange code, find-or-create, session, redirect home.
pub async fn oauth_callback(
    State(state): State<Arc<AppState>>,
    Path(provider_key): Path<String>,
    Query(q): Query<CallbackQuery>,
    headers: HeaderMap,
    user: Option<AuthUser>,
) -> Response {
    let cfg = {
        let db = state.db.lock().await;
        crate::config::site_config(&db)
    };
    let fail = |msg: &str| error_page(&cfg, msg, user.as_ref());
    let Some(p) = Provider::from_key(&provider_key) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let Some((client_id, client_secret)) = oauth::credentials(p) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    if q.error.is_some() {
        return fail("Login with this provider was cancelled.");
    }
    let (Some(code), Some(returned_state)) = (q.code.as_deref(), q.state.as_deref()) else {
        return fail("Login with this provider failed.");
    };
    match state_from_headers(&headers) {
        Some(cookie_state) if cookie_state == returned_state => {}
        _ => return fail("Login with this provider failed."),
    }
    // Network calls run without the db guard held.
    let profile =
        match oauth::exchange_code(p, &client_id, &client_secret, code, &oauth::base_url()).await {
            Ok(token) => match oauth::fetch_profile(p, &token).await {
                Ok(profile) => profile,
                Err(_) => return fail("Login with this provider failed."),
            },
            Err(_) => return fail("Login with this provider failed."),
        };
    let email = match (profile.email.clone(), profile.email_verified) {
        (Some(e), true) => e,
        _ => {
            return fail(&format!(
                "could not verify an email address with {}",
                p.key()
            ));
        }
    };
    let marker = format!("OAUTH:{}:{}", p.key(), profile.provider_user_id);
    let name: String = profile.display_name.chars().take(32).collect();
    let name = if name.trim().is_empty() {
        "reader".to_string()
    } else {
        name
    };
    // Honour the stored return path (validated again on read); default `/`.
    let redirect_to = next_from_headers(&headers)
        .map(|v| safe_return_path(&v))
        .unwrap_or_else(|| "/".to_string());
    let db = state.db.lock().await;
    // 1. already linked → login
    if let Ok(u) = mangaread_core::db::find_user_by_oauth(&db, p.key(), &profile.provider_user_id) {
        if u.banned_at.is_some() {
            return fail("This account is suspended.");
        }
        return open_session(&db, u.id, &format!("oauth:{}", p.key()), &redirect_to);
    }
    // 2. matching verified email → link then login
    if let Ok(u) = mangaread_core::db::find_user_by_email(&db, &email) {
        if u.banned_at.is_some() {
            return fail("This account is suspended.");
        }
        if mangaread_core::db::link_oauth_account(&db, u.id, p.key(), &profile.provider_user_id)
            .is_err()
        {
            return fail("Login with this provider failed.");
        }
        return open_session(&db, u.id, &format!("oauth:{}", p.key()), &redirect_to);
    }
    // 3. new account. Always a member: the first admin comes from `/setup`.
    let id = match mangaread_core::db::create_user(
        &db,
        &NewUser {
            name,
            email,
            password_hash: marker,
            role: Role::Member,
        },
    ) {
        Ok(id) => id,
        Err(_) => return fail("Login with this provider failed."),
    };
    if mangaread_core::db::link_oauth_account(&db, id, p.key(), &profile.provider_user_id).is_err()
    {
        return fail("Login with this provider failed.");
    }
    open_session(&db, id, &format!("oauth:{}", p.key()), &redirect_to)
}

/// Insert a remembered (30-day) session and redirect to `redirect_to` with
/// the cookie. The state and return-path cookies are cleared alongside.
/// All cookies are emitted through `AppendHeaders` because a raw `[(K, V); N]`
/// array uses `HeaderMap::insert`, which replaces prior values of the same
/// header key — the second `SET_COOKIE` would drop the session cookie.
/// `&MutexGuard<Connection>` coerces to `&Connection` via Deref at the call.
fn open_session(
    db: &tokio::sync::MutexGuard<'_, rusqlite::Connection>,
    user_id: i64,
    device: &str,
    redirect_to: &str,
) -> Response {
    let max_age = lifetime_for_remember(true);
    let token = new_token();
    if mangaread_core::db::insert_session(db, user_id, &token, &session_expires_at(max_age), device)
        .is_err()
    {
        return StatusCode::INTERNAL_SERVER_ERROR.into_response();
    }
    open_session_response(set_cookie_value(&token, max_age), redirect_to)
}

/// Build the 303 response carrying the session cookie, the cleared state and
/// return-path cookies, and the redirect location. Split out from
/// [`open_session`] so the multi-header behavior is unit-testable without a
/// live provider or database.
fn open_session_response(session_cookie: String, redirect_to: &str) -> Response {
    (
        StatusCode::SEE_OTHER,
        AppendHeaders([
            (header::SET_COOKIE, session_cookie),
            (header::SET_COOKIE, state_cookie_value("", 0)),
            (header::SET_COOKIE, next_cookie_value("", 0)),
            (header::LOCATION, redirect_to.to_string()),
        ]),
        "",
    )
        .into_response()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Regression: the response must carry ALL `set-cookie` values, not one
    /// that overwrote the others.
    #[test]
    fn session_response_keeps_all_cookies() {
        let response = open_session_response(set_cookie_value("tok-1", 2592000), "/library");
        let cookies: Vec<&str> = response
            .headers()
            .get_all(header::SET_COOKIE)
            .iter()
            .map(|v| v.to_str().unwrap())
            .collect();
        assert_eq!(
            cookies.len(),
            3,
            "expected three set-cookie headers: {cookies:?}"
        );
        assert!(
            cookies
                .iter()
                .any(|c| c.contains("mangaread_session=tok-1"))
        );
        assert!(
            cookies
                .iter()
                .any(|c| c.contains("oauth_state=;") && c.contains("Max-Age=0"))
        );
        assert!(
            cookies
                .iter()
                .any(|c| c.contains("oauth_next=;") && c.contains("Max-Age=0"))
        );
        assert_eq!(response.status(), StatusCode::SEE_OTHER);
        assert_eq!(
            response.headers().get(header::LOCATION).unwrap(),
            "/library"
        );
    }

    #[test]
    fn state_cookie_secure_flag() {
        let insecure = state_cookie_with_secure("s", 600, false);
        assert!(insecure.contains("oauth_state=s"));
        assert!(insecure.contains("Max-Age=600"));
        assert!(!insecure.contains("Secure"));

        let secure = state_cookie_with_secure("s", 600, true);
        assert!(secure.contains("oauth_state=s"));
        assert!(secure.contains("Max-Age=600"));
        assert!(secure.ends_with("; Secure"));
    }

    #[test]
    fn clear_state_cookie_is_expired() {
        let cookie = state_cookie_value("", 0);
        assert!(cookie.contains("oauth_state=;"));
        assert!(cookie.contains("Max-Age=0"));
    }

    #[test]
    fn safe_return_path_rejects_open_redirects() {
        assert_eq!(safe_return_path("/library"), "/library");
        assert_eq!(safe_return_path("/"), "/");
        assert_eq!(safe_return_path("https://evil.com"), "/");
        assert_eq!(safe_return_path("//evil.com"), "/");
        assert_eq!(safe_return_path("/\\evil"), "/");
        assert_eq!(safe_return_path("/foo\r\nbar"), "/");
        assert_eq!(safe_return_path("relative/path"), "/");
        assert_eq!(safe_return_path(""), "/");
        let long = format!("/{}", "a".repeat(600));
        assert_eq!(safe_return_path(&long), "/");
    }

    #[test]
    fn next_cookie_percent_encodes_and_roundtrips() {
        let cookie = next_cookie_value("/foo;bar/baz?q=1", 600);
        assert!(cookie.contains("oauth_next="));
        assert!(cookie.contains("Max-Age=600"));
        assert!(
            !cookie.contains(";bar"),
            "raw ; must not appear in the value"
        );
        // Simulate the browser sending the cookie back.
        let value = cookie.split(';').next().unwrap().split_once('=').unwrap().1;
        let mut headers = HeaderMap::new();
        headers.insert(
            axum::http::header::COOKIE,
            axum::http::HeaderValue::from_str(&format!("oauth_next={value}")).unwrap(),
        );
        assert_eq!(
            next_from_headers(&headers).as_deref(),
            Some("/foo;bar/baz?q=1")
        );
    }
}
