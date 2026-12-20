//! Account endpoints: sign-up, email-link completion, forgot/reset password.
//!
//! All responses are JSON. Errors carry a machine-readable `code` alongside
//! a human-readable `error` message. The email-mode sign-up and forgot
//! endpoints answer identically whether an address is new, known, or over
//! the mail limit, so the API cannot be used to enumerate members.

use axum::{
    extract::{Path, State},
    http::{StatusCode, header},
    response::{IntoResponse, Json, Response},
};
use mangaread_core::db::TokenPurpose;
use mangaread_core::domain::{NewUser, Role};
use serde::Deserialize;
use std::sync::Arc;
use std::time::Duration;

use crate::{
    AppState,
    auth::{
        REMEMBER_SESSION_MAX_AGE, hash_password, new_token, now_utc_string, session_expires_at,
        set_cookie_value,
    },
    email::{MailSettings, SignupMode, signup_mode, token_hash},
    rate_limit::ClientIp,
};

/// Sign-up links stay valid for 24 hours.
const SIGNUP_TTL_SECS: i64 = 24 * 3600;
/// Reset links (also sent when a known address signs up again) last 1 hour.
const RESET_TTL_SECS: i64 = 3600;
const HOUR: Duration = Duration::from_secs(3600);
/// Mails per address per hour; protects inboxes from being spammed.
pub const MAILS_PER_ADDRESS: usize = 3;
/// Mail-triggering requests per client IP per hour.
pub const MAILS_PER_IP: usize = 10;
/// Direct-mode registrations per client IP per hour.
const DIRECT_PER_IP: usize = 10;

/// Shared address check for sign-up and reset forms.
fn valid_email(email: &str) -> bool {
    let Some((local, domain)) = email.split_once('@') else {
        return false;
    };
    !local.is_empty() && domain.contains('.') && !email.chars().any(char::is_whitespace)
}

/// Normalize an email the way the DB stores and compares it: trimmed and
/// lowercased, matching `complete_setup`.
fn normalize_email(raw: &str) -> String {
    raw.trim().to_lowercase()
}

fn error_response(status: StatusCode, code: &str, message: &str) -> Response {
    (
        status,
        Json(serde_json::json!({
            "ok": false,
            "code": code,
            "error": message,
        })),
    )
        .into_response()
}

#[derive(Deserialize)]
pub struct RegisterRequest {
    pub email: String,
    /// Direct mode only.
    pub name: Option<String>,
    /// Direct mode only.
    pub password: Option<String>,
}

