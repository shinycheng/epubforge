//! Text cleaning: everything that has to happen before structure can be found.
//!
//! Real-world novel TXT files carry four kinds of damage, and each needs a
//! different fix:
//!
//! 1. **Hard wrapping** — the text was folded at a fixed column, so paragraphs
//!    are split across many lines. Detected statistically, then re-joined.
//! 2. **Advertising** — site watermarks, download URLs, 求推荐票, QQ groups.
//!    Caught by a pattern library *and* by frequency (anything short that
//!    repeats once per chapter is not prose).
//! 3. **Punctuation drift** — `...` for `……`, `--` for `——`, doubled indents.
//! 4. **Whitespace noise** — full-width indents that fight the stylesheet,
//!    zero-width characters, runs of blank lines.

use once_cell::sync::Lazy;
use regex::Regex;

use crate::config::{CleanConfig, Variant};
use crate::util::{ends_sentence, str_width};

/// Cheap heading sniffer used *during* cleaning, so headings never get glued
/// into a preceding paragraph. The real detection happens in [`crate::detect`].
static HEADING_HINT: Lazy<Regex> = Lazy::new(|| {
    Regex::new(
        r"(?x)
        ^[\s　]*
        (
            第[零〇一二三四五六七八九十百千万两廿卅0-9０-９]{1,12}[章節节回话話集幕折卷部篇季]
          | (?i:chapter|part|volume)\s*[0-9IVXLCDM]
          | (楔子|序章|序言|序幕|前言|引子|引言|尾声|尾聲|终章|終章|后记|後記|番外|外传|外傳)
        )
        ",
    )
    .expect("valid heading hint regex")
});

static SEPARATOR_LINE: Lazy<Regex> = Lazy::new(|| {
    Regex::new(r"^[\s　]*([*＊※·・\-—–=＝~～_〜]|\s){3,}[\s　]*$").expect("valid separator regex")
});

/// Patterns specific enough to identify advertising in a line of any length:
/// URLs, site watermarks, and fully-anchored release-group credits.
const STRONG_AD_PATTERNS: &[&str] = &[
    // URLs and bare domains
    r"(?i)https?://|www\.[a-z0-9-]+\.|[a-z0-9-]+\.(com|net|org|cc|la|info|xyz|top|vip|club)(/|\b)",
    // Site self-promotion
    r"最新章节|最新更新|更新最快|全文阅读|免费阅读|无弹窗|無彈窗|txt下载|电子书下载|全本下载",
    r"请记住本站|記住本站|收藏本站|请收藏|請收藏|本站域名|域名(发布|發佈)|访问下载|訪問下載",
    r"手机(用户|阅读|閱讀|版)|移动版|掌上阅读|掌上閱讀|(手机|手機)看",
    // Anchored on 本书由, which prose never opens with. There is deliberately
    // no rule for bare 「整理：」/「制作：」 credit lines: 整理, 校对 and 制作 are
    // ordinary verbs — in a 修仙 novel 制作 appears on nearly every page — and
    // any pattern loose enough to catch the credits also deletes the story.
    r"本(书|書)由.{0,20}(整理|制作|製作|提供|发布|發佈)",
    r"书友群|書友群|QQ\s*群|Q\s*群|微信(公众号|公眾號)|公众号|公眾號|扫描二维码|掃描二維碼|加\s*群",
    // Site names commonly stamped into every chapter
    r"起点中文网|起點中文網|纵横中文网|縱橫中文網|晋江文学城|晉江文學城|飞卢|飛盧|逐浪|17K小说|小说阅读网",
    // Chapter-end stamps
    r"^[\s　]*[（(【\[]\s*本章(完|结|結)\s*[)）】\]]\s*$",
];

/// Patterns that only apply to short lines.
///
/// `求月票` on a line of its own is unmistakably an author's aside. The same
/// words at the start of a hundred-character line mean the aside was glued onto
/// a paragraph in the source — and deleting that line would take the story with
/// it. The bias is deliberate: an author's note surviving into the EPUB is a
/// blemish, deleted prose is data loss.
const WEAK_AD_PATTERNS: &[&str] = &[
    r"^[\s　]*[（(【\[]?\s*(未完待续|未完待續|求(推荐|推薦|收藏|订阅|訂閱|月票|打赏|打賞|票)|推荐票|推薦票|月票)",
];

