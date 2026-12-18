use std::sync::LazyLock;
use std::time::Duration;
use thirtyfour::WebDriver;
use tracing;

static HTTP_CLIENT: LazyLock<reqwest::Client> = LazyLock::new(|| {
    reqwest::Client::builder()
        .timeout(Duration::from_secs(15))
        .user_agent("Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/120.0.0.0 Safari/537.36")
        .build()
        .expect("valid HTTP client")
});

/// Fast direct HTTP fetch of a page's HTML. Returns `Some(html)` on HTTP 200
/// if the body doesn't look like a Cloudflare challenge. Returns `None` on
/// any error, non-200 status, or Cloudflare challenge detection so callers
/// can fall back to WebDriver.
pub async fn fetch_html_fast(url: &str) -> Option<String> {
    let response = HTTP_CLIENT
        .get(url)
        .header(
            "Accept",
            "text/html,application/xhtml+xml,application/xml;q=0.9,image/webp,*/*;q=0.8",
        )
        .header("Accept-Language", "en-US,en;q=0.5")
        .send()
        .await
        .ok()?;

    if response.status() != reqwest::StatusCode::OK {
        return None;
    }

    let body = response.text().await.ok()?;

    // Detect Cloudflare challenge pages
    let lower = body.to_lowercase();
    if lower.contains("just a moment")
        || lower.contains("cf-browser-verification")
        || lower.contains("challenge-platform")
    {
        return None;
    }

    Some(body)
}

static RE_CHAPTER_PRIMARY: LazyLock<regex_lite::Regex> = LazyLock::new(|| {
    regex_lite::Regex::new(r"(?i)(?:chapter|ch\.?|capitulo)\s*(\d+(?:\.\d+)?)")
        .expect("valid primary chapter regex")
});
static RE_CHAPTER_FRAC: LazyLock<regex_lite::Regex> = LazyLock::new(|| {
    regex_lite::Regex::new(r"[_-](\d+)-(\d+)$").expect("valid fractional chapter regex")
});
static RE_CHAPTER_TAIL: LazyLock<regex_lite::Regex> = LazyLock::new(|| {
    regex_lite::Regex::new(r"[_-](\d+(?:\.\d+)?)$").expect("valid tail chapter regex")
});

/// Run a small DOM query script directly inside Chromium to avoid serializing
/// and re-parsing 200KB+ HTML documents in Rust. Returns `None` on JS/WebDriver
/// error so callers can fall back to `driver.source()`.
pub async fn eval_string_list(driver: &WebDriver, script: &str) -> Option<Vec<String>> {
    let val = driver.execute(script, vec![]).await.ok()?;
    let arr = val.json().as_array()?;
    let mut out = Vec::with_capacity(arr.len());
    for item in arr {
        if let Some(s) = item.as_str()
            && !s.is_empty()
        {
            out.push(s.to_string());
        }
    }
    Some(out)
}

/// Wait briefly for dynamic page content to finish rendering.
///
/// Defaults to 600ms (overridable via `SCRAPER_WAIT_MS`) instead of a 2s hard
/// sleep, which substantially speeds up multi-page scans and chapter syncs.
pub async fn wait_for_page(_driver: &WebDriver, label: &str) {
    let ms = std::env::var("SCRAPER_WAIT_MS")
        .ok()
        .and_then(|v| v.parse::<u64>().ok())
        .unwrap_or(600);
    if ms > 0 {
        tracing::debug!("{label}: waiting {ms}ms for dynamic content");
        tokio::time::sleep(std::time::Duration::from_millis(ms)).await;
    }
}

/// Number of catalog pages each adapter scans per discovery pass.
/// Overridable via `SCRAPER_DISCOVERY_PAGES` (default 5, clamped 1..=25).
pub fn discovery_pages() -> usize {
    std::env::var("SCRAPER_DISCOVERY_PAGES")
        .ok()
        .and_then(|v| v.parse::<usize>().ok())
        .unwrap_or(5)
        .clamp(1, 25)
}