/// `POST /api/v1/auth/register` — email mode sends a link; direct mode
/// creates the account immediately; closed mode refuses.
pub async fn register(
    State(state): State<Arc<AppState>>,
    client: ClientIp,
    Json(body): Json<RegisterRequest>,
) -> Response {
    let mode = {
        let db = state.db.lock().await;
        signup_mode(&db)
    };
    let email = normalize_email(&body.email);
    match mode {
        SignupMode::Closed => error_response(
            StatusCode::FORBIDDEN,
            "signup_closed",
            "Sign-up is not available.",
        ),
        SignupMode::Direct => {
            let name = body.name.unwrap_or_default().trim().to_string();
            let password = body.password.unwrap_or_default();
            if !valid_email(&email) {
                return error_response(
                    StatusCode::BAD_REQUEST,
                    "invalid_email",
                    "Enter a valid email address.",
                );
            }
            if name.is_empty() || name.chars().count() > 32 {
                return error_response(
                    StatusCode::BAD_REQUEST,
                    "invalid_name",
                    "Name must be 1-32 characters.",
                );
            }
            if password.len() < 8 {
                return error_response(
                    StatusCode::BAD_REQUEST,
                    "weak_password",
                    "Password must be at least 8 characters.",
                );
            }
            if !client.allow(&state.rate_limiter, "register", DIRECT_PER_IP, HOUR) {
                return error_response(
                    StatusCode::TOO_MANY_REQUESTS,
                    "rate_limited",
                    "Too many attempts. Please try again in an hour.",
                );
            }
            // bcrypt runs outside the DB lock so it does not serialize
            // other requests.
            let password_hash = match hash_password(&password) {
                Ok(h) => h,
                Err(_) => {
                    return error_response(
                        StatusCode::INTERNAL_SERVER_ERROR,
                        "internal",
                        "Could not create the account.",
                    );
                }
            };
            let session = new_token();
            let max_age = REMEMBER_SESSION_MAX_AGE;
            let db = state.db.lock().await;
            let user_id = match mangaread_core::db::create_user(
                &db,
                &NewUser {
                    name,
                    email,
                    password_hash,
                    role: Role::Member,
                },
            ) {
                Ok(id) => id,
                // Same message for a taken address: no enumeration.
                Err(_) => {
                    return error_response(
                        StatusCode::BAD_REQUEST,
                        "could_not_create",
                        "Could not create the account.",
                    );
                }
            };
            if mangaread_core::db::insert_session(
                &db,
                user_id,
                &session,
                &session_expires_at(max_age),
                "web",
            )
            .is_err()
            {
                return error_response(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "internal",
                    "Could not create the account.",
                );
            }
            drop(db);
            let cookie = set_cookie_value(&session, max_age);
            (
                StatusCode::OK,
                [(header::SET_COOKIE, cookie)],
                Json(serde_json::json!({ "ok": true, "signed_in": true })),
            )
                .into_response()
        }
        SignupMode::Email => {
            if !valid_email(&email) {
                return error_response(
                    StatusCode::BAD_REQUEST,
                    "invalid_email",
                    "Enter a valid email address.",
                );
            }
            if !client.allow(&state.rate_limiter, "mail", MAILS_PER_IP, HOUR) {
                return error_response(
                    StatusCode::TOO_MANY_REQUESTS,
                    "rate_limited",
                    "Too many attempts. Please try again in an hour.",
                );
            }
            // Over the per-address limit, answer exactly as on success: a
            // different reply would reveal which addresses were tried.
            if state
                .rate_limiter
                .allow(&format!("mail:{email}"), MAILS_PER_ADDRESS, HOUR)
            {
                // In the background, so the mail server does not delay the reply.
                tokio::spawn(async move { send_signup_or_reset_mail(&state, &email).await });
            }
            Json(serde_json::json!({ "ok": true, "signed_in": false })).into_response()
        }
    }
}

/// Mail a sign-up link to a new address, or a reset link to a known one.
/// Failures are logged, never shown, so the response stays identical.
async fn send_signup_or_reset_mail(state: &AppState, email: &str) {
    let token = new_token();
    let base = crate::oauth::base_url();
    let (settings, subject, body) = {
        let db = state.db.lock().await;
        let Some(settings) = MailSettings::load(&db) else {
            return;
        };
        let site_title = crate::config::site_config(&db).site_title;
        let known = mangaread_core::db::find_user_by_email(&db, email).is_ok();
        let (purpose, ttl) = if known {
            (TokenPurpose::Reset, RESET_TTL_SECS)
        } else {
            (TokenPurpose::Signup, SIGNUP_TTL_SECS)
        };
        if let Err(e) = mangaread_core::db::create_email_token(
            &db,
            &token_hash(&token),
            email,
            purpose,
            &session_expires_at(ttl),
        ) {
            tracing::error!("signup: could not store token: {e}");
            return;
        }
        let (subject, body) = if known {
            (
                format!("Your {site_title} account"),
                format!(
                    "Someone tried to sign up to {site_title} with this address, but it already has an account.\n\n\
                     If you forgot your password, set a new one here (valid for 1 hour):\n{base}/reset/{token}\n\n\
                     If this wasn't you, you can ignore this email."
                ),
            )
        } else {
            (
                format!("Finish signing up to {site_title}"),
                format!(
                    "Open this link to finish creating your {site_title} account (valid for 24 hours):\n\
                     {base}/register/{token}\n\n\
                     If you didn't ask for this, you can ignore this email."
                ),
            )
        };
        (settings, subject, body)
    };
    if let Err(e) = state.mailer.send(&settings, email, &subject, &body).await {
        tracing::warn!("signup: mail to {email} failed: {e}");
    }
}

