use async_trait::async_trait;
use mangaread_core::{ChapterListing, MangaInfo, MangaListing};
use selectrs::{Html, Selector};
use std::sync::LazyLock;
use thirtyfour::prelude::*;
use tracing;

use crate::adapter::SiteAdapter;
use crate::adapters::helpers;

static SEL_MANGA_LINK: LazyLock<Selector> =
    LazyLock::new(|| Selector::parse("a[href*='/manga/']").unwrap());
static SEL_IMG: LazyLock<Selector> = LazyLock::new(|| Selector::parse("img").unwrap());
static SEL_TITLE: LazyLock<Selector> =
    LazyLock::new(|| Selector::parse("h1.title-detail").unwrap());
static SEL_DESC: LazyLock<Selector> =
    LazyLock::new(|| Selector::parse("meta[name='description']").unwrap());
static SEL_AUTHOR: LazyLock<Selector> =
    LazyLock::new(|| Selector::parse(".author, .artist, [class*='author']").unwrap());
static SEL_COVER: LazyLock<Selector> = LazyLock::new(|| {
    Selector::parse(".detail-info img, img[class*='cover'], meta[itemprop='image']").unwrap()
});
static SEL_CHAPTER: LazyLock<Selector> = LazyLock::new(|| {
    Selector::parse("#nt_listchapter a[href*='/manga/'], .list-chapter a[href*='chapter']").unwrap()
});
static SEL_PAGE_IMG: LazyLock<Selector> =
    LazyLock::new(|| Selector::parse("div.page-chapter img").unwrap());

/// Clean scraped author text: collapse whitespace to single spaces, strip one
/// leading "Author"/"Authors" label (with optional colon, only as a separate
/// word so "Authorsmith" is untouched), then drop leftover separators like
/// "..." or "-". Returns `None` when the remainder is empty or equals
/// "Updating" (case-insensitive) — the site's placeholder for unknown authors.
fn clean_author(raw: &str) -> Option<String> {
    let collapsed: String = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    let trimmed = collapsed.trim();
    if trimmed.is_empty() {
        return None;
    }
    let lower = trimmed.to_lowercase();
    let mut remainder = trimmed;
    for label in ["authors:", "author:", "authors", "author"] {
        if lower.starts_with(label) {
            let after = &trimmed[label.len()..];
            // Only strip when the label is a separate word.
            if after.is_empty() || after.starts_with(char::is_whitespace) {
                remainder = after;
                break;
            }
        }
    }
    // Drop any leftover separators ("...", "-", ":") before the name.
    let remainder = remainder.trim_start_matches([' ', '.', '-', ':', ';', ',']);
    if remainder.is_empty() || remainder.eq_ignore_ascii_case("updating") {
        return None;
    }
    Some(remainder.to_string())
}

/// Adapter for [Manhuaplus.top](https://manhuaplus.top).
///
/// - **Listing page**: `/all-manga/1` — finds `<a>` links with `href` starting with
///   `/manga/` and exactly two path segments (filtering out chapter links and nav).
///   Uses `title` attribute or element text for the manga title.
/// - **Detail page**: extracts the `h1.title-detail` title, meta description, author
///   selectors, cover image (checking `data-original` first, then `src`), and chapter
///   links from `#nt_listchapter` / `.list-chapter`.
/// - **Chapter page**: extracts images from `div.page-chapter img`, falling back
///   through `src` → `data-src` → `data-original`.
pub struct ManhuaplusAdapter;

#[async_trait]
impl SiteAdapter for ManhuaplusAdapter {
    fn source_name(&self) -> &str {
        "manhuaplus"
    }

    fn base_url(&self) -> &str {
        "https://manhuaplus.top"
    }