/// Display columns above which [`WEAK_AD_PATTERNS`] stop applying.
const WEAK_AD_MAX_WIDTH: usize = 50;

static STRONG_ADS: Lazy<Vec<Regex>> = Lazy::new(|| {
    STRONG_AD_PATTERNS
        .iter()
        .map(|p| Regex::new(p).expect("valid builtin ad pattern"))
        .collect()
});

static WEAK_ADS: Lazy<Vec<Regex>> = Lazy::new(|| {
    WEAK_AD_PATTERNS
        .iter()
        .map(|p| Regex::new(p).expect("valid builtin ad pattern"))
        .collect()
});

/// Pattern-based advertising test, shared by the hard-wrap joiner and the
/// stripper. The joiner needs it too: an ad line that gets glued onto the
/// paragraph before it would take that paragraph down with it.
struct AdMatcher {
    extra: Vec<Regex>,
    keep: Vec<Regex>,
}

impl AdMatcher {
    fn new(cfg: &CleanConfig, report: &mut CleanReport) -> Self {
        let compile = |patterns: &[String], label: &str, report: &mut CleanReport| -> Vec<Regex> {
            patterns
                .iter()
                .filter_map(|p| match Regex::new(p) {
                    Ok(r) => Some(r),
                    Err(e) => {
                        report
                            .warnings
                            .push(format!("忽略无效的 {label} 正则 `{p}`: {e}"));
                        None
                    }
                })
                .collect()
        };
        Self {
            extra: compile(&cfg.extra_ad_patterns, "extra_ad_patterns", report),
            keep: compile(&cfg.keep_patterns, "keep_patterns", report),
        }
    }

    fn is_kept(&self, line: &str) -> bool {
        self.keep.iter().any(|r| r.is_match(line))
    }

    fn is_ad(&self, line: &str) -> bool {
        if self.is_kept(line) {
            return false;
        }
        if STRONG_ADS.iter().any(|r| r.is_match(line)) {
            return true;
        }
        // The user asked for their own patterns explicitly, so those are trusted
        // at any length.
        if self.extra.iter().any(|r| r.is_match(line)) {
            return true;
        }
        str_width(line) <= WEAK_AD_MAX_WIDTH && WEAK_ADS.iter().any(|r| r.is_match(line))
    }
}

#[derive(Debug, Clone)]
pub struct AdHit {
    pub sample: String,
    pub count: usize,
    pub reason: AdReason,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AdReason {
    /// Matched the built-in or user pattern library.
    Pattern,
    /// Short line repeated far too often to be prose.
    Frequency,
}

impl AdReason {
    pub fn label(self) -> &'static str {
        match self {
            AdReason::Pattern => "规则匹配",
            AdReason::Frequency => "高频重复",
        }
    }
}

#[derive(Debug, Default)]
pub struct CleanReport {
    /// Whether the source was detected as hard-wrapped.
    pub hard_wrapped: bool,
    /// Median wrap column, when hard wrapping was detected.
    pub wrap_column: Option<usize>,
    /// Number of line breaks removed by re-joining.
    pub joined_lines: usize,
    pub ads: Vec<AdHit>,
    pub removed_lines: usize,
    pub punctuation_fixes: usize,
    pub blank_lines_collapsed: usize,
    pub converted: Option<&'static str>,
    pub warnings: Vec<String>,
}

impl CleanReport {
    pub fn removed_ad_lines(&self) -> usize {
        self.ads.iter().map(|a| a.count).sum()
    }
}

