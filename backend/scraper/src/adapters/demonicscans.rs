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
static SEL_TITLE: LazyLock<Selector> = LazyLock::new(|| Selector::parse("h1").unwrap());
static SEL_DESC: LazyLock<Selector> =
    LazyLock::new(|| Selector::parse("meta[name='description']").unwrap());
static SEL_AUTHOR: LazyLock<Selector> =
    LazyLock::new(|| Selector::parse(".author, .artist, [class*='author']").unwrap());
static SEL_COVER: LazyLock<Selector> = LazyLock::new(|| {
    Selector::parse(
        "img[class*='cover'], .manga-cover img, img[class*='thumbnail'], #manga-page img",
    )
    .unwrap()
});
static SEL_CHAPTER: LazyLock<Selector> =
    LazyLock::new(|| Selector::parse("#chapters-list a, a.chplinks, a[href*='chapter=']").unwrap());
static SEL_PAGE_IMG: LazyLock<Selector> = LazyLock::new(|| {
    Selector::parse(".imgholder, img[class*='page-image'], .reader-img img, #reader img, .chapter-content img, img[alt*='page']")
        .unwrap()
});

/// Adapter for [Demonicscans.org](https://demonicscans.org).
///
/// - **Listing page**: `/index.php` — finds `<a>` links whose `href` contains `/manga/`.
/// - **Detail page**: extracts the `<h1>` title, meta description, author selectors,
///   cover image, and chapter links from `#chapters-list`.
/// - **Chapter page**: matches page images against multiple selector patterns and falls
///   back to all `<img>` tags (filtering out logos/icons/avatars).
pub struct DemonicscansAdapter;

#[async_trait]
impl SiteAdapter for DemonicscansAdapter {
    fn source_name(&self) -> &str {
        "demonicscans"
    }

    fn base_url(&self) -> &str {
        "https://demonicscans.org"
    }

    async fn discover_manga(&self, driver: &WebDriver) -> anyhow::Result<Vec<MangaListing>> {
        let max_pages = helpers::discovery_pages();
        let link_selector = &*SEL_MANGA_LINK;
        let img_selector = &SEL_IMG;

        let mut urls = vec!["https://demonicscans.org/index.php".to_string()];
        for page in 1..=max_pages {
            urls.push(format!("https://demonicscans.org/manga.php?list={page}"));
        }

        let mut manga = Vec::new();
        let mut seen = std::collections::HashSet::new();
        let mut skipped = 0u32;

        for (idx, url) in urls.iter().enumerate() {
            if let Err(e) = driver.goto(url).await {
                if idx == 0 {
                    return Err(e.into());
                }
                tracing::warn!("demonicscans catalog page {url} failed: {e}");
                break;
            }
            helpers::wait_for_page(driver, &format!("demonicscans catalog {}", idx + 1)).await;

            let page_source = driver.source().await?;
            let document = Html::parse_document(&page_source);
            let before = manga.len();

            for element in document.select(link_selector) {
                let href = element.value().attr("href").unwrap_or("");
                if href.len() < 10 || href == "/" || !href.contains("/manga/") {
                    skipped += 1;
                    continue;
                }

                let detail_url = if href.starts_with("http") {
                    href.to_string()
                } else {
                    format!("https://demonicscans.org{}", href)
                };

                if !seen.insert(detail_url.clone()) {
                    continue;
                }

                let title = element.text().collect::<String>().trim().to_string();
                let title = if title.is_empty() {
                    element
                        .select(img_selector)
                        .next()
                        .and_then(|img| img.value().attr("alt"))
                        .unwrap_or("Unknown")
                        .to_string()
                } else {
                    title
                };

                let cover_url = element
                    .select(img_selector)
                    .next()
                    .and_then(|img| img.value().attr("src"))
                    .map(|s| {
                        if s.starts_with("http") {
                            s.to_string()
                        } else {
                            format!("https://demonicscans.org{}", s)
                        }
                    });

                manga.push(MangaListing {
                    title,
                    detail_url,
                    cover_url,
                });
            }

            // Stop paginating catalog pages once a page yields no new entries.
            if idx > 0 && manga.len() == before {
                break;
            }
        }

        tracing::info!(
            "discovery complete: {} unique manga found ({} links skipped)",
            manga.len(),
            skipped
        );
        Ok(manga)
    }