/// `GET /api/v1/auth/register/{token}` — peek at the link without consuming.
pub async fn register_peek(
    State(state): State<Arc<AppState>>,
    Path(token): Path<String>,
) -> Response {
    let email = {
        let db = state.db.lock().await;
        mangaread_core::db::peek_email_token(
            &db,
            &token_hash(&token),
            TokenPurpose::Signup,
            &now_utc_string(),
        )
        .ok()
        .flatten()
    };
    match email {
        Some(email) => Json(serde_json::json!({ "ok": true, "email": email })).into_response(),
        None => error_response(
            StatusCode::BAD_REQUEST,
            "invalid_link",
            "This link is invalid or has expired.",
        ),
    }
}

#[derive(Deserialize)]
pub struct CompleteRequest {
    pub name: String,
    pub password: String,
}

/// `POST /api/v1/auth/register/{token}` — consume the link, create the
/// member, log in. Validation happens before consuming so a typo does not
/// burn the link.
pub async fn register_complete(
    State(state): State<Arc<AppState>>,
    Path(token): Path<String>,
    Json(body): Json<CompleteRequest>,
) -> Response {
    let hash = token_hash(&token);
    let name = body.name.trim().to_string();
    // Validate before consuming, so a typo does not burn the link.
    if name.is_empty() || name.chars().count() > 32 {
        return error_response(
            StatusCode::BAD_REQUEST,
            "invalid_name",
            "Name must be 1-32 characters.",
        );
    }
    if body.password.len() < 8 {
        return error_response(
            StatusCode::BAD_REQUEST,
            "weak_password",
            "Password must be at least 8 characters.",
        );
    }
    let email = {
        let db = state.db.lock().await;
        mangaread_core::db::consume_email_token(&db, &hash, TokenPurpose::Signup, &now_utc_string())
            .ok()
            .flatten()
    };
    let Some(email) = email else {
        return error_response(
            StatusCode::BAD_REQUEST,
            "invalid_link",
            "This link is invalid or has expired.",
        );
    };
    // bcrypt runs outside the DB lock.
    let password_hash = match hash_password(&body.password) {
        Ok(h) => h,
        Err(_) => {
            return error_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                "internal",
                "Could not create the account.",
            );
        }
    };
    let session = new_token();
    let max_age = REMEMBER_SESSION_MAX_AGE;
    let db = state.db.lock().await;
    let user_id = match mangaread_core::db::create_user(
        &db,
        &NewUser {
            name,
            email,
            password_hash,
            role: Role::Member,
        },
    ) {
        Ok(id) => id,
        // The address was registered meanwhile (e.g. via OAuth).
        Err(_) => {
            return error_response(
                StatusCode::CONFLICT,
                "account_exists",
                "An account with this address already exists.",
            );
        }
    };
    if mangaread_core::db::insert_session(
        &db,
        user_id,
        &session,
        &session_expires_at(max_age),
        "web",
    )
    .is_err()
    {
        return error_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            "internal",
            "Could not create the account.",
        );
    }
    drop(db);
    let cookie = set_cookie_value(&session, max_age);
    (
        StatusCode::OK,
        [(header::SET_COOKIE, cookie)],
        Json(serde_json::json!({ "ok": true, "signed_in": true })),
    )
        .into_response()
}

#[derive(Deserialize)]
pub struct ForgotRequest {
    pub email: String,
}