/// Resolve a possibly-relative URL against a given base origin.
///
/// Handles three cases:
/// - Already-absolute URLs (`http://...` / `https://...`) are returned as-is.
/// - Protocol-relative URLs (`//host/path`) get `https:` prepended.
/// - Absolute paths (`/path`) are joined to the base origin.
/// - Relative paths (`path`) are joined with a `/` separator.
///
/// # Arguments
/// * `base_origin` — Scheme + host (e.g. `"https://example.com"`).
/// * `href` — The raw href value to resolve.
///
/// # Returns
/// A fully-qualified URL string.
pub fn make_absolute(base_origin: &str, href: &str) -> String {
    if href.starts_with("http") || href.starts_with("//") {
        // already absolute, or protocol-relative
        if href.starts_with("//") {
            // protocol-relative — prepend https:
            format!("https:{}", href)
        } else {
            href.to_string()
        }
    } else if href.starts_with('/') {
        // absolute path
        format!("{}{}", base_origin.trim_end_matches('/'), href)
    } else {
        // relative path
        format!(
            "{}/{}",
            base_origin.trim_end_matches('/'),
            href.trim_start_matches('/')
        )
    }
}

/// Extract a chapter number from text or a URL segment.
///
/// Supports patterns such as `"Chapter 124"`, `"Ch. 5"`, `"Chapter 522.6"`,
/// `"/chapter-124"`, and `"/chapter-522-6"` (decoded as `522.6`).
///
/// # Arguments
/// * `s` — The text or URL to scan.
///
/// # Returns
/// The extracted number, or [`None`] if no chapter-like pattern is found.
pub fn extract_chapter_number(s: &str) -> Option<f64> {
    // Primary: match "Chapter 124", "Ch. 124", "Chapter 522.6", "capitulo 124"
    if let Some(caps) = RE_CHAPTER_PRIMARY.captures(s)
        && let Some(m) = caps.get(1)
        && let Ok(n) = m.as_str().parse::<f64>()
    {
        return Some(n);
    }
    // Fallback: hyphen or underscore before number at end of slug segment
    // e.g. "/chapter-124" → 124, "/chapter-522-6" → 522.6
    if let Some(caps) = RE_CHAPTER_FRAC.captures(s) {
        let whole = caps.get(1)?.as_str();
        let frac = caps.get(2)?.as_str();
        if let (Ok(w), Ok(f)) = (whole.parse::<f64>(), frac.parse::<f64>()) {
            return Some(w + f / 10.0_f64.powf(frac.len() as f64));
        }
    }
    // Last resort: standalone number at end of URL segment
    if let Some(caps) = RE_CHAPTER_TAIL.captures(s)
        && let Some(m) = caps.get(1)
    {
        return m.as_str().parse::<f64>().ok();
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_extract_standard() {
        assert_eq!(extract_chapter_number("Chapter 124"), Some(124.0));
        assert_eq!(extract_chapter_number("Ch. 5"), Some(5.0));
        assert_eq!(extract_chapter_number("Chapter 522.6"), Some(522.6));
    }

    #[test]
    fn test_extract_from_url() {
        assert_eq!(
            extract_chapter_number("/manga/slug/chapter-124"),
            Some(124.0)
        );
        assert_eq!(
            extract_chapter_number("https://site.com/manga/x/chapter-522-6"),
            Some(522.6)
        );
    }

    #[test]
    fn test_make_absolute() {
        assert_eq!(
            make_absolute("https://example.com", "/path"),
            "https://example.com/path"
        );
        assert_eq!(
            make_absolute("https://example.com", "https://other.com/x"),
            "https://other.com/x"
        );
        assert_eq!(
            make_absolute("https://example.com", "relative"),
            "https://example.com/relative"
        );
    }
}