/// Run the full cleaning pipeline.
pub fn clean(text: &str, cfg: &CleanConfig) -> (String, CleanReport) {
    let mut report = CleanReport::default();

    let text = normalize_whitespace(&normalize_newlines(text));

    let matcher = AdMatcher::new(cfg, &mut report);

    let analysis = analyse_wrapping(&text);
    report.hard_wrapped = analysis.hard_wrapped;
    let do_join = cfg.join_hard_wraps.resolve(analysis.hard_wrapped);
    let text = if do_join {
        report.wrap_column = Some(analysis.column);
        join_hard_wraps(&text, analysis.column, &matcher, &mut report)
    } else {
        text
    };

    // The frequency heuristic assumes each line is a whole paragraph. On text
    // that is still folded, mid-sentence fragments repeat too — and deleting
    // those would silently eat the prose — so it is disabled in that case.
    let use_frequency = !(analysis.hard_wrapped && !do_join);
    if !use_frequency && cfg.strip_ads {
        report
            .warnings
            .push("检测到硬折行但未合并，已跳过高频广告识别以免误删正文".into());
    }
    let text = if cfg.strip_ads {
        strip_ads(&text, cfg, &matcher, use_frequency, &mut report)
    } else {
        text
    };

    let text = if cfg.normalize_punctuation {
        normalize_punctuation(&text, &mut report)
    } else {
        text
    };

    let text = collapse_blank_lines(&text, cfg.max_blank_lines, &mut report);

    let text = convert_variant(&text, cfg.convert, &mut report);

    (text, report)
}

/// Normalise CRLF / CR line endings to LF. Exposed because metadata inference
/// runs on the raw decoded text, before the rest of the pipeline.
pub fn normalize_newlines(text: &str) -> String {
    text.replace("\r\n", "\n").replace('\r', "\n")
}

/// Strip characters that only ever cause trouble, and normalise the leading
/// indent away — the stylesheet owns indentation, not the source text.
fn normalize_whitespace(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for line in text.split('\n') {
        let line: String = line
            .chars()
            .filter(|c| !matches!(*c, '\u{200B}'..='\u{200F}' | '\u{FEFF}' | '\u{00AD}'))
            .map(|c| {
                if c == '\u{00A0}' || c == '\u{3000}' || c == '\t' {
                    ' '
                } else {
                    c
                }
            })
            .collect();
        out.push_str(line.trim());
        out.push('\n');
    }
    out
}

struct WrapAnalysis {
    hard_wrapped: bool,
    /// Estimated fold column, when wrapping was detected.
    column: usize,
}

fn percentile(sorted: &[usize], p: f32) -> usize {
    if sorted.is_empty() {
        return 0;
    }
    let idx = (((sorted.len() - 1) as f32) * p).round() as usize;
    sorted[idx.min(sorted.len() - 1)]
}

/// Decide whether the file was folded at a fixed column.
///
/// An earlier version used the coefficient of variation of line widths, but
/// that is far too brittle: a real chapter also contains a scene separator, a
/// site watermark and a short 求推荐票 line, and those few outliers push the
/// variance right across any threshold you pick.
///
/// The robust signal is not spread but *concentration at a ceiling*. A folding
/// tool never exceeds its column, so wrapped text shows:
///
/// * a large share of lines packed just under the estimated column, and
/// * almost nothing above it, and
/// * most lines not ending on sentence-terminating punctuation.
///
/// Naturally paragraphed prose fails all three — its widths are spread out, and
/// paragraphs end on 。 or ”.
fn analyse_wrapping(text: &str) -> WrapAnalysis {
    let widths: Vec<usize> = text
        .lines()
        .filter(|l| !l.trim().is_empty() && !HEADING_HINT.is_match(l))
        .map(str_width)
        .collect();

    if widths.len() < 30 {
        return WrapAnalysis {
            hard_wrapped: false,
            column: 0,
        };
    }

    let mut sorted = widths.clone();
    sorted.sort_unstable();
    // The 95th percentile approximates the fold column while ignoring the odd
    // over-long line that slipped past the folder.
    let column = percentile(&sorted, 0.95);
    if !(20..=120).contains(&column) {
        return WrapAnalysis {
            hard_wrapped: false,
            column,
        };
    }

    let n = widths.len() as f32;
    let lo = column as f32 * 0.88;
    let hi = column as f32 * 1.02;
    let in_band = widths
        .iter()
        .filter(|w| (**w as f32) >= lo && (**w as f32) <= hi)
        .count() as f32
        / n;
    let overflow = widths
        .iter()
        .filter(|w| (**w as f32) > column as f32 * 1.10)
        .count() as f32
        / n;

    let non_terminal = text
        .lines()
        .filter(|l| !l.trim().is_empty() && !HEADING_HINT.is_match(l))
        .filter(|l| !ends_sentence(l.trim()))
        .count() as f32
        / n;

    let hard_wrapped = in_band > 0.35 && overflow < 0.05 && non_terminal > 0.35;
    WrapAnalysis {
        hard_wrapped,
        column,
    }
}