/// `POST /api/v1/auth/forgot` — mail a reset link when the address has an
/// account. The reply is identical either way, so it reveals nothing.
pub async fn forgot(
    State(state): State<Arc<AppState>>,
    client: ClientIp,
    Json(body): Json<ForgotRequest>,
) -> Response {
    let email = normalize_email(&body.email);
    if !valid_email(&email) {
        return error_response(
            StatusCode::BAD_REQUEST,
            "invalid_email",
            "Enter a valid email address.",
        );
    }
    let has_mail = {
        let db = state.db.lock().await;
        MailSettings::load(&db).is_some()
    };
    if !has_mail {
        return error_response(
            StatusCode::FORBIDDEN,
            "email_not_configured",
            "Password reset by email is not configured.",
        );
    }
    if !client.allow(&state.rate_limiter, "mail", MAILS_PER_IP, HOUR) {
        return error_response(
            StatusCode::TOO_MANY_REQUESTS,
            "rate_limited",
            "Too many attempts. Please try again in an hour.",
        );
    }
    if state
        .rate_limiter
        .allow(&format!("mail:{email}"), MAILS_PER_ADDRESS, HOUR)
    {
        // In the background: waiting for the mail server only when the
        // account exists would reveal it through the response time.
        tokio::spawn(async move { send_reset_mail(&state, &email).await });
    }
    Json(serde_json::json!({ "ok": true })).into_response()
}

/// Mail a reset link if `email` belongs to an account; silent otherwise.
async fn send_reset_mail(state: &AppState, email: &str) {
    let token = new_token();
    let (settings, site_title) = {
        let db = state.db.lock().await;
        let Some(settings) = MailSettings::load(&db) else {
            return;
        };
        if mangaread_core::db::find_user_by_email(&db, email).is_err() {
            return;
        }
        if let Err(e) = mangaread_core::db::create_email_token(
            &db,
            &token_hash(&token),
            email,
            TokenPurpose::Reset,
            &session_expires_at(RESET_TTL_SECS),
        ) {
            tracing::error!("forgot: could not store token: {e}");
            return;
        }
        (settings, crate::config::site_config(&db).site_title)
    };
    let base = crate::oauth::base_url();
    let body = format!(
        "Set a new password for your {site_title} account (valid for 1 hour):\n{base}/reset/{token}\n\n\
         If you didn't ask for this, you can ignore this email."
    );
    let subject = format!("Reset your {site_title} password");
    if let Err(e) = state.mailer.send(&settings, email, &subject, &body).await {
        tracing::warn!("forgot: mail to {email} failed: {e}");
    }
}

#[derive(Deserialize)]
pub struct ResetRequest {
    pub password: String,
}

/// `POST /api/v1/auth/reset/{token}` — consume token, set hash, revoke all
/// of the user's sessions. `weak_password` is checked before consuming.
pub async fn reset(
    State(state): State<Arc<AppState>>,
    Path(token): Path<String>,
    Json(body): Json<ResetRequest>,
) -> Response {
    if body.password.len() < 8 {
        return error_response(
            StatusCode::BAD_REQUEST,
            "weak_password",
            "Password must be at least 8 characters.",
        );
    }
    // Consume first (marks used), hash outside the guard, then write.
    let user_id = {
        let db = state.db.lock().await;
        let email = mangaread_core::db::consume_email_token(
            &db,
            &token_hash(&token),
            TokenPurpose::Reset,
            &now_utc_string(),
        )
        .ok()
        .flatten();
        match email.and_then(|e| mangaread_core::db::find_user_by_email(&db, &e).ok()) {
            Some(u) => u.id,
            None => {
                return error_response(
                    StatusCode::BAD_REQUEST,
                    "invalid_link",
                    "This link is invalid or has expired.",
                );
            }
        }
    };
    let hash = match hash_password(&body.password) {
        Ok(h) => h,
        Err(_) => {
            return error_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                "internal",
                "Could not reset the password.",
            );
        }
    };
    {
        let db = state.db.lock().await;
        if mangaread_core::db::update_user_password(&db, user_id, &hash).is_err() {
            return error_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                "internal",
                "Could not reset the password.",
            );
        }
        let _ = mangaread_core::db::delete_sessions_for_user(&db, user_id);
    }
    Json(serde_json::json!({ "ok": true })).into_response()
}

