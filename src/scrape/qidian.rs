//! 起点中文网 provider.
//!
//! Uses the mobile site, which serves ordinary server-rendered HTML: the search
//! page embeds its result list as JSON, the book page carries the standard
//! `og:novel:*` tags, and the catalogue page renders every chapter as a plain
//! anchor. No JavaScript execution and no session are involved.

use anyhow::{bail, Context, Result};
use once_cell::sync::Lazy;
use regex::Regex;
use serde::Deserialize;

use super::http;
use super::{og, Candidate, Provider, Scraped};

const HOST: &str = "https://m.qidian.com";

#[derive(Default)]
pub struct Qidian;

/// One entry of the search page's embedded result list.
#[derive(Debug, Deserialize)]
struct SearchItem {
    bid: Option<serde_json::Value>,
    #[serde(rename = "bName")]
    b_name: Option<String>,
    #[serde(rename = "bAuth")]
    b_auth: Option<String>,
    cat: Option<String>,
    #[serde(rename = "subCateName")]
    sub_cate_name: Option<String>,
    state: Option<String>,
    cnt: Option<String>,
    desc: Option<String>,
    #[serde(rename = "imgUrl")]
    img_url: Option<String>,
    #[serde(rename = "lastUpdateTime")]
    last_update_time: Option<String>,
}

impl Provider for Qidian {
    fn name(&self) -> &'static str {
        "qidian"
    }

    fn search(&self, title: &str, _author: Option<&str>) -> Result<Vec<Candidate>> {
        let url = format!("{HOST}/search?kw={}", http::encode(title));
        let html = http::get(&url)?;
        let mut out = parse_search(&html);
        // The site ranks by popularity; scoring happens in the caller.
        out.truncate(20);
        if out.is_empty() {
            bail!("起点搜索「{title}」没有返回结果");
        }
        Ok(out)
    }

    fn fetch(&self, id: &str) -> Result<Scraped> {
        let book_url = format!("{HOST}/book/{id}/");
        let html = http::get(&book_url).with_context(|| format!("获取书籍页 {book_url}"))?;

        let mut scraped = og::parse(&html, "qidian", &book_url);
        if scraped.title.is_none() {
            bail!("{book_url} 未返回可识别的书籍元数据");
        }
        for tag in parse_smart_tags(&html) {
            if !scraped.tags.contains(&tag) {
                scraped.tags.push(tag);
            }
        }
        Ok(scraped)
    }

    fn id_from_url(&self, url: &str) -> Option<String> {
        static RE: Lazy<Regex> = Lazy::new(|| {
            Regex::new(r"(?i)qidian\.com/(?:book/info/|book/|info/|chapter/)(\d{3,})")
                .expect("valid qidian url regex")
        });
        RE.captures(url).map(|c| c[1].to_string())
    }
}

/// Pull the embedded result objects out of the search page.
fn parse_search(html: &str) -> Vec<Candidate> {
    let mut out = Vec::new();
    for raw in extract_objects(html, "\"bAuth\"") {
        let Ok(item) = serde_json::from_str::<SearchItem>(&raw) else {
            continue;
        };
        let id = match &item.bid {
            Some(serde_json::Value::Number(n)) => n.to_string(),
            Some(serde_json::Value::String(s)) => s.clone(),
            _ => continue,
        };
        let Some(title) = item.b_name.filter(|t| !t.trim().is_empty()) else {
            continue;
        };
        if out.iter().any(|c: &Candidate| c.id == id) {
            continue;
        }
        out.push(Candidate {
            url: format!("{HOST}/book/{id}/"),
            id,
            title,
            author: item.b_auth,
            category: item.cat,
            sub_category: item.sub_cate_name,
            status: item.state,
            words: item.cnt,
            description: item.desc,
            cover_url: item.img_url.as_deref().map(http::absolutise),
            update_date: item.last_update_time,
            score: 0.0,
        });
    }
    out
}

/// Find every balanced `{...}` object containing `anchor`.
///
/// The hydration payload is not valid standalone JSON, so a brace scan is more
/// reliable than trying to locate and parse the whole structure.
fn extract_objects(html: &str, anchor: &str) -> Vec<String> {
    let mut out = Vec::new();
    let bytes = html.as_bytes();
    let mut from = 0usize;

    while let Some(rel) = html[from..].find(anchor) {
        let at = from + rel;
        from = at + anchor.len();

        // Walk backwards to the opening brace of the enclosing object.
        let Some(start) = html[..at].rfind('{') else {
            continue;
        };
        let mut depth = 0i32;
        let mut in_string = false;
        let mut escaped = false;
        let mut end = None;

        for (i, c) in bytes.iter().enumerate().skip(start) {
            if escaped {
                escaped = false;
                continue;
            }
            match c {
                b'\\' if in_string => escaped = true,
                b'"' => in_string = !in_string,
                b'{' if !in_string => depth += 1,
                b'}' if !in_string => {
                    depth -= 1;
                    if depth == 0 {
                        end = Some(i + 1);
                        break;
                    }
                }
                _ => {}
            }
        }
        if let Some(end) = end {
            if html.is_char_boundary(start) && html.is_char_boundary(end) {
                out.push(html[start..end].to_string());
                from = end;
            }
        }
    }
    out
}