fn join_hard_wraps(
    text: &str,
    column: usize,
    matcher: &AdMatcher,
    report: &mut CleanReport,
) -> String {
    let short_of_column = (column as f32 * 0.85) as usize;
    let mut out = String::with_capacity(text.len());
    let mut para = String::new();

    let flush = |para: &mut String, out: &mut String| {
        if !para.is_empty() {
            out.push_str(para.trim());
            out.push('\n');
            para.clear();
        }
    };

    for line in text.split('\n') {
        let trimmed = line.trim();

        if trimmed.is_empty() {
            flush(&mut para, &mut out);
            out.push('\n');
            continue;
        }
        // Headings, separators and advertising are never continuations, and
        // never absorb what follows them.
        if HEADING_HINT.is_match(trimmed)
            || SEPARATOR_LINE.is_match(trimmed)
            || matcher.is_ad(trimmed)
        {
            flush(&mut para, &mut out);
            out.push_str(trimmed);
            out.push('\n');
            continue;
        }

        if !para.is_empty() {
            report.joined_lines += 1;
            let prev = para.chars().last().unwrap_or(' ');
            let next = trimmed.chars().next().unwrap_or(' ');
            // CJK never takes a space at the seam. Latin words do, because a
            // folder that breaks between words leaves no space behind. Digits
            // never do: these folders break at an exact column, so "编号92"
            // really can arrive as "编号9" + "2", and spacing it would corrupt
            // the number.
            let digit_seam = prev.is_ascii_digit() || next.is_ascii_digit();
            if prev.is_ascii_alphabetic() && next.is_ascii_alphanumeric() && !digit_seam {
                para.push(' ');
            }
        }
        para.push_str(trimmed);

        // A line that stops short of the wrap column is the end of a paragraph.
        if str_width(trimmed) < short_of_column {
            flush(&mut para, &mut out);
        }
    }
    flush(&mut para, &mut out);
    out
}

fn strip_ads(
    text: &str,
    cfg: &CleanConfig,
    matcher: &AdMatcher,
    use_frequency: bool,
    report: &mut CleanReport,
) -> String {
    // Frequency pass: a short line that recurs about once per chapter is a
    // watermark, no matter what it says.
    let chapter_estimate = text
        .lines()
        .filter(|l| HEADING_HINT.is_match(l))
        .count()
        .max(1);
    let threshold = ((chapter_estimate as f32 * cfg.ad_frequency_threshold) as usize).max(3);

    let mut counts: std::collections::HashMap<&str, usize> = std::collections::HashMap::new();
    if use_frequency {
        for line in text.lines() {
            let t = line.trim();
            if t.is_empty() || str_width(t) > 40 || !is_frequency_candidate(t) {
                continue;
            }
            *counts.entry(t).or_default() += 1;
        }
    }
    let frequent: std::collections::HashSet<&str> = counts
        .iter()
        .filter(|(_, n)| **n >= threshold)
        .map(|(l, _)| *l)
        .collect();

    let mut hits: std::collections::HashMap<String, AdHit> = std::collections::HashMap::new();
    let mut out = String::with_capacity(text.len());

    for line in text.split('\n') {
        let t = line.trim();
        if t.is_empty() {
            out.push('\n');
            continue;
        }
        if matcher.is_kept(t) {
            out.push_str(line);
            out.push('\n');
            continue;
        }

        let reason = if matcher.is_ad(t) {
            Some(AdReason::Pattern)
        } else if frequent.contains(t) {
            Some(AdReason::Frequency)
        } else {
            None
        };

        match reason {
            Some(reason) => {
                let entry = hits.entry(t.to_string()).or_insert_with(|| AdHit {
                    sample: t.chars().take(60).collect(),
                    count: 0,
                    reason,
                });
                entry.count += 1;
                report.removed_lines += 1;
            }
            None => {
                out.push_str(line);
                out.push('\n');
            }
        }
    }

    let mut ads: Vec<AdHit> = hits.into_values().collect();
    ads.sort_by_key(|a| std::cmp::Reverse(a.count));
    report.ads = ads;
    out
}