    async fn discover_manga(&self, driver: &WebDriver) -> anyhow::Result<Vec<MangaListing>> {
        let max_pages = helpers::discovery_pages();
        let link_selector = &*SEL_MANGA_LINK;
        let img_selector = &SEL_IMG;

        let mut manga = Vec::new();
        let mut seen = std::collections::HashSet::new();

        for page in 1..=max_pages {
            let url = format!("https://manhuaplus.top/all-manga/{page}");
            tracing::debug!("navigating to listing page {page}/{max_pages}: {url}");
            if let Err(e) = driver.goto(&url).await {
                if page == 1 {
                    return Err(e.into());
                }
                tracing::warn!("manhuaplus page {page} failed, stopping pagination: {e}");
                break;
            }
            helpers::wait_for_page(driver, &format!("manhuaplus listing p.{page}")).await;

            let page_source = driver.source().await?;
            let document = Html::parse_document(&page_source);
            let before = manga.len();

            for element in document.select(link_selector) {
                let href = element.value().attr("href").unwrap_or("");
                let path = href.strip_prefix("https://manhuaplus.top").unwrap_or(href);
                if !path.starts_with("/manga/") || path.matches('/').count() > 2 {
                    continue;
                }

                let detail_url = if href.starts_with("http") {
                    href.to_string()
                } else {
                    helpers::make_absolute(self.base_url(), href)
                };

                if !seen.insert(detail_url.clone()) {
                    continue;
                }

                let title = element
                    .value()
                    .attr("title")
                    .map(|s| s.to_string())
                    .filter(|s| !s.is_empty())
                    .or_else(|| {
                        let t = element.text().collect::<String>().trim().to_string();
                        if t.is_empty() { None } else { Some(t) }
                    })
                    .unwrap_or_else(|| "Unknown".to_string());

                let cover_url = element
                    .select(img_selector)
                    .next()
                    .and_then(|img| {
                        img.value()
                            .attr("data-original")
                            .or_else(|| img.value().attr("src"))
                    })
                    .filter(|s| !s.starts_with("data:"))
                    .map(|s| {
                        if s.starts_with("http") {
                            s.to_string()
                        } else {
                            helpers::make_absolute(self.base_url(), s)
                        }
                    });

                manga.push(MangaListing {
                    title,
                    detail_url,
                    cover_url,
                });
            }

            if manga.len() == before {
                tracing::debug!("manhuaplus page {page} yielded 0 new manga; stopping");
                break;
            }
        }

        tracing::info!("discovery complete: {} manga found", manga.len());
        Ok(manga)
    }

    async fn fetch_manga(&self, driver: &WebDriver, detail_url: &str) -> anyhow::Result<MangaInfo> {
        tracing::debug!("navigating to manga detail page: {detail_url}");
        driver.goto(detail_url).await?;
        helpers::wait_for_page(driver, "manhuaplus").await;

        let page_source = driver.source().await?;
        tracing::debug!(
            "page source fetched ({} bytes), parsing HTML...",
            page_source.len()
        );
        let document = Html::parse_document(&page_source);

        // Title
        let title = document
            .select(&SEL_TITLE)
            .next()
            .map(|e| e.text().collect::<String>().trim().to_string())
            .unwrap_or_else(|| "Unknown".to_string());

        // Description — try meta description, clean SEO filler
        let description = document
            .select(&SEL_DESC)
            .next()
            .and_then(|e| e.value().attr("content"))
            .and_then(mangaread_core::domain::clean_description);

        // Author
        let author = document
            .select(&SEL_AUTHOR)
            .next()
            .and_then(|e| clean_author(&e.text().collect::<String>()));

        // Cover — try the detail-page img first
        let cover_url = document
            .select(&SEL_COVER)
            .next()
            .and_then(|e| {
                if e.value().name() == "meta" {
                    e.value().attr("content")
                } else {
                    e.value().attr("src")
                }
            })
            .map(|s| {
                if s.starts_with("http") {
                    s.to_string()
                } else {
                    helpers::make_absolute(self.base_url(), s)
                }
            });

        // Chapter list
        let chapters: Vec<ChapterListing> = document
            .select(&SEL_CHAPTER)
            .filter_map(|e| {
                let href = e.value().attr("href")?;
                let text = e.text().collect::<String>().trim().to_string();
                let url = if href.starts_with("http") {
                    href.to_string()
                } else {
                    helpers::make_absolute(self.base_url(), href)
                };

                let number = helpers::extract_chapter_number(&text)
                    .or_else(|| helpers::extract_chapter_number(&url))
                    .unwrap_or(0.0);

                let title = if text.is_empty() || text == format!("Chapter {}", number as u64) {
                    None
                } else {
                    Some(text)
                };

                Some(ChapterListing { title, number, url })
            })
            .collect();

        tracing::debug!(
            "parsed manga: title=\"{}\" author={} description={} cover={} chapters={}",
            title,
            author.as_deref().unwrap_or("none"),
            if description.is_some() {
                "found"
            } else {
                "none"
            },
            cover_url.as_deref().unwrap_or("none"),
            chapters.len(),
        );

        Ok(MangaInfo {
            source: self.source_name().to_string(),
            source_id: detail_url.to_string(),
            title,
            author,
            description,
            cover_url,
            detail_url: detail_url.to_string(),
            chapters,
        })
    }