#[cfg(test)]
mod tests {
    use crate::test_support::{TestApp, app_with_admin};
    use axum::http::StatusCode;

    async fn email_mode() -> TestApp {
        let (app, _) = app_with_admin().await;
        app.set("resend_api_key", "re_test_123").await;
        app
    }

    async fn direct_mode() -> TestApp {
        let (app, _) = app_with_admin().await;
        app.set("allow_unverified_signup", "1").await;
        app
    }

    fn json_body(res: &crate::test_support::Res) -> serde_json::Value {
        serde_json::from_str(&res.body).expect("valid JSON body")
    }

    #[tokio::test]
    async fn closed_mode_refuses_registration() {
        let (app, _) = app_with_admin().await;
        let res = app
            .post_json(
                "/api/v1/auth/register",
                serde_json::json!({"email": "r@example.com", "name": "R", "password": "password1"}),
                None,
            )
            .await;
        assert_eq!(res.status, StatusCode::FORBIDDEN);
        let body = json_body(&res);
        assert_eq!(body["ok"], false);
        assert_eq!(body["code"], "signup_closed");
    }

    #[tokio::test]
    async fn direct_mode_creates_member_and_session() {
        let app = direct_mode().await;
        let res = app
            .post_json(
                "/api/v1/auth/register",
                serde_json::json!({"email": "new@example.com", "name": "New", "password": "password1"}),
                None,
            )
            .await;
        assert_eq!(res.status, StatusCode::OK);
        let body = json_body(&res);
        assert_eq!(body["ok"], true);
        assert_eq!(body["signed_in"], true);
        assert!(res.session.is_some(), "session cookie set");

        // The session works.
        let me = app.get("/api/v1/meta", res.session.as_deref()).await;
        assert_eq!(me.status, StatusCode::OK);
        let meta = json_body(&me);
        assert_eq!(meta["user"]["name"], "New");
    }

    #[tokio::test]
    async fn direct_mode_rejects_taken_address_without_enumeration() {
        let app = direct_mode().await;
        app.member("taken@example.com").await;
        let res = app
            .post_json(
                "/api/v1/auth/register",
                serde_json::json!({"email": "taken@example.com", "name": "T", "password": "password1"}),
                None,
            )
            .await;
        assert_eq!(res.status, StatusCode::BAD_REQUEST);
        let body = json_body(&res);
        assert_eq!(body["code"], "could_not_create");
    }

    #[tokio::test]
    async fn direct_mode_validates_input() {
        let app = direct_mode().await;
        // Invalid email
        let res = app
            .post_json(
                "/api/v1/auth/register",
                serde_json::json!({"email": "not-an-email", "name": "N", "password": "password1"}),
                None,
            )
            .await;
        assert_eq!(res.status, StatusCode::BAD_REQUEST);
        assert_eq!(json_body(&res)["code"], "invalid_email");
        // Invalid name (empty)
        let res = app
            .post_json(
                "/api/v1/auth/register",
                serde_json::json!({"email": "a@b.co", "name": "", "password": "password1"}),
                None,
            )
            .await;
        assert_eq!(res.status, StatusCode::BAD_REQUEST);
        assert_eq!(json_body(&res)["code"], "invalid_name");
        // Weak password
        let res = app
            .post_json(
                "/api/v1/auth/register",
                serde_json::json!({"email": "a@b.co", "name": "N", "password": "short"}),
                None,
            )
            .await;
        assert_eq!(res.status, StatusCode::BAD_REQUEST);
        assert_eq!(json_body(&res)["code"], "weak_password");
    }

