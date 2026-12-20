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

/// A scraped description, or `None` when it is only a source's SEO template
/// around the title ("Read <titles> Fastest and highest quality updates",
/// "<title> chapters for free, don't miss out the latest updates.").
///
/// Whole-template match only: titles contain every kind of punctuation, so
/// cutting sentences out would leave pieces of them behind.
pub fn clean_description(text: &str) -> Option<String> {
    let trimmed = text.trim();
    let normalized = trimmed
        .to_lowercase()
        .replace("&#039;", "'")
        .replace("&#39;", "'")
        .replace('\u{2019}', "'");
    let body = normalized.trim_end_matches('.');
    let filler = (body.starts_with("read ")
        && body.ends_with("fastest and highest quality updates"))
        || body.ends_with("chapters for free, don't miss out the latest updates");
    (!trimmed.is_empty() && !filler).then(|| trimmed.to_string())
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
    fn test_clean_description_drops_source_templates() {
        for filler in [
            "Read Solo Leveling: Ragnarok - updating Fastest and highest quality updates",
            "Read Breakers - 브레이커즈 Fastest and highest quality updates",
            "Read Shut Up, Evil Dragon! I Don&#039;t Care? - Dr. X Fastest and highest quality updates",
            "Mr. Kim Strikes It Rich chapters for free, don't miss out the latest updates.",
            "Skills! chapters for free, don\u{2019}t miss out the latest updates.",
            "",
            "   ",
        ] {
            assert_eq!(clean_description(filler), None, "{filler}");
        }
    }

    #[test]
    fn test_clean_description_keeps_genuine_text() {
        for text in [
            "A tale of heroism and destiny in a fantasy world.",
            "Read this amazing story about updates to the hero's journey",
            "He gives away chapters for free. Then the guild finds out!",
        ] {
            assert_eq!(clean_description(text).as_deref(), Some(text));
        }
        assert_eq!(clean_description("  Trimmed. "), Some("Trimmed.".into()));
    }
}
