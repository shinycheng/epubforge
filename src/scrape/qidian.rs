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
use super::{og, Candidate, OfficialChapter, Provider, Scraped};
use crate::util::parse_ordinal;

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
        if let Some(d) = scraped.description.take() {
            scraped.description = Some(clean_description(&d));
        }

        // The catalogue is a separate, much larger document. Failing to read it
        // must not lose the metadata we already have.
        let catalog_url = format!("{HOST}/book/{id}/catalog/");
        match http::get(&catalog_url) {
            Ok(cat) => {
                scraped.chapters = parse_catalog(&cat, scraped.title.as_deref().unwrap_or(""))
            }
            Err(_) => scraped.chapters = Vec::new(),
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
            description: item.desc.map(|d| clean_description(&d)),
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

static VOLUME_SPLIT: Lazy<Regex> = Lazy::new(|| {
    Regex::new(r#"(?is)<div[^>]*class="_chapterBar_[^"]*"[^>]*>(.*?)</div>"#).unwrap()
});
static CHAPTER_LINK: Lazy<Regex> = Lazy::new(|| {
    Regex::new(r#"(?is)<a[^>]*class="_chapterItem_[^"]*"[^>]*?title="([^"]*)""#).unwrap()
});

/// Parse the catalogue page into an ordered chapter list with volume labels.
pub fn parse_catalog(html: &str, book_title: &str) -> Vec<OfficialChapter> {
    let mut out = Vec::new();

    // Slice the document at each volume heading; everything until the next
    // heading belongs to that volume.
    let marks: Vec<(usize, String)> = VOLUME_SPLIT
        .captures_iter(html)
        .map(|c| {
            let m = c.get(0).expect("whole match");
            (m.end(), strip_markup(&c[1]))
        })
        .collect();

    let sections: Vec<(Option<String>, &str)> = if marks.is_empty() {
        vec![(None, html)]
    } else {
        marks
            .iter()
            .enumerate()
            .map(|(i, (start, name))| {
                let end = marks.get(i + 1).map(|(s, _)| *s).unwrap_or(html.len());
                let end = end.min(html.len());
                (Some(name.clone()), &html[*start..end])
            })
            .collect()
    };

    for (volume, body) in sections {
        for c in CHAPTER_LINK.captures_iter(body) {
            let title = clean_chapter_title(&c[1], book_title);
            if title.is_empty() {
                continue;
            }
            out.push(OfficialChapter {
                volume: volume.clone(),
                number: leading_ordinal(&title),
                title,
            });
        }
    }
    out
}

/// `斗破苍穹 第一章 陨落的天才在线阅读` → `第一章 陨落的天才`
fn clean_chapter_title(raw: &str, book_title: &str) -> String {
    let mut t = strip_markup(raw);
    for suffix in ["在线阅读", "免费阅读", "最新章节"] {
        if let Some(s) = t.strip_suffix(suffix) {
            t = s.trim().to_string();
        }
    }
    if !book_title.is_empty() {
        if let Some(s) = t.strip_prefix(book_title) {
            t = s.trim().to_string();
        }
    }
    t
}

/// Ordinal from a `第 N 章/节/回/话` prefix, if present.
pub fn leading_ordinal(title: &str) -> Option<u64> {
    static RE: Lazy<Regex> = Lazy::new(|| {
        Regex::new(r"^\s*第\s*([零〇○一二三四五六七八九十百千万两廿卅0-9０-９]{1,12})\s*[章節节回话話集幕]")
            .expect("valid ordinal regex")
    });
    RE.captures(title).and_then(|c| parse_ordinal(&c[1]))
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

/// Trim marketing copy that sites append to the blurb.
///
/// Publishers routinely tack "动画每周日播出 / 盲盒上市 / 点击订阅" onto the
/// end of `og:description`; that is advertising, not a synopsis.
fn clean_description(desc: &str) -> String {
    static PROMO: Lazy<Regex> = Lazy::new(|| {
        Regex::new(
            r"(动画|番剧|电视剧|影视|漫画版|手游|页游|盲盒|周边|上市|抢先看|正在.{0,6}播出|腾讯视频|优酷|爱奇艺|芒果TV|点击(订阅|收藏)|微信(公众号|搜索)|关注公众号|独家(首发|签约))",
        )
        .expect("valid promo regex")
    });

    // Split into sentences and drop trailing ones that are pure promotion.
    let mut parts: Vec<&str> = Vec::new();
    let mut start = 0usize;
    let bytes = desc.char_indices().collect::<Vec<_>>();
    for (i, (idx, ch)) in bytes.iter().enumerate() {
        if matches!(ch, '。' | '！' | '？' | '!' | '?') {
            let end = bytes.get(i + 1).map(|(j, _)| *j).unwrap_or(desc.len());
            parts.push(&desc[start..end]);
            start = end;
        } else if *ch == '…' && desc[*idx..].starts_with("……") {
            let end = idx + '…'.len_utf8() * 2;
            parts.push(&desc[start..end]);
            start = end;
        }
    }
    if start < desc.len() {
        parts.push(&desc[start..]);
    }

    while let Some(last) = parts.last() {
        if PROMO.is_match(last) {
            parts.pop();
        } else {
            break;
        }
    }

    let cleaned = parts.join("");
    let cleaned = cleaned.trim().trim_end_matches('…').trim().to_string();
    if cleaned.chars().count() < 10 {
        // Over-trimmed — the blurb was mostly promotion. Keep the original.
        desc.trim().to_string()
    } else {
        cleaned
    }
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

    #[test]
    fn search_result_description_loses_the_advert() {
        let c = parse_search(SEARCH);
        assert_eq!(c[0].description.as_deref(), Some("这里是属于斗气的世界。"));
    }

    const CATALOG: &str = r#"
    <div class="y-list__item" data-index="0"><div class="_chapterBar_1x6xn_498">作品相关</div>
      <div class="_chapterItemWrapper_1x6xn_1278">
        <a class="_chapterItem_1x6xn_579 auto-tr" href="//m.qidian.com/chapter/1209977/1/" title="斗破苍穹 上架感言在线阅读">x</a>
        <a class="_chapterItem_1x6xn_579 auto-tr" href="//m.qidian.com/chapter/1209977/2/" title="斗破苍穹 封推感言在线阅读">x</a>
      </div></div>
    <div class="y-list__item" data-index="1"><div class="_chapterBar_1x6xn_498">正文</div>
      <div class="_chapterItemWrapperExpand_1x6xn_1281">
        <a class="_chapterItem_1x6xn_579 auto-tr" href="//m.qidian.com/chapter/1209977/3/" title="斗破苍穹 第一章 陨落的天才在线阅读">x</a>
        <a class="_chapterItem_1x6xn_579 auto-tr" href="//m.qidian.com/chapter/1209977/4/" title="斗破苍穹 第二章 斗气大陆在线阅读">x</a>
      </div></div>
    <div class="y-list__item" data-index="2"><div class="_chapterBar_1x6xn_498">新世界</div>
      <div class="_chapterItemWrapperExpand_1x6xn_1281">
        <a class="_chapterItem_1x6xn_579 auto-tr" href="//m.qidian.com/chapter/1209977/5/" title="斗破苍穹 第一章 五帝破空在线阅读">x</a>
      </div></div>"#;

    #[test]
    fn parses_catalog_with_volumes_and_ordinals() {
        let c = parse_catalog(CATALOG, "斗破苍穹");
        assert_eq!(c.len(), 5);
        assert_eq!(c[0].volume.as_deref(), Some("作品相关"));
        assert_eq!(c[0].title, "上架感言");
        assert_eq!(c[0].number, None, "感言 carries no ordinal");
        assert_eq!(c[2].volume.as_deref(), Some("正文"));
        assert_eq!(c[2].title, "第一章 陨落的天才");
        assert_eq!(c[2].number, Some(1));
        assert_eq!(c[3].number, Some(2));
        // 新世界 restarts numbering — the aligner must cope with the collision.
        assert_eq!(c[4].volume.as_deref(), Some("新世界"));
        assert_eq!(c[4].number, Some(1));
    }

    #[test]
    fn strips_the_book_name_prefix_from_chapter_titles() {
        assert_eq!(
            clean_chapter_title("斗破苍穹 第三章 客人在线阅读", "斗破苍穹"),
            "第三章 客人"
        );
    }

    #[test]
    fn smart_tags_are_read_from_the_tag_block() {
        let html = r#"<div class="_searchTags_1x2zu_2196"><a href="//m.qidian.com/so/热血.html" class="_btnLineGray_x">热血</a><a href="/so/爽文.html">爽文</a></div>"#;
        assert_eq!(parse_smart_tags(html), vec!["热血", "爽文"]);
    }

    /// The live page reuses the tag class for a recommendation carousel; those
    /// anchors point at books, not at the tag search, and must be ignored.
    #[test]
    fn recommended_books_are_not_mistaken_for_tags() {
        let html = r#"
        <div class="_searchTags_1x2zu_1"><a href="javascript:"></a></div>
        <div class="_searchTags_1x2zu_2196"><a href="//m.qidian.com/so/热血.html">热血</a></div>
        <div class="_searchTags_1x2zu_3"><a href="//m.qidian.com/book/1025742471/">我欠女尊系统十个亿小说</a><a href="//m.qidian.com/book/2517792/">斗罗大陆II绝世唐门最新章节</a></div>"#;
        assert_eq!(parse_smart_tags(html), vec!["热血"]);
    }

    #[test]
    fn description_cleaner_keeps_real_synopsis() {
        let d = "这里是属于斗气的世界，没有花俏艳丽的魔法！新书等级制度：斗者，斗师。……斗破苍穹年番动画，每周日10:00正在腾讯视频火热播出！斗破官方首套盲盒上市！";
        let out = clean_description(d);
        assert!(out.contains("斗气的世界"));
        assert!(out.contains("斗者，斗师"));
        assert!(!out.contains("腾讯视频"));
        assert!(!out.contains("盲盒"));
    }

    #[test]
    fn description_cleaner_does_not_empty_an_all_promo_blurb() {
        let d = "关注公众号领取福利！";
        assert_eq!(clean_description(d), d);
    }

    #[test]
    fn ordinal_extraction() {
        assert_eq!(leading_ordinal("第一章 陨落的天才"), Some(1));
        assert_eq!(leading_ordinal("第一千六百二十三章 结束"), Some(1623));
        assert_eq!(leading_ordinal("第两百章 青莲地心火"), Some(200));
        assert_eq!(leading_ordinal("上架感言"), None);
        assert_eq!(
            leading_ordinal("第八十七 下杀手"),
            None,
            "missing 章 marker"
        );
    }
}
