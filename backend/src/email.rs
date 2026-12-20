//! Outbound email via Resend (`https://api.resend.com/emails`) and sign-up policy.
//!
//! Handlers read [`MailSettings`] while holding the DB lock, release the
//! lock, and only then call [`Mailer::send`], so a slow HTTP request never
//! blocks other requests on the database mutex.

use async_trait::async_trait;
use sha2::{Digest, Sha256};

pub const RESEND_API_KEY_SETTING: &str = "resend_api_key";
pub const EMAIL_FROM_SETTING: &str = "email_from";
pub const ALLOW_UNVERIFIED_KEY: &str = "allow_unverified_signup";

/// Resend settings resolved from `site_settings` over the environment.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MailSettings {
    /// Resend API key (`re_...`).
    pub api_key: String,
    /// `From:` header, e.g. `MangaRead <noreply@yourdomain.com>`.
    pub from: String,
}

impl MailSettings {
    /// `None` when no Resend API key is configured anywhere.
    pub fn load(conn: &rusqlite::Connection) -> Option<Self> {
        let api_key = setting_or_env(conn, RESEND_API_KEY_SETTING, "RESEND_API_KEY")?;
        let from = setting_or_env(conn, EMAIL_FROM_SETTING, "EMAIL_FROM")
            .unwrap_or_else(|| "MangaRead <onboarding@resend.dev>".to_string());
        Some(MailSettings { api_key, from })
    }
}

/// A non-empty DB setting, else a non-empty env var.
fn setting_or_env(conn: &rusqlite::Connection, key: &str, env: &str) -> Option<String> {
    mangaread_core::db::get_setting(conn, key)
        .ok()
        .flatten()
        .filter(|v| !v.trim().is_empty())
        .or_else(|| std::env::var(env).ok().filter(|v| !v.trim().is_empty()))
}

/// How `/register` behaves, decided by the admin's Resend setup.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SignupMode {
    /// Email first; the account is created from the emailed link.
    Email,
    /// No Resend key, and the admin explicitly allowed unverified sign-up.
    Direct,
    /// No Resend key and unverified sign-up is off (the default).
    Closed,
}

pub fn signup_mode(conn: &rusqlite::Connection) -> SignupMode {
    if MailSettings::load(conn).is_some() {
        SignupMode::Email
    } else if mangaread_core::db::get_setting(conn, ALLOW_UNVERIFIED_KEY)
        .ok()
        .flatten()
        .as_deref()
        == Some("1")
    {
        SignupMode::Direct
    } else {
        SignupMode::Closed
    }
}

/// SHA-256 of a link token, hex-encoded.
pub fn token_hash(token: &str) -> String {
    format!("{:x}", Sha256::digest(token.as_bytes()))
}

/// The outbound-mail port (Strategy pattern): production uses Resend, tests
/// record messages in memory.
#[async_trait]
pub trait Mailer: Send + Sync {
    async fn send(
        &self,
        settings: &MailSettings,
        to: &str,
        subject: &str,
        body: &str,
    ) -> Result<(), String>;
}

/// Resend HTTP API adapter (`POST https://api.resend.com/emails`).
pub struct ResendMailer;

#[async_trait]
impl Mailer for ResendMailer {
    async fn send(
        &self,
        settings: &MailSettings,
        to: &str,
        subject: &str,
        body: &str,
    ) -> Result<(), String> {
        let client = reqwest::Client::builder()
            .timeout(std::time::Duration::from_secs(15))
            .build()
            .map_err(|e| e.to_string())?;

        let res = client
            .post("https://api.resend.com/emails")
            .bearer_auth(&settings.api_key)
            .json(&serde_json::json!({
                "from": settings.from,
                "to": [to],
                "subject": subject,
                "text": body,
            }))
            .send()
            .await
            .map_err(|e| format!("Resend request failed: {e}"))?;

        if res.status().is_success() {
            return Ok(());
        }
        let status = res.status();
        let err_body = res.text().await.unwrap_or_default();
        Err(format!("Resend error ({status}): {err_body}"))
    }
}

/// Test adapter: records `(to, subject, body)` instead of sending.
#[cfg(test)]
#[derive(Default)]
pub struct MemoryMailer {
    pub sent: std::sync::Mutex<Vec<(String, String, String)>>,
}

#[cfg(test)]
#[async_trait]
impl Mailer for MemoryMailer {
    async fn send(
        &self,
        _settings: &MailSettings,
        to: &str,
        subject: &str,
        body: &str,
    ) -> Result<(), String> {
        self.sent
            .lock()
            .unwrap()
            .push((to.to_string(), subject.to_string(), body.to_string()));
        Ok(())
    }
}

#[cfg(test)]
impl MemoryMailer {
    /// The first `http…/{path}/{token}` link in the newest message to `to`.
    pub fn last_link_to(&self, to: &str, path: &str) -> Option<String> {
        let sent = self.sent.lock().unwrap();
        let (_, _, body) = sent.iter().rev().find(|(t, _, _)| t == to)?;
        let marker = format!("/{path}/");
        let start = body.find(&marker)? + marker.len();
        let token: String = body[start..]
            .chars()
            .take_while(|c| c.is_ascii_alphanumeric() || *c == '-')
            .collect();
        Some(format!("/{path}/{token}"))
    }

    pub fn count_to(&self, to: &str) -> usize {
        self.sent
            .lock()
            .unwrap()
            .iter()
            .filter(|(t, ..)| t == to)
            .count()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn token_hash_is_stable_hex_and_distinct() {
        let h = token_hash("abc");
        assert_eq!(h.len(), 64);
        assert_eq!(h, token_hash("abc"));
        assert_ne!(h, token_hash("abd"));
    }

    #[test]
    fn signup_mode_defaults_to_closed_and_respects_settings() {
        let conn = rusqlite::Connection::open_in_memory().unwrap();
        mangaread_core::db::init_db(&conn).unwrap();
        if std::env::var("RESEND_API_KEY").is_ok() {
            return;
        }
        assert_eq!(signup_mode(&conn), SignupMode::Closed);
        mangaread_core::db::set_setting(&conn, ALLOW_UNVERIFIED_KEY, "1", 1).unwrap();
        assert_eq!(signup_mode(&conn), SignupMode::Direct);
        mangaread_core::db::set_setting(&conn, RESEND_API_KEY_SETTING, "re_test_123", 1).unwrap();
        assert_eq!(signup_mode(&conn), SignupMode::Email);
    }
}