    async fn fetch_pages(
        &self,
        driver: &WebDriver,
        chapter_url: &str,
    ) -> anyhow::Result<Vec<String>> {
        // Fast path: direct HTTP fetch, no WebDriver/Chrome needed
        if let Some(html) = helpers::fetch_html_fast(chapter_url).await {
            let document = Html::parse_document(&html);
            let mut pages: Vec<String> = Vec::new();
            for img in document.select(&SEL_PAGE_IMG) {
                let src = img
                    .value()
                    .attr("data-original")
                    .or_else(|| img.value().attr("data-src"))
                    .or_else(|| img.value().attr("src"))
                    .map(str::trim)
                    .filter(|u| !u.is_empty() && !u.starts_with("data:"));
                if let Some(url) = src {
                    let full_url = if url.starts_with("http") {
                        url.to_string()
                    } else {
                        helpers::make_absolute(self.base_url(), url)
                    };
                    pages.push(full_url);
                }
            }
            if !pages.is_empty() {
                tracing::debug!("fast HTTP extraction: {} pages found", pages.len());
                return Ok(pages);
            }
        }

        // Fallback: WebDriver path
        driver.goto(chapter_url).await?;
        helpers::wait_for_page(driver, "manhuaplus chapter").await;

        // Fast path: extract image URLs directly inside Chromium's DOM without
        // shipping and re-parsing 200KB+ of HTML in Rust. Prefer data-original /
        // data-src over placeholder src attributes and skip data: URIs or ads.
        const JS_EXTRACT: &str = r#"
            const skip = u => !u || u.startsWith('data:') || /loading|spinner|placeholder|logo|icon|avatar/i.test(u);
            return Array.from(document.querySelectorAll('div.page-chapter img'))
                .map(img => {
                    for (const attr of ['data-original', 'data-src', 'src']) {
                        const v = (img.getAttribute(attr) || '').trim();
                        if (!skip(v)) return v;
                    }
                    return '';
                })
                .filter(Boolean);
        "#;
        if let Some(raw_urls) = helpers::eval_string_list(driver, JS_EXTRACT).await
            && !raw_urls.is_empty()
        {
            let pages: Vec<String> = raw_urls
                .into_iter()
                .map(|url| {
                    if url.starts_with("http") {
                        url
                    } else {
                        helpers::make_absolute(self.base_url(), &url)
                    }
                })
                .collect();
            tracing::debug!("fast DOM extraction: {} pages found", pages.len());
            return Ok(pages);
        }

        let page_source = driver.source().await?;
        let document = Html::parse_document(&page_source);

        let mut pages: Vec<String> = Vec::new();
        for img in document.select(&SEL_PAGE_IMG) {
            let src = img
                .value()
                .attr("data-original")
                .or_else(|| img.value().attr("data-src"))
                .or_else(|| img.value().attr("src"))
                .map(str::trim)
                .filter(|u| !u.is_empty() && !u.starts_with("data:"));
            if let Some(url) = src {
                let full_url = if url.starts_with("http") {
                    url.to_string()
                } else {
                    helpers::make_absolute(self.base_url(), url)
                };
                pages.push(full_url);
            }
        }

        tracing::debug!(
            "page extraction complete: {} pages found{}",
            pages.len(),
            if pages.is_empty() {
                " (no images detected!)"
            } else {
                ""
            }
        );
        Ok(pages)
    }
}

#[cfg(test)]
mod tests {
    use super::clean_author;

    #[test]
    fn clean_author_handles_scraped_formats() {
        // Newlines and extra whitespace collapse, label is stripped.
        assert_eq!(
            clean_author("Authors\n   \n   Milkshake tail sauce"),
            Some("Milkshake tail sauce".to_string())
        );
        // Label plus "..." separator and multiple authors.
        assert_eq!(
            clean_author("Authors\n ... Maslow\n   -   WAN.Z"),
            Some("Maslow - WAN.Z".to_string())
        );
        // "Updating" placeholder after the label.
        assert_eq!(clean_author("Authors ... Updating"), None);
        // "Authorsmith" is a word, not the label — untouched.
        assert_eq!(clean_author("Authorsmith"), Some("Authorsmith".to_string()));
        // Empty input.
        assert_eq!(clean_author(""), None);
        assert_eq!(clean_author("   \n  "), None);
        // "Author:" with colon.
        assert_eq!(clean_author("Author: Maslow"), Some("Maslow".to_string()));
        // "Updating" without a label.
        assert_eq!(clean_author("updating"), None);
        assert_eq!(clean_author("Updating"), None);
    }
}
