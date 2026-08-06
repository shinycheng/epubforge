//! Metadata inference.
//!
//! A TXT file carries its metadata in two places only: the filename, and a
//! header block that scrapers leave at the top. Both are messy, so each field
//! records where it came from and the report shows the user what was guessed.

use std::path::Path;

use once_cell::sync::Lazy;
use regex::Regex;

use crate::book::Metadata;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    Filename,
    Content,
    Config,
    Cli,
    Default,
}

impl Source {
    pub fn label(self) -> &'static str {
        match self {
            Source::Filename => "文件名",
            Source::Content => "正文头部",
            Source::Config => "配置文件",
            Source::Cli => "命令行",
            Source::Default => "默认值",
        }
    }
}

#[derive(Debug, Default)]
pub struct MetaReport {
    pub title: Option<Source>,
    pub author: Option<Source>,
    pub language: Option<Source>,
    pub description: Option<Source>,
    /// Number of leading lines that were a metadata header rather than prose.
    /// The caller drops them so they do not end up as a bogus first chapter.
    pub header_lines: usize,
    pub notes: Vec<String>,
}

/// Decorations that scrapers and forum uploaders bolt onto filenames.
static FILENAME_NOISE: Lazy<Regex> = Lazy::new(|| {
    Regex::new(
        r"(?ix)
        [\(（\[【]?\s*
        (校对版?|精校版?|精校|校正|全本|完本|完结|完結|已完结|已完結|连载|連載
        |未删减|未刪減|无错版|無錯版|无删节|無刪節|修订版|修訂版|典藏版|出版版|实体版|實體版
        |简体|簡體|繁体|繁體|新版|终结版|終結版
        |txt|下载|下載|电子书|電子書|全集|合集|精排|排版
        |v\d+(\.\d+)*)
        \s*[\)）\]】]?
        ",
    )
    .expect("valid filename noise regex")
});

static UPDATED_TO: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"(?i)[\(（\[【]?\s*更新至[^\)）\]】]*[\)）\]】]?").unwrap());

/// `《书名》作者` — the most reliable form, so it is tried first.
static FN_BOOK_AUTHOR: Lazy<Regex> = Lazy::new(|| {
    Regex::new(r"^\s*《\s*(?P<title>[^》]+?)\s*》\s*(?:作者[:：]?)?\s*(?P<author>.*?)\s*$").unwrap()
});
/// `[作者]书名` / `【作者】书名`
static FN_BRACKET_AUTHOR: Lazy<Regex> = Lazy::new(|| {
    Regex::new(r"^\s*[\[【（(]\s*(?P<author>[^\]】）)]{1,20})\s*[\]】）)]\s*(?P<title>.+?)\s*$")
        .unwrap()
});
/// `书名（作者）`
static FN_TITLE_PAREN: Lazy<Regex> = Lazy::new(|| {
    Regex::new(
        r"^\s*(?P<title>.+?)\s*[（(]\s*(?:作者[:：]?)?\s*(?P<author>[^）)]{1,20})\s*[）)]\s*$",
    )
    .unwrap()
});
/// `书名 by 作者` / `书名 - 作者` / `书名_作者`
static FN_SEPARATED: Lazy<Regex> = Lazy::new(|| {
    Regex::new(r"^\s*(?P<title>.+?)\s*(?:\s+by\s+|\s*[-—_]\s*|\s+作者[:：]\s*)(?P<author>[^-—_]{1,20})\s*$").unwrap()
});

/// Header lines like `书名：xxx` that scrapers prepend to the text.
static KV_TITLE: Lazy<Regex> = Lazy::new(|| {
    Regex::new(r"^\s*(?:书名|書名|小说名|小說名|书籍名称|标题|標題|Title)\s*[:：]\s*(?P<v>.+?)\s*$")
        .unwrap()
});
static KV_AUTHOR: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"^\s*(?:作者|著者|作\s*者|Author)\s*[:：]\s*(?P<v>.+?)\s*$").unwrap());
static KV_TAGS: Lazy<Regex> = Lazy::new(|| {
    Regex::new(r"^\s*(?:分类|分類|标签|標籤|类别|類別|Tags?)\s*[:：]\s*(?P<v>.+?)\s*$").unwrap()
});
static KV_DESC_HEAD: Lazy<Regex> = Lazy::new(|| {
    Regex::new(r"^\s*(?:内容简介|內容簡介|内容介绍|內容介紹|简介|簡介|梗概|文案|Description)\s*[:：]?\s*(?P<v>.*?)\s*$").unwrap()
});
static TITLE_IN_BRACKETS: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"^\s*《\s*(?P<v>[^》]+?)\s*》\s*$").unwrap());