/// Exclude things that repeat legitimately: dialogue, pure punctuation,
/// separators, and headings.
fn is_frequency_candidate(line: &str) -> bool {
    if SEPARATOR_LINE.is_match(line) || HEADING_HINT.is_match(line) {
        return false;
    }
    let first = line.chars().next().unwrap_or(' ');
    if matches!(first, '“' | '"' | '「' | '『' | '‘' | '（' | '(') {
        return false;
    }
    // Needs at least a couple of non-punctuation characters to be a watermark.
    line.chars().filter(|c| c.is_alphanumeric()).count() >= 2
}

fn normalize_punctuation(text: &str, report: &mut CleanReport) -> String {
    static DOTS: Lazy<Regex> = Lazy::new(|| Regex::new(r"(\.{3,}|。{3,}|·{3,}|．{3,})").unwrap());
    static ELLIPSIS_RUN: Lazy<Regex> = Lazy::new(|| Regex::new(r"…{3,}").unwrap());
    static DASHES: Lazy<Regex> =
        Lazy::new(|| Regex::new(r"(-{2,}|－{2,}|—{3,}|─{2,}|_{3,})").unwrap());
    static SPACES: Lazy<Regex> = Lazy::new(|| Regex::new(r"[ ]{2,}").unwrap());

    let before = text.len();

    let text = DOTS.replace_all(text, "……").into_owned();
    // Normalise odd runs of … to clean pairs (…… is one Chinese ellipsis).
    let text = ELLIPSIS_RUN
        .replace_all(&text, |c: &regex::Captures| {
            let n = c[0].chars().count();
            "…".repeat(if n.is_multiple_of(2) { n } else { n + 1 })
        })
        .into_owned();
    let text = DASHES.replace_all(&text, "——").into_owned();
    let text = SPACES.replace_all(&text, " ").into_owned();

    // Rough proxy: how much the text changed length. Good enough for a report.
    report.punctuation_fixes = before.abs_diff(text.len());
    text
}

fn collapse_blank_lines(text: &str, max_blank: usize, report: &mut CleanReport) -> String {
    let mut out = String::with_capacity(text.len());
    let mut blanks = 0usize;
    for line in text.split('\n') {
        if line.trim().is_empty() {
            blanks += 1;
            if blanks <= max_blank {
                out.push('\n');
            } else {
                report.blank_lines_collapsed += 1;
            }
        } else {
            blanks = 0;
            out.push_str(line);
            out.push('\n');
        }
    }
    while out.starts_with('\n') {
        out.remove(0);
    }
    out
}

#[cfg(feature = "zhconv")]
fn convert_variant(text: &str, variant: Variant, report: &mut CleanReport) -> String {
    use zhconv::{zhconv, Variant as ZhVariant};
    let (target, label) = match variant {
        Variant::None => return text.to_string(),
        Variant::Hans => (ZhVariant::ZhHans, "简体"),
        Variant::Hant => (ZhVariant::ZhHant, "繁体"),
        Variant::Tw => (ZhVariant::ZhTW, "繁体(台湾)"),
        Variant::Hk => (ZhVariant::ZhHK, "繁体(香港)"),
        Variant::Cn => (ZhVariant::ZhCN, "简体(大陆)"),
    };
    report.converted = Some(label);
    zhconv(text, target)
}

#[cfg(not(feature = "zhconv"))]
fn convert_variant(text: &str, variant: Variant, report: &mut CleanReport) -> String {
    if variant != Variant::None {
        report
            .warnings
            .push("此二进制未编译 `zhconv` 特性，已跳过繁简转换".to_string());
    }
    text.to_string()
}