    #[tokio::test]
    async fn email_mode_full_flow() {
        let app = email_mode().await;
        // 1. Request a sign-up link.
        let res = app
            .post_json(
                "/api/v1/auth/register",
                serde_json::json!({"email": "new@example.com"}),
                None,
            )
            .await;
        assert_eq!(res.status, StatusCode::OK);
        let body = json_body(&res);
        assert_eq!(body["ok"], true);
        assert_eq!(body["signed_in"], false);

        // 2. Read the link from the MemoryMailer.
        let link = app
            .mailer
            .last_link_to("new@example.com", "register")
            .expect("signup link emailed");

        // 3. Peek at the link (does not consume).
        let token = link.rsplit('/').next().unwrap();
        let peek = app
            .get(&format!("/api/v1/auth/register/{token}"), None)
            .await;
        assert_eq!(peek.status, StatusCode::OK);
        let peek_body = json_body(&peek);
        assert_eq!(peek_body["ok"], true);
        assert_eq!(peek_body["email"], "new@example.com");

        // 4. Weak password does not burn the link.
        let short = app
            .post_json(
                &format!("/api/v1/auth/register/{token}"),
                serde_json::json!({"name": "New", "password": "short"}),
                None,
            )
            .await;
        assert_eq!(short.status, StatusCode::BAD_REQUEST);
        assert_eq!(json_body(&short)["code"], "weak_password");

        // 5. Complete with valid data.
        let done = app
            .post_json(
                &format!("/api/v1/auth/register/{token}"),
                serde_json::json!({"name": "New", "password": "password1"}),
                None,
            )
            .await;
        assert_eq!(done.status, StatusCode::OK);
        let done_body = json_body(&done);
        assert_eq!(done_body["ok"], true);
        assert_eq!(done_body["signed_in"], true);
        assert!(done.session.is_some());

        // 6. The session works.
        let me = app.get("/api/v1/meta", done.session.as_deref()).await;
        assert_eq!(me.status, StatusCode::OK);
        assert_eq!(json_body(&me)["user"]["name"], "New");

        // 7. The link is single-use.
        let replay = app
            .post_json(
                &format!("/api/v1/auth/register/{token}"),
                serde_json::json!({"name": "Again", "password": "password1"}),
                None,
            )
            .await;
        assert_eq!(replay.status, StatusCode::BAD_REQUEST);
        assert_eq!(json_body(&replay)["code"], "invalid_link");
    }

    #[tokio::test]
    async fn known_and_unknown_addresses_get_identical_responses() {
        let app = email_mode().await;
        app.member("known@example.com").await;
        let known = app
            .post_json(
                "/api/v1/auth/register",
                serde_json::json!({"email": "known@example.com"}),
                None,
            )
            .await;
        let unknown = app
            .post_json(
                "/api/v1/auth/register",
                serde_json::json!({"email": "unknown@example.com"}),
                None,
            )
            .await;
        assert_eq!(known.status, unknown.status);
        assert_eq!(known.body, unknown.body);
        // The known address gets a reset link, the unknown a signup link.
        assert!(
            app.mailer
                .last_link_to("known@example.com", "reset")
                .is_some()
        );
        assert!(
            app.mailer
                .last_link_to("known@example.com", "register")
                .is_none()
        );
    }

    #[tokio::test]
    async fn mails_per_address_are_capped_silently() {
        let app = email_mode().await;
        for _ in 0..5 {
            let res = app
                .post_json(
                    "/api/v1/auth/register",
                    serde_json::json!({"email": "spam@example.com"}),
                    None,
                )
                .await;
            assert_eq!(res.status, StatusCode::OK);
        }
        assert_eq!(
            app.mailer.count_to("spam@example.com"),
            super::MAILS_PER_ADDRESS
        );
    }

    #[tokio::test]
    async fn mails_per_ip_are_capped_with_429() {
        let app = email_mode().await;
        let mut last = StatusCode::OK;
        for i in 0..=super::MAILS_PER_IP {
            let email = format!("u{i}@example.com");
            last = app
                .post_json(
                    "/api/v1/auth/register",
                    serde_json::json!({"email": email}),
                    None,
                )
                .await
                .status;
        }
        assert_eq!(last, StatusCode::TOO_MANY_REQUESTS);
    }