/// Infer metadata from the filename and the head of the text.
pub fn infer(path: &Path, text: &str) -> (Metadata, MetaReport) {
    let mut report = MetaReport::default();
    let mut meta = Metadata::default();

    // --- filename ---------------------------------------------------------
    let stem = path
        .file_stem()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_default();
    let cleaned = clean_filename(&stem);
    if let Some((title, author)) = parse_filename(&cleaned) {
        if !title.is_empty() {
            meta.title = Some(title);
            report.title = Some(Source::Filename);
        }
        if let Some(a) = author.filter(|a| !a.is_empty()) {
            meta.author = Some(a);
            report.author = Some(Source::Filename);
        }
    } else if !cleaned.is_empty() {
        meta.title = Some(cleaned);
        report.title = Some(Source::Filename);
    }

    // --- header block -----------------------------------------------------
    let head: Vec<&str> = text.lines().take(40).collect();
    let mut desc_lines: Vec<String> = Vec::new();
    let mut collecting_desc = false;
    let mut last_consumed: Option<usize> = None;

    for (i, line) in head.iter().enumerate() {
        let t = line.trim();

        if let Some(c) = KV_TITLE.captures(t) {
            meta.title = Some(strip_book_marks(&c["v"]));
            report.title = Some(Source::Content);
            collecting_desc = false;
            last_consumed = Some(i);
            continue;
        }
        if let Some(c) = KV_AUTHOR.captures(t) {
            meta.author = Some(c["v"].trim().to_string());
            report.author = Some(Source::Content);
            collecting_desc = false;
            last_consumed = Some(i);
            continue;
        }
        if let Some(c) = KV_TAGS.captures(t) {
            meta.subjects = c["v"]
                .split(['、', ',', '，', '/', ' ', '|'])
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .take(12)
                .collect();
            collecting_desc = false;
            last_consumed = Some(i);
            continue;
        }
        if let Some(c) = KV_DESC_HEAD.captures(t) {
            let first = c["v"].trim();
            if !first.is_empty() {
                desc_lines.push(first.to_string());
            }
            collecting_desc = true;
            last_consumed = Some(i);
            continue;
        }
        // The very first line is often just 《书名》 with no key.
        if i == 0 && meta.title.is_none() {
            if let Some(c) = TITLE_IN_BRACKETS.captures(t) {
                meta.title = Some(c["v"].trim().to_string());
                report.title = Some(Source::Content);
                last_consumed = Some(i);
                continue;
            }
        }
        if collecting_desc {
            if t.is_empty() {
                if !desc_lines.is_empty() {
                    collecting_desc = false;
                }
            } else if desc_lines.len() < 8 {
                desc_lines.push(t.to_string());
                last_consumed = Some(i);
            }
        }
    }

    // Only treat the head as a header block if a real key/value line appeared;
    // otherwise a novel that opens with 《书名》 as its first line would lose it.
    report.header_lines = last_consumed.map(|i| i + 1).unwrap_or(0);

    if !desc_lines.is_empty() {
        meta.description = Some(desc_lines.join("\n"));
        report.description = Some(Source::Content);
    }

    // --- language ---------------------------------------------------------
    let lang = detect_language(text);
    meta.language = Some(lang.to_string());
    report.language = Some(Source::Content);

    // Gaps are *not* reported here: a later stage (config, CLI flags, or an
    // online lookup) may still fill them in, and a warning written now would be
    // stale by the time it is printed. `report.title`/`report.author` already
    // record whether inference succeeded, so the reporter decides.

    (meta, report)
}

fn clean_filename(stem: &str) -> String {
    let s = UPDATED_TO.replace_all(stem, " ");
    let s = FILENAME_NOISE.replace_all(&s, " ");
    let s = s.replace(['_'], " ");
    let s: String = s.split_whitespace().collect::<Vec<_>>().join(" ");
    s.trim_matches(|c: char| c == '-' || c == '—' || c.is_whitespace())
        .to_string()
}

