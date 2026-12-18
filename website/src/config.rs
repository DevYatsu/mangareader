//! Site configuration driven by environment variables and DB-backed settings.

/// User-facing branding settings exposed via `/api/v1/meta`.
pub struct SiteConfig {
    pub site_title: String,
    pub accent: String,
    pub bg_page: String,
}

fn is_valid_hex(s: &str) -> bool {
    let hex = s.trim().trim_start_matches('#');
    hex.len() == 6 && hex.bytes().all(|b| b.is_ascii_hexdigit())
}

fn normalize_hex(s: &str) -> String {
    let hex = s.trim().trim_start_matches('#').to_lowercase();
    format!("#{hex}")
}

impl SiteConfig {
    pub fn from_env() -> Self {
        Self {
            site_title: std::env::var("SITE_TITLE").unwrap_or_else(|_| "MangaRead".into()),
            accent: std::env::var("SITE_COLOR").unwrap_or_else(|_| "#f43f5e".into()),
            bg_page: std::env::var("SITE_BG").unwrap_or_else(|_| "#09090b".into()),
        }
    }

    pub fn from_settings(map: &std::collections::HashMap<String, String>) -> Self {
        let mut cfg = Self::from_env();
        if let Some(title) = map.get("site_title") {
            if !title.trim().is_empty() {
                cfg.site_title = title.clone();
            }
        }
        if let Some(accent) = map.get("site_accent") {
            if !accent.trim().is_empty() && is_valid_hex(accent) {
                cfg.accent = normalize_hex(accent);
            }
        }
        if let Some(bg) = map.get("site_bg") {
            if !bg.trim().is_empty() && is_valid_hex(bg) {
                cfg.bg_page = normalize_hex(bg);
            }
        }
        cfg
    }
}

pub fn site_config(conn: &rusqlite::Connection) -> SiteConfig {
    match mangaread_core::db::all_settings(conn) {
        Ok(map) => SiteConfig::from_settings(&map),
        Err(_) => SiteConfig::from_env(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    #[test]
    fn settings_overlay_beats_env() {
        let mut map = HashMap::new();
        map.insert("site_title".into(), "MyDen".into());
        map.insert("site_accent".into(), "not-a-color".into());
        let c = SiteConfig::from_settings(&map);
        assert_eq!(c.site_title, "MyDen");
        assert_eq!(c.accent, "#f43f5e");
    }
}