    async fn fetch_manga(&self, driver: &WebDriver, detail_url: &str) -> anyhow::Result<MangaInfo> {
        driver.goto(detail_url).await?;
        helpers::wait_for_page(driver, "demonicscans detail").await;

        let page_source = driver.source().await?;
        tracing::debug!(
            "page source fetched ({} bytes), parsing HTML...",
            page_source.len()
        );
        let document = Html::parse_document(&page_source);

        // Extract title from the page
        let title = document
            .select(&SEL_TITLE)
            .next()
            .map(|e| e.text().collect::<String>().trim().to_string())
            .unwrap_or_else(|| "Unknown".to_string());

        // Extract description, clean SEO filler
        let description = document
            .select(&SEL_DESC)
            .next()
            .and_then(|e| e.value().attr("content"))
            .and_then(mangaread_core::domain::clean_description);

        // Extract author
        let author = document
            .select(&SEL_AUTHOR)
            .next()
            .map(|e| e.text().collect::<String>().trim().to_string());

        // Extract cover image
        let cover_url = document
            .select(&SEL_COVER)
            .next()
            .and_then(|e| e.value().attr("src"))
            .map(|s| helpers::make_absolute(self.base_url(), s));

        // Extract chapter links
        let chapters: Vec<ChapterListing> = document
            .select(&SEL_CHAPTER)
            .filter_map(|e| {
                let href = e.value().attr("href")?;
                let text = e.text().collect::<String>().trim().to_string();
                let url = helpers::make_absolute(self.base_url(), href);

                let number = helpers::extract_chapter_number(&text)
                    .or_else(|| helpers::extract_chapter_number(&url))
                    .unwrap_or(0.0);

                Some(ChapterListing {
                    title: if text.is_empty() { None } else { Some(text) },
                    number,
                    url,
                })
            })
            .collect();

        tracing::debug!(
            "parsed manga: title=\"{title}\" author={} description={} cover={} chapters={}",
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
                if let Some(src) = img
                    .value()
                    .attr("src")
                    .or_else(|| img.value().attr("data-src"))
                {
                    pages.push(helpers::make_absolute(self.base_url(), src));
                }
            }
            if pages.is_empty() {
                for img in document.select(&SEL_IMG) {
                    if let Some(src) = img.value().attr("src") {
                        if src.contains("logo") || src.contains("icon") || src.contains("avatar") {
                            continue;
                        }
                        pages.push(helpers::make_absolute(self.base_url(), src));
                    }
                }
            }
            if !pages.is_empty() {
                tracing::debug!("fast HTTP extraction: {} pages found", pages.len());
                return Ok(pages);
            }
        }

        // Fallback: WebDriver path
        driver.goto(chapter_url).await?;
        helpers::wait_for_page(driver, "demonicscans chapter").await;

        const JS_EXTRACT: &str = r#"
            const sel = ".imgholder, img[class*='page-image'], .reader-img img, #reader img, .chapter-content img, img[alt*='page']";
            let urls = Array.from(document.querySelectorAll(sel))
                .map(el => el.getAttribute('src') || el.getAttribute('data-src') || '')
                .filter(Boolean);
            if (urls.length === 0) {
                urls = Array.from(document.querySelectorAll('img'))
                    .map(el => el.getAttribute('src') || '')
                    .filter(u => u && !u.includes('logo') && !u.includes('icon') && !u.includes('avatar'));
            }
            return urls;
        "#;
        if let Some(raw_urls) = helpers::eval_string_list(driver, JS_EXTRACT).await
            && !raw_urls.is_empty()
        {
            let pages: Vec<String> = raw_urls
                .into_iter()
                .map(|u| helpers::make_absolute(self.base_url(), &u))
                .collect();
            tracing::debug!("fast DOM extraction: {} pages found", pages.len());
            return Ok(pages);
        }

        let page_source = driver.source().await?;
        let document = Html::parse_document(&page_source);

        let mut pages: Vec<String> = Vec::new();
        for img in document.select(&SEL_PAGE_IMG) {
            if let Some(src) = img
                .value()
                .attr("src")
                .or_else(|| img.value().attr("data-src"))
            {
                pages.push(helpers::make_absolute(self.base_url(), src));
            }
        }

        if pages.is_empty() {
            for img in document.select(&SEL_IMG) {
                if let Some(src) = img.value().attr("src") {
                    if src.contains("logo") || src.contains("icon") || src.contains("avatar") {
                        continue;
                    }
                    pages.push(helpers::make_absolute(self.base_url(), src));
                }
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
