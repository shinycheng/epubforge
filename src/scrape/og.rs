//! Generic `og:novel:*` provider.
//!
//! Chinese fiction sites converged on an Open Graph extension for novels
//! (originally for search-engine ingestion). It is a small, stable, purely
//! declarative set of `<meta>` tags:
//!
//! ```html
//! <meta property="og:novel:book_name" content="斗破苍穹"/>
//! <meta property="og:novel:author" content="天蚕土豆"/>
//! <meta property="og:novel:category" content="异世大陆"/>
//! <meta property="og:novel:status" content="完本"/>
//! <meta property="og:novel:update_time" content="2018-09-19 09:59:53"/>
//! ```
//!
//! Parsing those is far more robust than scraping rendered markup, and it works
//! unchanged across every site that implements the convention — which is why
//! the URL-input path is not tied to any single provider.

use anyhow::Result;
use once_cell::sync::Lazy;
use regex::Regex;

use super::http;
use super::{Provider, Scraped};

static META: Lazy<Regex> = Lazy::new(|| {
    // Attribute order varies between sites, so match both arrangements.
    Regex::new(
        r#"(?is)<meta[^>]*?(?:property|name)\s*=\s*["']([^"']+)["'][^>]*?content\s*=\s*["']([^"']*)["'][^>]*?>|<meta[^>]*?content\s*=\s*["']([^"']*)["'][^>]*?(?:property|name)\s*=\s*["']([^"']+)["'][^>]*?>"#,
    )
    .expect("valid meta regex")
});

/// Extract every `<meta>` name/property pair from a document.
pub fn meta_tags(html: &str) -> Vec<(String, String)> {
    META.captures_iter(html)
        .filter_map(|c| match (c.get(1), c.get(2), c.get(3), c.get(4)) {
            (Some(k), Some(v), _, _) => Some((k.as_str().to_lowercase(), v.as_str().to_string())),
            (_, _, Some(v), Some(k)) => Some((k.as_str().to_lowercase(), v.as_str().to_string())),
            _ => None,
        })
        .collect()
}

/// Build a [`Scraped`] from a document's Open Graph tags.
pub fn parse(html: &str, source: &str, url: &str) -> Scraped {
    let tags = meta_tags(html);
    let get = |key: &str| -> Option<String> {
        tags.iter()
            .find(|(k, v)| k == key && !v.trim().is_empty())
            .map(|(_, v)| decode_entities(v.trim()))
    };

    let mut out = Scraped {
        source: source.to_string(),
        url: url.to_string(),
        title: get("og:novel:book_name").or_else(|| get("og:title")),
        author: get("og:novel:author"),
        description: get("og:description").or_else(|| get("description")),
        status: get("og:novel:status"),
        cover_url: get("og:image").map(|u| http::absolutise(&u)),
        update_date: get("og:novel:update_time"),
        ..Default::default()
    };

    // The category is a genuine subject heading; the status is worth keeping as
    // a tag because that is how readers filter their libraries.
    if let Some(c) = get("og:novel:category") {
        out.tags.push(c);
    }
    if let Some(s) = &out.status {
        let normalised = match s.as_str() {
            "完本" | "已完结" | "完结" => "完结",
            "连载" | "连载中" | "未完结" => "连载中",
            other => other,
        };
        if !out.tags.iter().any(|t| t == normalised) {
            out.tags.push(normalised.to_string());
        }
    }

    out
}

/// The handful of XML entities that show up in `content` attributes.
fn decode_entities(s: &str) -> String {
    s.replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&apos;", "'")
        .replace("&nbsp;", " ")
}

/// Works on any site implementing the `og:novel` convention. Cannot search —
/// the user supplies the URL.
#[derive(Default)]
pub struct OpenGraph;

impl Provider for OpenGraph {
    fn name(&self) -> &'static str {
        "og"
    }

    fn search(&self, _title: &str, _author: Option<&str>) -> Result<Vec<super::Candidate>> {
        anyhow::bail!("通用 Open Graph 源不支持搜索，请直接提供书籍链接")
    }

    /// For this provider the "id" is the page URL itself.
    fn fetch(&self, id: &str) -> Result<Scraped> {
        let html = http::get(id)?;
        let host = id
            .split("://")
            .nth(1)
            .and_then(|r| r.split('/').next())
            .unwrap_or("og");
        let scraped = parse(&html, host, id);
        if scraped.title.is_none() {
            anyhow::bail!("{id} 未提供 og:novel 元数据，无法识别");
        }
        Ok(scraped)
    }

    fn id_from_url(&self, url: &str) -> Option<String> {
        url.starts_with("http").then(|| url.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PAGE: &str = r#"
<html><head>
<meta charset="utf-8"/>
<meta name="description" content="天蚕土豆创作的玄幻小说"/>
<meta property="og:type" content="novel"/>
<meta property="og:title" content="斗破苍穹"/>
<meta property="og:description" content="这里是属于斗气的世界，没有花俏艳丽的魔法&amp;有的仅仅是斗气！"/>
<meta property="og:image" content="//bookcover.yuewen.com/qdbimg/349573/1209977/180"/>
<meta property="og:novel:category" content="异世大陆"/>
<meta property="og:novel:author" content="天蚕土豆"/>
<meta property="og:novel:book_name" content="斗破苍穹"/>
<meta property="og:novel:status" content="完本"/>
<meta property="og:novel:update_time" content="2018-09-19 09:59:53"/>
<meta content="《斗破苍穹：斗帝之路》" property="og:novel:latest_chapter_name"/>
</head><body></body></html>"#;

    #[test]
    fn parses_the_og_novel_set() {
        let s = parse(PAGE, "qidian", "https://m.qidian.com/book/1209977/");
        assert_eq!(s.title.as_deref(), Some("斗破苍穹"));
        assert_eq!(s.author.as_deref(), Some("天蚕土豆"));
        assert_eq!(s.status.as_deref(), Some("完本"));
        assert_eq!(s.update_date.as_deref(), Some("2018-09-19 09:59:53"));
        assert_eq!(
            s.cover_url.as_deref(),
            Some("https://bookcover.yuewen.com/qdbimg/349573/1209977/180")
        );
        assert!(s.description.as_deref().unwrap().contains("斗气的世界"));
    }

    #[test]
    fn decodes_entities_in_content() {
        let s = parse(PAGE, "qidian", "u");
        assert!(s.description.as_deref().unwrap().contains("魔法&有的"));
    }

    #[test]
    fn category_and_status_become_tags() {
        let s = parse(PAGE, "qidian", "u");
        assert!(s.tags.contains(&"异世大陆".to_string()));
        assert!(s.tags.contains(&"完结".to_string()), "tags: {:?}", s.tags);
    }

    #[test]
    fn handles_reversed_attribute_order() {
        let tags = meta_tags(PAGE);
        assert!(tags
            .iter()
            .any(|(k, v)| k == "og:novel:latest_chapter_name" && v.contains("斗帝之路")));
    }

    #[test]
    fn date_is_trimmed_to_a_day_in_metadata() {
        let m = parse(PAGE, "qidian", "u").to_metadata();
        assert_eq!(m.date.as_deref(), Some("2018-09-19"));
    }

    #[test]
    fn missing_og_data_is_reported_not_guessed() {
        let s = parse("<html><head><title>x</title></head></html>", "x", "u");
        assert!(s.title.is_none());
    }
}