/// Whether a line is a scene separator. Used by the structure builder.
pub fn is_separator(line: &str) -> bool {
    let t = line.trim();
    !t.is_empty() && t.chars().count() >= 3 && SEPARATOR_LINE.is_match(t)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cfg() -> CleanConfig {
        CleanConfig::default()
    }

    fn no_ads() -> AdMatcher {
        AdMatcher::new(&CleanConfig::default(), &mut CleanReport::default())
    }

    #[test]
    fn detects_hard_wrapping() {
        // 40 lines of exactly-ish 30 columns, none ending in 。
        let line = "他站在山巅看着远方的云海翻涌而来又散去";
        let text = std::iter::repeat_n(line, 40).collect::<Vec<_>>().join("\n");
        let a = analyse_wrapping(&text);
        assert!(a.hard_wrapped, "expected hard wrap detection");
    }

    /// The regression that motivated moving off the coefficient of variation:
    /// wrapped prose interleaved with short ad lines and scene separators.
    #[test]
    fn detects_hard_wrapping_despite_short_outliers() {
        let mut lines: Vec<String> = Vec::new();
        for i in 0..12 {
            // Two full-width lines then a short tail — a folded paragraph.
            lines.push("他站在山巅看着远方的云海翻涌风从袖口".into());
            lines.push("灌进来凉得像是初春的溪水把他心里那点".into());
            lines.push(format!("犹豫也一并吹散了{i}。"));
            lines.push("* * *".into());
            lines.push("www.example.com 最新章节请访问某某文学网".into());
            lines.push("求推荐票！求收藏！".into());
            lines.push("（本章完）".into());
        }
        let a = analyse_wrapping(&lines.join("\n"));
        assert!(a.hard_wrapped, "outliers must not defeat detection");
        assert!((30..=40).contains(&a.column), "column was {}", a.column);
    }

    #[test]
    fn frequency_pass_is_skipped_when_wrapping_was_not_joined() {
        let mut text = String::new();
        for i in 1..=12 {
            text.push_str(&format!("第{i}章 测试\n"));
            // Identical folded fragments in every chapter — prose, not ads.
            text.push_str("他站在山巅看着远方的云海翻涌风从袖口\n");
            text.push_str("灌进来凉得像是初春的溪水把他心里那点\n");
            text.push_str("犹豫也一并吹散了\n");
        }
        let cfg = CleanConfig {
            join_hard_wraps: crate::config::AutoFlag::Never,
            ..cfg()
        };
        let (out, report) = clean(&text, &cfg);
        assert!(out.contains("他站在山巅看着远方的云海翻涌风从袖口"));
        assert_eq!(report.removed_ad_lines(), 0);
        assert!(report
            .warnings
            .iter()
            .any(|w| w.contains("跳过高频广告识别")));
    }

    #[test]
    fn does_not_flag_normal_paragraphs() {
        let mut lines = Vec::new();
        for i in 0..40 {
            if i % 3 == 0 {
                lines.push("“好。”".to_string());
            } else if i % 3 == 1 {
                lines.push("他点了点头，没有再说话，只是望着窗外的雨。".to_string());
            } else {
                lines.push(
                    "这场雨下了整整三天，把整座城都泡得发软，连墙皮都在剥落，行人稀少。"
                        .to_string(),
                );
            }
        }
        let a = analyse_wrapping(&lines.join("\n"));
        assert!(!a.hard_wrapped);
    }

    #[test]
    fn joins_wrapped_paragraph_without_inserting_spaces() {
        let text = "他站在山巅看着远方的\n云海翻涌。\n";
        let out = join_hard_wraps(text, 20, &no_ads(), &mut CleanReport::default());
        assert!(out.contains("他站在山巅看着远方的云海翻涌。"));
    }

    #[test]
    fn never_splits_a_number_across_the_seam() {
        // A column folder breaks mid-number; re-joining must not space it.
        let text = "他掏出了编号9\n2的那块令牌。\n";
        let out = join_hard_wraps(text, 14, &no_ads(), &mut CleanReport::default());
        assert!(out.contains("编号92的那块令牌。"), "got {out:?}");
    }

    #[test]
    fn restores_the_space_between_latin_words() {
        let text = "He stood on the\nsummit alone.\n";
        let out = join_hard_wraps(text, 16, &no_ads(), &mut CleanReport::default());
        assert!(out.contains("the summit"), "got {out:?}");
    }

    #[test]
    fn keeps_headings_on_their_own_line() {
        let text = "上一段没写完的话\n第二章 归来\n新的一段开始了\n";
        let out = join_hard_wraps(text, 20, &no_ads(), &mut CleanReport::default());
        let lines: Vec<&str> = out.lines().filter(|l| !l.trim().is_empty()).collect();
        assert_eq!(lines[1], "第二章 归来");
    }

    #[test]
    fn strips_url_and_watermark_lines() {
        let text = "第一章 起\n正文内容。\nwww.example.com 最新章节\n第二章 承\n更多内容。\n";
        let (out, report) = clean(text, &cfg());
        assert!(!out.contains("example.com"));
        assert_eq!(report.ads.len(), 1);
        assert_eq!(report.ads[0].reason, AdReason::Pattern);
    }

    #[test]
    fn strips_high_frequency_watermarks() {
        let mut text = String::new();
        for i in 1..=10 {
            text.push_str(&format!("第{i}章 测试\n"));
            text.push_str("这里是正文，写了一些内容。\n");
            text.push_str("本书首发于某某书城\n");
        }
        let (out, report) = clean(&text, &cfg());
        assert!(!out.contains("某某书城"));
        assert!(report.removed_ad_lines() >= 10);
    }

    /// Regression from a real 6.4M-character 修仙 novel: an earlier rule matched
    /// any line ending near 制作 / 整理 / 校对, which deleted dozens of ordinary
    /// paragraphs. Those words are plain verbs and get no rule at all now.
    #[test]
    fn prose_containing_crafting_verbs_survives() {
        let prose = [
            "王林眉头紧皱，苦笑的看着巴掌大的铁片，心里颇为郁闷，他不会炼器，制作不出剑胚，眼下只能如此了。",
            "通过制作冰雕，来换取生活所需。",
            "只不过这种逆流术，只能用在以调、融、合的方式制作出的法宝上。",
            "尤其是这种以特殊的方式制作而成的梅汤，更是仿若琼浆玉液。",
            "此番前来，一为校对典籍，二为整理旧物。",
        ];
        let matcher = no_ads();
        for line in prose {
            assert!(!matcher.is_ad(line), "误判为广告：{line}");
        }
    }

    #[test]
    fn release_group_credit_anchored_on_benshuyou_is_still_caught() {
        let matcher = no_ads();
        assert!(matcher.is_ad("本书由天天书吧整理制作"));
        assert!(matcher.is_ad("本书由网提供作者为耳根:"));
    }

    /// A long line that merely *starts* with an author's aside is a paragraph
    /// with a stray prefix. Keeping a blemish beats deleting the story.
    #[test]
    fn long_line_starting_with_an_author_aside_is_kept() {
        let matcher = no_ads();
        let glued = "求月票第五魄，其色为绿，绿为树木之本，树有开枝散叶之意，此魄，是七彩仙尊的本能所化，此魄轮回诞生之人，若为凡人，则子孙满堂。";
        assert!(!matcher.is_ad(glued), "长行被整行删除会丢正文");
    }

    #[test]
    fn short_author_asides_are_still_removed() {
        let matcher = no_ads();
        for line in [
            "求月票",
            "月票告急",
            "（未完待续）",
            "求推荐票！求收藏！",
            "月票粘连，郑重求月票:",
        ] {
            assert!(matcher.is_ad(line), "未识别的作者插话：{line}");
        }
    }

    #[test]
    fn preserves_repeated_dialogue() {
        let mut text = String::new();
        for i in 1..=10 {
            text.push_str(&format!("第{i}章 测试\n"));
            text.push_str("“好。”\n");
            text.push_str("他点了点头。\n");
        }
        let (out, _) = clean(&text, &cfg());
        assert_eq!(out.matches("“好。”").count(), 10);
    }

    #[test]
    fn normalizes_ellipsis_and_dash() {
        let (out, _) = clean("他说...\n然后--停住了。\n", &cfg());
        assert!(out.contains("……"));
        assert!(out.contains("——"));
    }

    #[test]
    fn strips_leading_fullwidth_indent() {
        let (out, _) = clean("　　这是一段有全角缩进的正文。\n", &cfg());
        assert!(out.starts_with("这是一段"));
    }

    #[test]
    fn separators_recognised() {
        assert!(is_separator("* * *"));
        assert!(is_separator("※※※"));
        assert!(is_separator("————"));
        assert!(!is_separator("他说话了"));
    }
}
