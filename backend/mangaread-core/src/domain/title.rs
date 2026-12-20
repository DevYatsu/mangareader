//! Utilities for cleaning and normalising manga/series titles across sources.

/// Collapse internal whitespace (newlines → space, multiple → single).
fn collapse_whitespace(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut sp = false;
    for c in s.chars() {
        if c.is_whitespace() || c == '\n' || c == '\r' {
            if !sp {
                out.push(' ');
                sp = true;
            }
        } else {
            out.push(c);
            sp = false;
        }
    }
    out.trim().to_string()
}

/// Clean a title for display: strip "...", ";;" concatenations, trailing
/// source IDs, parenthetical suffixes, and excessive whitespace.
/// Preserves original capitalisation.
pub fn clean_display_title(title: &str) -> String {
    let t = collapse_whitespace(title);
    // Strip everything after "..." (truncated listing titles)
    let t = t.find("...").map(|p| t[..p].trim()).unwrap_or(&t);
    // Strip alternate titles separated by ;;
    let t = t.find(";;").map(|p| t[..p].trim()).unwrap_or(t);
    let t = t.trim();
    // Strip trailing numeric-only segments (source IDs on listing pages)
    let t = t.trim_end_matches(|c: char| c.is_ascii_digit());
    let t = t.trim();
    // Strip parenthetical suffixes at end
    let t = if let Some(pos) = t.rfind('(') {
        let before = t[..pos].trim_end();
        let after = t[pos..].trim();
        if after.ends_with(')') && !after[1..after.len() - 1].contains('(') {
            before
        } else {
            t
        }
    } else {
        t
    };
    let t = t.trim_matches(|c: char| c.is_ascii_punctuation() || c.is_whitespace());
    t.to_string()
}

/// Normalize a title for matching across sources (aggressive: lowercase + strip).
pub fn normalize_title(title: &str) -> String {
    clean_display_title(title).to_lowercase()
}

/// SEO filler phrases injected by some sources as meta descriptions.
/// Each entry is a lowercase substring that identifies filler text.
const FILLER_PATTERNS: &[&str] = &[
    "fastest and highest quality updates",
    "chapters for free",
    "miss out the latest updates",
    "updating fastest and highest quality",
];

/// Normalize text for filler matching: lowercase, straight apostrophes,
/// common HTML entities decoded, whitespace collapsed.
fn normalize_for_filler_match(text: &str) -> String {
    let mut s = text.to_lowercase();
    // Straighten curly apostrophes (U+2018, U+2019) to ASCII '
    s = s.replace(['\u{2018}', '\u{2019}'], "'");
    // Decode common HTML entities
    s = s
        .replace("&amp;", "&")
        .replace("&nbsp;", " ")
        .replace("&#39;", "'")
        .replace("&quot;", "\"")
        .replace("&lt;", "<")
        .replace("&gt;", ">");
    // Collapse whitespace
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Remove SEO filler descriptions returned by some scraped sources.
///
/// Returns `None` when the text is entirely filler, otherwise the trimmed
/// text with any filler sentence removed. Conservative: a genuine synopsis
/// that merely contains words like "read" or "updates" is left unchanged.
pub fn clean_description(text: &str) -> Option<String> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return None;
    }
    let normalized = normalize_for_filler_match(trimmed);
    let has_filler = FILLER_PATTERNS.iter().any(|p| normalized.contains(p));
    if !has_filler {
        return Some(trimmed.to_string());
    }
    // Filler detected. Split into sentences and drop filler sentences,
    // keeping any surrounding real text.
    let sentences: Vec<&str> = trimmed
        .split(['.', '!', '?'])
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect();
    let kept: Vec<&str> = sentences
        .into_iter()
        .filter(|s| {
            let norm = normalize_for_filler_match(s);
            !FILLER_PATTERNS.iter().any(|p| norm.contains(p))
        })
        .collect();
    if kept.is_empty() {
        None
    } else {
        Some(kept.join(". "))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_clean_basic() {
        assert_eq!(clean_display_title("Martial Peak"), "Martial Peak");
    }

    #[test]
    fn test_clean_truncated() {
        assert_eq!(
            clean_display_title("Martial Peak...\n36850575"),
            "Martial Peak"
        );
    }

    #[test]
    fn test_clean_alt_titles() {
        assert_eq!(
            clean_display_title("Nano Machine;;나노마신"),
            "Nano Machine"
        );
    }

    #[test]
    fn test_normalize() {
        assert_eq!(normalize_title("Martial Peak"), "martial peak");
        assert_eq!(normalize_title("Martial Peak;;36850575"), "martial peak");
    }

    #[test]
    fn test_clean_description_removes_filler() {
        // All-filler samples return None
        assert_eq!(
            clean_description(
                "Full-Time Awakening chapters for free, don't miss out the latest updates."
            ),
            None
        );
        assert_eq!(
            clean_description(
                "Read Solo Leveling: Ragnarok - updating Fastest and highest quality updates"
            ),
            None
        );
        assert_eq!(
            clean_description("Read Breakers - 브레이커즈 Fastest and highest quality updates"),
            None
        );
        assert_eq!(
            clean_description(
                "Read Tomb Raider King — End Line Fastest and highest quality updates"
            ),
            None
        );
        // Case-insensitive
        assert_eq!(
            clean_description("READ SOLO LEVELING FASTEST AND HIGHEST QUALITY UPDATES"),
            None
        );
        // Curly apostrophe
        assert_eq!(
            clean_description(
                "Full-Time Awakening chapters for free, don’t miss out the latest updates."
            ),
            None
        );
        // HTML entities
        assert_eq!(
            clean_description(
                "Read Solo Leveling&amp; Friends Fastest and highest quality updates"
            ),
            None
        );
    }

    #[test]
    fn test_clean_description_keeps_genuine_text() {
        // Genuine synopsis unchanged
        assert_eq!(
            clean_description("A tale of heroism and destiny in a fantasy world."),
            Some("A tale of heroism and destiny in a fantasy world.".to_string())
        );
        // Contains "read" and "updates" but not filler patterns
        assert_eq!(
            clean_description("Read this amazing story about updates to the hero's journey"),
            Some("Read this amazing story about updates to the hero's journey".to_string())
        );
        // Empty / whitespace
        assert_eq!(clean_description(""), None);
        assert_eq!(clean_description("   "), None);
    }

    #[test]
    fn test_clean_description_removes_filler_from_mixed_text() {
        // Real text surrounds filler: keep only real text
        assert_eq!(
            clean_description(
                "An epic fantasy adventure. Read Solo Leveling Fastest and highest quality updates. A must-read manga."
            ),
            Some("An epic fantasy adventure. A must-read manga".to_string())
        );
    }
}