static TAG_BLOCK: Lazy<Regex> = Lazy::new(|| {
    Regex::new(r#"(?is)<div[^>]*class="_searchTags_[^"]*"[^>]*>(.*?)</div>"#).unwrap()
});
static ANCHOR: Lazy<Regex> = Lazy::new(|| Regex::new(r"(?is)<a([^>]*)>(.*?)</a>").unwrap());

/// The site's "相关标签" block — genre tags that are not in the OG data.
///
/// The same class name is reused for a "相关推荐" book list further down the
/// page, so the link target is what actually distinguishes a tag: real tags
/// point at the tag-search path, recommendations point at `/book/<id>/`.
fn parse_smart_tags(html: &str) -> Vec<String> {
    let mut out = Vec::new();
    for block in TAG_BLOCK.captures_iter(html) {
        for a in ANCHOR.captures_iter(&block[1]) {
            if !a[1].contains("/so/") {
                continue;
            }
            let text = strip_markup(&a[2]);
            if !text.is_empty() && text.chars().count() <= 12 && !out.contains(&text) {
                out.push(text);
            }
        }
    }
    out
}

fn strip_markup(s: &str) -> String {
    static TAGS: Lazy<Regex> = Lazy::new(|| Regex::new(r"(?s)<[^>]*>").unwrap());
    let text = TAGS.replace_all(s, "");
    let text = text
        .replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&nbsp;", " ");
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recognises_book_urls() {
        let q = Qidian;
        for url in [
            "https://www.qidian.com/book/1209977/",
            "https://m.qidian.com/book/1209977/",
            "https://book.qidian.com/info/1209977/",
            "https://m.qidian.com/chapter/1209977/23183869/",
            "//m.qidian.com/book/1209977/catalog/",
        ] {
            assert_eq!(q.id_from_url(url).as_deref(), Some("1209977"), "url: {url}");
        }
        assert_eq!(q.id_from_url("https://example.com/book/1/"), None);
    }

    #[test]
    fn extracts_balanced_objects() {
        let html = r#"junk{"a":1,"bAuth":"甲","nested":{"x":"}"},"b":2}tail"#;
        let objs = extract_objects(html, "\"bAuth\"");
        assert_eq!(objs.len(), 1);
        let v: serde_json::Value = serde_json::from_str(&objs[0]).unwrap();
        assert_eq!(v["bAuth"], "甲");
        assert_eq!(v["b"], 2);
    }

    const SEARCH: &str = r#"<div class="y-list__item"><a href="//m.qidian.com/chapter/1209977/0/" data-bid="1209977">x</a></div>
    <script>window.__data={"books":[{"subCateId":73,"bName":"斗破苍穹","subCateName":"异世大陆","cat":"玄幻","state":"完结","cnt":"533.23万字","bAuth":"天蚕土豆","bid":1209977,"desc":"这里是属于斗气的世界。斗破苍穹年番动画正在腾讯视频播出。","imgUrl":"//bookcover.yuewen.com/qdbimg/349573/1209977/180","lastUpdateTime":"2018-09-19"},
    {"bName":"斗破苍穹之无上之境","bAuth":"某作者","state":"连载中","cnt":"12.3万字","bAuth2":0,"bid":9999999,"desc":"同人作品。"}]}</script>"#;

    #[test]
    fn parses_search_results() {
        let c = parse_search(SEARCH);
        assert_eq!(c.len(), 2);
        assert_eq!(c[0].id, "1209977");
        assert_eq!(c[0].title, "斗破苍穹");
        assert_eq!(c[0].author.as_deref(), Some("天蚕土豆"));
        assert_eq!(c[0].sub_category.as_deref(), Some("异世大陆"));
        assert_eq!(c[0].status.as_deref(), Some("完结"));
        assert_eq!(c[0].word_count(), Some(5_332_300));
        assert_eq!(
            c[0].cover_url.as_deref(),
            Some("https://bookcover.yuewen.com/qdbimg/349573/1209977/180")
        );
    }
}