    #[tokio::test]
    async fn forgot_requires_mail_config() {
        let (app, _) = app_with_admin().await;
        let res = app
            .post_json(
                "/api/v1/auth/forgot",
                serde_json::json!({"email": "a@b.co"}),
                None,
            )
            .await;
        assert_eq!(res.status, StatusCode::FORBIDDEN);
        assert_eq!(json_body(&res)["code"], "email_not_configured");
    }

    #[tokio::test]
    async fn forgot_and_reset_revoke_sessions() {
        let app = email_mode().await;
        let (_, session) = app.member("m@example.com").await;
        // Request a reset link.
        let res = app
            .post_json(
                "/api/v1/auth/forgot",
                serde_json::json!({"email": "m@example.com"}),
                None,
            )
            .await;
        assert_eq!(res.status, StatusCode::OK);
        assert_eq!(json_body(&res)["ok"], true);

        let link = app
            .mailer
            .last_link_to("m@example.com", "reset")
            .expect("reset link emailed");
        let token = link.rsplit('/').next().unwrap();

        // Weak password does not burn the link.
        let short = app
            .post_json(
                &format!("/api/v1/auth/reset/{token}"),
                serde_json::json!({"password": "short"}),
                None,
            )
            .await;
        assert_eq!(short.status, StatusCode::BAD_REQUEST);
        assert_eq!(json_body(&short)["code"], "weak_password");

        // Valid reset.
        let done = app
            .post_json(
                &format!("/api/v1/auth/reset/{token}"),
                serde_json::json!({"password": "brand-new-pass"}),
                None,
            )
            .await;
        assert_eq!(done.status, StatusCode::OK);
        assert_eq!(json_body(&done)["ok"], true);

        // Old session is revoked: the session row is gone from the DB.
        {
            let db = app.state.db.lock().await;
            let token = session.split('=').nth(1).unwrap();
            let found = mangaread_core::db::find_user_by_session(
                &db,
                token,
                &crate::auth::now_utc_string(),
            );
            assert!(found.is_err(), "old session must be revoked");
        }

        // New password works.
        let login = app
            .post_json(
                "/api/v1/auth/login",
                serde_json::json!({"email": "m@example.com", "password": "brand-new-pass"}),
                None,
            )
            .await;
        assert_eq!(login.status, StatusCode::OK);

        // Unknown addresses get the same response and no mail.
        let unknown = app
            .post_json(
                "/api/v1/auth/forgot",
                serde_json::json!({"email": "nobody@example.com"}),
                None,
            )
            .await;
        assert_eq!(unknown.status, StatusCode::OK);
        assert_eq!(unknown.body, res.body);
        assert_eq!(app.mailer.count_to("nobody@example.com"), 0);
    }

    #[tokio::test]
    async fn signin_throttle_after_ten_failures() {
        let (app, _) = app_with_admin().await;
        for _ in 0..10 {
            let res = app
                .post_json(
                    "/api/v1/auth/login",
                    serde_json::json!({"email": "owner@example.com", "password": "wrong"}),
                    None,
                )
                .await;
            assert_eq!(res.status, StatusCode::UNAUTHORIZED);
        }
        // The 11th attempt is throttled, even with the correct password.
        let res = app
            .post_json(
                "/api/v1/auth/login",
                serde_json::json!({"email": "owner@example.com", "password": "correct horse"}),
                None,
            )
            .await;
        assert_eq!(res.status, StatusCode::TOO_MANY_REQUESTS);
        assert_eq!(json_body(&res)["code"], "rate_limited");

        // A different email is not affected.
        let other = app
            .post_json(
                "/api/v1/auth/login",
                serde_json::json!({"email": "nobody@example.com", "password": "wrong"}),
                None,
            )
            .await;
        assert_eq!(other.status, StatusCode::UNAUTHORIZED);
    }

    #[test]
    fn email_validation_rejects_obvious_garbage() {
        assert!(super::valid_email("a@b.co"));
        assert!(!super::valid_email("a@b"));
        assert!(!super::valid_email("@b.co"));
        assert!(!super::valid_email("a b@c.co"));
    }
}