fn parse_filename(name: &str) -> Option<(String, Option<String>)> {
    if let Some(c) = FN_BOOK_AUTHOR.captures(name) {
        let author = c["author"].trim();
        return Some((
            c["title"].trim().to_string(),
            if author.is_empty() {
                None
            } else {
                Some(author.to_string())
            },
        ));
    }
    if let Some(c) = FN_BRACKET_AUTHOR.captures(name) {
        return Some((
            c["title"].trim().to_string(),
            Some(c["author"].trim().to_string()),
        ));
    }
    if let Some(c) = FN_TITLE_PAREN.captures(name) {
        return Some((
            c["title"].trim().to_string(),
            Some(c["author"].trim().to_string()),
        ));
    }
    if let Some(c) = FN_SEPARATED.captures(name) {
        let title = c["title"].trim();
        let author = c["author"].trim();
        // Guard against splitting a title that simply contains a dash.
        if !title.is_empty() && !author.is_empty() && author.chars().count() <= 16 {
            return Some((title.to_string(), Some(author.to_string())));
        }
    }
    None
}

fn strip_book_marks(s: &str) -> String {
    s.trim()
        .trim_matches(|c| c == '《' || c == '》')
        .trim()
        .to_string()
}

/// Characters that exist in only one of the two scripts. Enough to classify a
/// whole novel with high confidence.
const TRAD_ONLY: &str = "們這個說對來時會學國開關發電語體灣舊聽點寫實現覺親愛麗龍鳳雞魚馬鳥車專門問聞間陽陰陳鄭劉張楊趙錢孫萬東樂與為無氣長讀書寫話語誰隨邊過還";
const SIMP_ONLY: &str = "们这个说对来时会学国开关发电语体湾旧听点写实现觉亲爱丽龙凤鸡鱼马鸟车专门问闻间阳阴陈郑刘张杨赵钱孙万东乐与为无气长读话谁随边过还";

/// Pick a BCP-47 tag. This is not cosmetic: readers use `zh-Hans` vs `zh-Hant`
/// to choose line-breaking rules and punctuation positioning.
pub fn detect_language(text: &str) -> &'static str {
    let sample: String = text.chars().take(20_000).collect();
    let trad = sample.chars().filter(|c| TRAD_ONLY.contains(*c)).count();
    let simp = sample.chars().filter(|c| SIMP_ONLY.contains(*c)).count();
    let cjk = crate::util::cjk_count(&sample);
    let latin = sample.chars().filter(|c| c.is_ascii_alphabetic()).count();

    if cjk * 4 < latin {
        return "en";
    }
    if trad > simp * 2 && trad > 5 {
        "zh-Hant"
    } else {
        "zh-Hans"
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn infer_name(name: &str) -> (Option<String>, Option<String>) {
        let (m, _) = infer(&PathBuf::from(name), "正文内容。\n");
        (m.title, m.author)
    }

    #[test]
    fn book_marks_form() {
        let (t, a) = infer_name("《剑来》烽火戏诸侯.txt");
        assert_eq!(t.as_deref(), Some("剑来"));
        assert_eq!(a.as_deref(), Some("烽火戏诸侯"));
    }

    #[test]
    fn bracket_author_form() {
        let (t, a) = infer_name("【爱潜水的乌贼】诡秘之主.txt");
        assert_eq!(t.as_deref(), Some("诡秘之主"));
        assert_eq!(a.as_deref(), Some("爱潜水的乌贼"));
    }

    #[test]
    fn separated_form() {
        let (t, a) = infer_name("三体 - 刘慈欣.txt");
        assert_eq!(t.as_deref(), Some("三体"));
        assert_eq!(a.as_deref(), Some("刘慈欣"));
    }

    #[test]
    fn strips_upload_noise() {
        let (t, a) = infer_name("《活着》余华(校对版全本)【完结】.txt");
        assert_eq!(t.as_deref(), Some("活着"));
        assert_eq!(a.as_deref(), Some("余华"));
    }

    #[test]
    fn header_block_beats_filename() {
        let text = "书名：真正的书名\n作者：真正的作者\n简介：这是一本书。\n\n第一章\n";
        let (m, report) = infer(&PathBuf::from("乱七八糟的文件名.txt"), text);
        assert_eq!(m.title.as_deref(), Some("真正的书名"));
        assert_eq!(m.author.as_deref(), Some("真正的作者"));
        assert_eq!(m.description.as_deref(), Some("这是一本书。"));
        assert_eq!(report.title, Some(Source::Content));
    }

    #[test]
    fn tags_are_split() {
        let text = "分类：玄幻、修真，热血\n";
        let (m, _) = infer(&PathBuf::from("x.txt"), text);
        assert_eq!(m.subjects, vec!["玄幻", "修真", "热血"]);
    }

    #[test]
    fn language_detection() {
        assert_eq!(detect_language("他们这个国家的时间开关"), "zh-Hans");
        assert_eq!(detect_language("他們這個國家的時間開關"), "zh-Hant");
        assert_eq!(detect_language("He stood on the summit and watched."), "en");
    }
}
