//! Chapter and volume detection — the part that gives an EPUB its spine.
//!
//! Most TXT→EPUB converters ship a single hard-coded `第.*章` regex. That fails
//! on 回/话/节-numbered books, on `Chapter 12`, on bare-number headings, and it
//! happily matches the sentence "第三章讲的是…" in the middle of a paragraph.
//!
//! Instead we run a **library of candidate patterns** over the whole text and
//! score the *result set* each one produces:
//!
//! * Do the ordinals actually increase by one? (real headings do)
//! * Are chapters plausibly and evenly sized? (a pattern that fires inside
//!   paragraphs produces wildly uneven, tiny "chapters")
//! * Do matches span the whole file, or only the first few pages?
//! * Do headings sit on their own line, after a blank?
//!
//! The winner is used; the runner-ups are reported so `inspect` can explain the
//! choice. Special sections (楔子 / 番外 / 后记) are always merged in on top,
//! because they carry no ordinal and would drag any numeric pattern's score down.

use once_cell::sync::Lazy;
use regex::Regex;

use crate::book::{Block, Chapter, ChapterKind, Volume};
use crate::clean::is_separator;
use crate::config::{DetectConfig, Fallback};
use crate::util::{parse_ordinal, str_width};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Level {
    Volume,
    Chapter,
}

struct PatternDef {
    id: &'static str,
    level: Level,
    source: &'static str,
    /// Prior confidence: `第 N 章` is a far stronger signal than a bare number.
    weight: f32,
}

const CHAPTER_PATTERNS: &[PatternDef] = &[
    PatternDef {
        id: "cn-chapter",
        level: Level::Chapter,
        source: r"^\s*第\s*(?P<num>[零〇○一二三四五六七八九十百千万两廿卅0-9０-９]{1,12})\s*[章節节](?:[\s:：、.．\-—]*(?P<title>.{0,40}))?$",
        weight: 1.00,
    },
    PatternDef {
        id: "cn-hui",
        level: Level::Chapter,
        source: r"^\s*第\s*(?P<num>[零〇○一二三四五六七八九十百千万两廿卅0-9０-９]{1,12})\s*[回](?:[\s:：、.．\-—]*(?P<title>.{0,40}))?$",
        weight: 0.98,
    },
    PatternDef {
        id: "cn-hua",
        level: Level::Chapter,
        source: r"^\s*第\s*(?P<num>[零〇○一二三四五六七八九十百千万两廿卅0-9０-９]{1,12})\s*[话話](?:[\s:：、.．\-—]*(?P<title>.{0,40}))?$",
        weight: 0.98,
    },
    PatternDef {
        id: "cn-misc-unit",
        level: Level::Chapter,
        source: r"^\s*第\s*(?P<num>[零〇○一二三四五六七八九十百千万两廿卅0-9０-９]{1,12})\s*[集幕折则則](?:[\s:：、.．\-—]*(?P<title>.{0,40}))?$",
        weight: 0.90,
    },
    PatternDef {
        id: "bracket-chapter",
        level: Level::Chapter,
        source: r"^\s*[【\[（(]\s*第?\s*(?P<num>[零〇○一二三四五六七八九十百千万两0-9０-９]{1,12})\s*[章節节回话話]?\s*[】\]）)]\s*(?P<title>.{0,40})$",
        weight: 0.85,
    },
    PatternDef {
        id: "en-chapter",
        level: Level::Chapter,
        source: r"^\s*(?i:chapter|chap\.|ch\.)\s*(?P<num>[0-9]{1,4}|[IVXLCDMivxlcdm]{1,8})\b[\s:：.\-—]*(?P<title>.{0,60})$",
        weight: 0.95,
    },
    PatternDef {
        id: "num-punct",
        level: Level::Chapter,
        source: r"^\s*(?P<num>[0-9０-９]{1,4})\s*[、.．,，:：]\s*(?P<title>\S.{0,40})$",
        weight: 0.60,
    },
    PatternDef {
        id: "num-only",
        level: Level::Chapter,
        source: r"^\s*(?P<num>[0-9０-９]{1,4})\s*$",
        weight: 0.45,
    },
];

const VOLUME_PATTERNS: &[PatternDef] = &[
    PatternDef {
        id: "cn-volume",
        level: Level::Volume,
        source: r"^\s*第\s*(?P<num>[零〇○一二三四五六七八九十百千两0-9０-９]{1,10})\s*[卷部篇季](?:[\s:：、.．\-—]*(?P<title>.{0,40}))?$",
        weight: 1.00,
    },
    PatternDef {
        id: "volume-word",
        level: Level::Volume,
        source: r"^\s*(?:卷|Volume|VOLUME|Vol\.?|Book|BOOK)\s*(?P<num>[0-9]{1,4}|[零〇○一二三四五六七八九十百千]{1,6})\b[\s:：.\-—]*(?P<title>.{0,40})$",
        weight: 0.90,
    },
    PatternDef {
        id: "positional-volume",
        level: Level::Volume,
        source: r"^\s*(?P<title>[上中下前后後][卷部篇])\s*$",
        weight: 0.70,
    },
];

/// Front/back matter headings. These never carry an ordinal, so they are merged
/// in after the numeric pattern is chosen rather than competing with it.
static SPECIAL: Lazy<Regex> = Lazy::new(|| {
    Regex::new(
        r"^\s*(?P<title>(楔子|序章|序言|序幕|序曲|自序|前言|引子|引言|开篇|開篇|开场白|開場白|尾声|尾聲|终章|終章|大结局|大結局|结局|結局|后记|後記|结语|結語|番外|外传|外傳|作者的话|作者的話|完本感言|新书感言|新書感言|上架感言|感言|致谢|致謝|附录|附錄|人物(介绍|介紹|表)|设定(集)?|設定(集)?)[^\n]{0,30})\s*$",
    )
    .expect("valid special-section regex")
});

const FRONT_MATTER: &[&str] = &[
    "楔子",
    "序章",
    "序言",
    "序幕",
    "序曲",
    "自序",
    "前言",
    "引子",
    "引言",
    "开篇",
    "開篇",
    "开场白",
    "開場白",
    "人物",
    "设定",
    "設定",
];

fn classify_special(title: &str) -> ChapterKind {
    if FRONT_MATTER.iter().any(|p| title.starts_with(p)) {
        ChapterKind::Front
    } else {
        ChapterKind::Back
    }
}

#[derive(Debug, Clone)]
pub struct PatternScore {
    pub id: String,
    pub matches: usize,
    pub score: f32,
    pub monotonic: f32,
    pub avg_chars: usize,
    pub rejected: Option<String>,
}

#[derive(Debug, Default)]
pub struct DetectReport {
    pub chapter_pattern: Option<String>,
    pub volume_pattern: Option<String>,
    pub chapters: usize,
    pub volumes: usize,
    pub specials: usize,
    pub score: f32,
    /// Ordinal jumps, e.g. chapter 12 followed by chapter 15.
    pub numbering_gaps: Vec<(u64, u64)>,
    pub fallback_used: bool,
    pub candidates: Vec<PatternScore>,
    pub warnings: Vec<String>,
}

#[derive(Debug, Clone)]
struct Hit {
    line: usize,
    num: Option<u64>,
    title: String,
    kind: ChapterKind,
}

/// Split cleaned text into volumes and chapters.
pub fn detect(text: &str, cfg: &DetectConfig) -> (Vec<Volume>, DetectReport) {
    let lines: Vec<&str> = text.lines().collect();
    let mut report = DetectReport::default();

    let chapter_defs = compile_patterns(
        CHAPTER_PATTERNS,
        &cfg.extra_chapter_patterns,
        cfg.replace_builtin_patterns,
        Level::Chapter,
        &mut report,
    );

    // --- choose the chapter pattern -------------------------------------
    let mut best: Option<(f32, String, Vec<Hit>)> = None;
    for (id, weight, re) in &chapter_defs {
        let hits = collect_hits(&lines, re, cfg.max_heading_width);
        let (score, detail) = score_hits(&hits, &lines, cfg);
        report.candidates.push(PatternScore {
            id: id.clone(),
            matches: hits.len(),
            score: score * weight,
            monotonic: detail.monotonic,
            avg_chars: detail.avg_chars,
            rejected: detail.rejected.clone(),
        });
        if detail.rejected.is_none() {
            let weighted = score * weight;
            if best.as_ref().map(|(s, _, _)| weighted > *s).unwrap_or(true) {
                best = Some((weighted, id.clone(), hits));
            }
        }
    }
    report.candidates.sort_by(|a, b| {
        b.score
            .partial_cmp(&a.score)
            .unwrap_or(std::cmp::Ordering::Equal)
    });

    let mut hits = match best {
        Some((score, id, hits)) => {
            report.score = score;
            report.chapter_pattern = Some(id);
            hits
        }
        None => Vec::new(),
    };

    // --- merge in front/back matter --------------------------------------
    let special_hits = collect_special(&lines, cfg.max_heading_width);
    report.specials = special_hits.len();
    for s in special_hits {
        if !hits.iter().any(|h| h.line == s.line) {
            hits.push(s);
        }
    }
    hits.sort_by_key(|h| h.line);

    // --- fallback when nothing was found ---------------------------------
    if hits.is_empty() {
        report.fallback_used = true;
        let volumes = match cfg.fallback {
            Fallback::Single => vec![Volume::unnamed(vec![Chapter {
                title: "正文".into(),
                number: None,
                kind: ChapterKind::Synthetic,
                blocks: build_blocks(&lines),
                source_line: 0,
            }])],
            Fallback::Split => vec![Volume::unnamed(split_by_size(&lines, cfg.fallback_chars))],
            Fallback::Fail => Vec::new(),
        };
        if cfg.fallback == Fallback::Fail {
            report
                .warnings
                .push("未能识别任何章节标题，且 fallback = \"fail\"".into());
        } else {
            report.warnings.push(
                "未能识别任何章节标题，已改用按字数切分；可用 --chapter-pattern 提供自定义正则"
                    .into(),
            );
        }
        report.chapters = volumes.iter().map(|v| v.chapters.len()).sum();
        return (volumes, report);
    }

    // --- volumes ----------------------------------------------------------
    let mut volume_hits: Vec<Hit> = Vec::new();
    if cfg.volumes {
        let volume_defs = compile_patterns(
            VOLUME_PATTERNS,
            &cfg.extra_volume_patterns,
            cfg.replace_builtin_patterns,
            Level::Volume,
            &mut report,
        );
        let mut best_vol: Option<(f32, String, Vec<Hit>)> = None;
        for (id, weight, re) in &volume_defs {
            let vh: Vec<Hit> = collect_hits(&lines, re, cfg.max_heading_width)
                .into_iter()
                // A volume heading cannot also be a chapter heading.
                .filter(|v| !hits.iter().any(|c| c.line == v.line))
                .collect();
            // Volumes must be few and must actually contain chapters.
            if vh.len() < 2 || vh.len() > hits.len() / 2 {
                continue;
            }
            let monotonic = monotonic_ratio(&vh);
            let score = (0.6 + monotonic * 0.4) * weight;
            if best_vol
                .as_ref()
                .map(|(s, _, _)| score > *s)
                .unwrap_or(true)
            {
                best_vol = Some((score, id.clone(), vh));
            }
        }
        if let Some((_, id, vh)) = best_vol {
            report.volume_pattern = Some(id);
            volume_hits = vh;
        }
    }

    let volumes = assemble(&lines, &hits, &volume_hits, &mut report);
    report.chapters = volumes.iter().map(|v| v.chapters.len()).sum();
    report.volumes = volumes.len();
    report.numbering_gaps = numbering_gaps(&volumes);
    (volumes, report)
}

fn compile_patterns(
    builtin: &'static [PatternDef],
    extra: &[String],
    replace: bool,
    level: Level,
    report: &mut DetectReport,
) -> Vec<(String, f32, Regex)> {
    let mut out: Vec<(String, f32, Regex)> = Vec::new();
    if !replace {
        for def in builtin.iter().filter(|d| d.level == level) {
            out.push((
                def.id.to_string(),
                def.weight,
                Regex::new(def.source).expect("valid builtin pattern"),
            ));
        }
    }
    for (i, src) in extra.iter().enumerate() {
        match Regex::new(src) {
            // User patterns outrank the built-ins by design.
            Ok(re) => out.push((format!("custom-{i}"), 1.20, re)),
            Err(e) => report
                .warnings
                .push(format!("忽略无效的自定义正则 `{src}`: {e}")),
        }
    }
    out
}

fn collect_hits(lines: &[&str], re: &Regex, max_width: usize) -> Vec<Hit> {
    let mut hits = Vec::new();
    for (i, line) in lines.iter().enumerate() {
        let t = line.trim();
        if t.is_empty() || str_width(t) > max_width {
            continue;
        }
        if let Some(c) = re.captures(t) {
            let num = c.name("num").and_then(|m| parse_ordinal(m.as_str()));
            // Keep the whole heading line as the title. Chinese ebooks show
            // "第一章 陨落的天才" in the TOC, not a bare "陨落的天才", and it is
            // also what an official catalogue entry looks like — which is what
            // makes `crate::align` able to swap one for the other.
            hits.push(Hit {
                line: i,
                num,
                title: t.to_string(),
                kind: ChapterKind::Numbered,
            });
        }
    }
    hits
}

fn collect_special(lines: &[&str], max_width: usize) -> Vec<Hit> {
    let mut hits = Vec::new();
    for (i, line) in lines.iter().enumerate() {
        let t = line.trim();
        if t.is_empty() || str_width(t) > max_width {
            continue;
        }
        if let Some(c) = SPECIAL.captures(t) {
            let title = c.name("title").map(|m| m.as_str().trim()).unwrap_or(t);
            hits.push(Hit {
                line: i,
                num: None,
                title: title.to_string(),
                kind: classify_special(title),
            });
        }
    }
    hits
}

struct ScoreDetail {
    monotonic: f32,
    avg_chars: usize,
    rejected: Option<String>,
}

/// Score the *result* of a pattern, not the pattern itself.
fn score_hits(hits: &[Hit], lines: &[&str], cfg: &DetectConfig) -> (f32, ScoreDetail) {
    let reject = |msg: &str| {
        (
            0.0,
            ScoreDetail {
                monotonic: 0.0,
                avg_chars: 0,
                rejected: Some(msg.to_string()),
            },
        )
    };

    if hits.len() < 2 {
        return reject("匹配数 < 2");
    }
    if hits.len() > lines.len() / 2 {
        return reject("匹配过于密集，疑似匹配到正文");
    }

    // Chapter sizes, measured in characters between consecutive headings.
    let mut sizes: Vec<usize> = Vec::with_capacity(hits.len());
    for w in hits.windows(2) {
        sizes.push(
            lines[w[0].line..w[1].line]
                .iter()
                .map(|l| l.chars().count())
                .sum(),
        );
    }
    sizes.push(
        lines[hits[hits.len() - 1].line..]
            .iter()
            .map(|l| l.chars().count())
            .sum(),
    );

    let total: usize = sizes.iter().sum();
    let avg_chars = total / sizes.len().max(1);
    if avg_chars < cfg.min_chapter_chars {
        return reject(&format!("平均章节仅 {avg_chars} 字，低于阈值"));
    }

    let monotonic = monotonic_ratio(hits);

    // Evenness: real chapters vary, but not by orders of magnitude. A pattern
    // firing inside prose produces a handful of huge chunks and many tiny ones.
    let mean = total as f32 / sizes.len() as f32;
    let cv = if mean > 0.0 {
        (sizes
            .iter()
            .map(|s| (*s as f32 - mean).powi(2))
            .sum::<f32>()
            / sizes.len() as f32)
            .sqrt()
            / mean
    } else {
        1.0
    };
    let evenness = (1.0 - (cv / 2.0)).clamp(0.0, 1.0);

    // Coverage: headings should span the file, not cluster at the front.
    let span = hits[hits.len() - 1].line.saturating_sub(hits[0].line) as f32;
    let coverage = (span / lines.len().max(1) as f32).clamp(0.0, 1.0);

    // Standalone: a heading normally follows a blank line.
    let standalone = hits
        .iter()
        .filter(|h| h.line == 0 || lines[h.line - 1].trim().is_empty())
        .count() as f32
        / hits.len() as f32;

    let numbered = hits.iter().filter(|h| h.num.is_some()).count() as f32 / hits.len() as f32;

    let score =
        0.30 * monotonic + 0.20 * coverage + 0.18 * standalone + 0.17 * evenness + 0.15 * numbered;

    (
        score,
        ScoreDetail {
            monotonic,
            avg_chars,
            rejected: None,
        },
    )
}

/// Fraction of consecutive heading pairs whose ordinals increase by exactly one.
fn monotonic_ratio(hits: &[Hit]) -> f32 {
    let nums: Vec<u64> = hits.iter().filter_map(|h| h.num).collect();
    if nums.len() < 2 {
        return 0.0;
    }
    let exact = nums.windows(2).filter(|w| w[1] == w[0] + 1).count();
    let rising = nums.windows(2).filter(|w| w[1] > w[0]).count();
    let n = (nums.len() - 1) as f32;
    (exact as f32 / n) * 0.75 + (rising as f32 / n) * 0.25
}

fn assemble(
    lines: &[&str],
    chapters: &[Hit],
    volumes: &[Hit],
    report: &mut DetectReport,
) -> Vec<Volume> {
    let mut out: Vec<Volume> = Vec::new();

    // Text before the first heading of any kind.
    let first_heading = chapters
        .first()
        .map(|h| h.line)
        .into_iter()
        .chain(volumes.first().map(|h| h.line))
        .min()
        .unwrap_or(lines.len());

    let mut preface_blocks = build_blocks(&lines[..first_heading.min(lines.len())]);
    // A couple of stray lines are a title banner, not a preface worth a chapter.
    let preface_chars: usize = preface_blocks
        .iter()
        .map(|b| match b {
            Block::Para(p) => p.chars().count(),
            _ => 0,
        })
        .sum();
    if preface_chars < 80 {
        preface_blocks.clear();
    }

    let mut current = Volume::unnamed(Vec::new());
    if !preface_blocks.is_empty() {
        current.chapters.push(Chapter {
            title: "前言".into(),
            number: None,
            kind: ChapterKind::Preface,
            blocks: preface_blocks,
            source_line: 0,
        });
    }

    // Walk headings in document order, opening a new volume when we hit one.
    let mut events: Vec<(usize, bool, Hit)> = Vec::new();
    for v in volumes {
        events.push((v.line, true, v.clone()));
    }
    for c in chapters {
        events.push((c.line, false, c.clone()));
    }
    events.sort_by_key(|(line, is_vol, _)| (*line, !*is_vol));

    for (idx, (line, is_volume, hit)) in events.iter().enumerate() {
        let end = events
            .get(idx + 1)
            .map(|(l, _, _)| *l)
            .unwrap_or(lines.len());

        if *is_volume {
            if !current.chapters.is_empty() || current.title.is_some() {
                out.push(std::mem::replace(&mut current, Volume::unnamed(Vec::new())));
            }
            current.title = Some(hit.title.clone());
            current.number = hit.num;
            // Any prose between a volume heading and its first chapter becomes a
            // short "卷首" section rather than being silently dropped.
            let body = build_blocks(&lines[(line + 1).min(lines.len())..end.min(lines.len())]);
            let chars: usize = body
                .iter()
                .map(|b| match b {
                    Block::Para(p) => p.chars().count(),
                    _ => 0,
                })
                .sum();
            if chars >= 80 {
                current.chapters.push(Chapter {
                    title: format!("{}·卷首", hit.title),
                    number: None,
                    kind: ChapterKind::Front,
                    blocks: body,
                    source_line: *line,
                });
            }
        } else {
            let blocks = build_blocks(&lines[(line + 1).min(lines.len())..end.min(lines.len())]);
            if blocks.is_empty() {
                report
                    .warnings
                    .push(format!("空章节已跳过：{}（第 {} 行）", hit.title, line + 1));
                continue;
            }
            current.chapters.push(Chapter {
                title: hit.title.clone(),
                number: hit.num,
                kind: hit.kind,
                blocks,
                source_line: *line,
            });
        }
    }
    if !current.chapters.is_empty() || current.title.is_some() {
        out.push(current);
    }

    out.retain(|v| !v.chapters.is_empty());

    // 番外 / 后记 that trail the final volume belong to the book, not to that
    // volume — burying them under 第三卷 is wrong in the TOC and wrong when
    // splitting into per-volume files.
    let mut trailing: Vec<Chapter> = Vec::new();
    if out.iter().any(|v| v.title.is_some()) {
        if let Some(last) = out.last_mut() {
            if last.title.is_some() {
                while last.chapters.len() > 1
                    && matches!(last.chapters.last(), Some(c) if c.kind == ChapterKind::Back)
                {
                    trailing.push(last.chapters.pop().expect("checked non-empty"));
                }
            }
        }
    }
    if !trailing.is_empty() {
        trailing.reverse();
        out.push(Volume::unnamed(trailing));
    }

    if out.is_empty() {
        out.push(Volume::unnamed(Vec::new()));
    }
    out
}

fn build_blocks(lines: &[&str]) -> Vec<Block> {
    let mut blocks = Vec::new();
    for line in lines {
        let t = line.trim();
        if t.is_empty() {
            continue;
        }
        if is_separator(t) {
            // Never open or double a separator.
            if matches!(blocks.last(), Some(Block::Separator) | None) {
                continue;
            }
            blocks.push(Block::Separator);
        } else {
            blocks.push(Block::Para(t.to_string()));
        }
    }
    while matches!(blocks.last(), Some(Block::Separator)) {
        blocks.pop();
    }
    blocks
}

fn split_by_size(lines: &[&str], target: usize) -> Vec<Chapter> {
    let mut out = Vec::new();
    let mut buf: Vec<&str> = Vec::new();
    let mut chars = 0usize;
    let mut start = 0usize;

    for (i, line) in lines.iter().enumerate() {
        buf.push(line);
        chars += line.chars().count();
        // Cleaning has already made every line a whole paragraph, so any line
        // boundary is a safe split point. Preferring blank lines here would
        // silently produce one giant chapter for files that have none.
        if chars >= target {
            out.push(Chapter {
                title: format!("第 {} 节", out.len() + 1),
                number: Some(out.len() as u64 + 1),
                kind: ChapterKind::Synthetic,
                blocks: build_blocks(&buf),
                source_line: start,
            });
            buf.clear();
            chars = 0;
            start = i + 1;
        }
    }
    if !buf.is_empty() {
        let blocks = build_blocks(&buf);
        if !blocks.is_empty() {
            out.push(Chapter {
                title: format!("第 {} 节", out.len() + 1),
                number: Some(out.len() as u64 + 1),
                kind: ChapterKind::Synthetic,
                blocks,
                source_line: start,
            });
        }
    }
    out
}

fn numbering_gaps(volumes: &[Volume]) -> Vec<(u64, u64)> {
    let mut gaps = Vec::new();
    for v in volumes {
        let nums: Vec<u64> = v
            .chapters
            .iter()
            .filter(|c| c.kind == ChapterKind::Numbered)
            .filter_map(|c| c.number)
            .collect();
        for w in nums.windows(2) {
            if w[1] > w[0] + 1 {
                gaps.push((w[0], w[1]));
            }
        }
    }
    gaps
}

#[cfg(test)]
mod tests {
    use super::*;

    fn body(n: usize) -> String {
        let mut s = String::new();
        for _ in 0..n {
            s.push_str("他站在山巅，看着远方的云海翻涌，心里想着许多事情，久久没有说话。\n");
        }
        s
    }

    #[test]
    fn detects_standard_chinese_chapters() {
        let mut text = String::new();
        for i in 1..=12 {
            text.push_str(&format!("\n第{i}章 测试标题\n\n"));
            text.push_str(&body(6));
        }
        let (vols, report) = detect(&text, &DetectConfig::default());
        assert_eq!(report.chapter_pattern.as_deref(), Some("cn-chapter"));
        assert_eq!(report.chapters, 12);
        assert_eq!(vols[0].chapters[0].title, "第1章 测试标题");
        assert_eq!(vols[0].chapters[0].number, Some(1));
        assert!(report.numbering_gaps.is_empty());
    }

    #[test]
    fn detects_chinese_numeral_chapters() {
        let names = ["一", "二", "三", "四", "五", "六", "七", "八"];
        let mut text = String::new();
        for (i, n) in names.iter().enumerate() {
            text.push_str(&format!("\n第{n}章 标题{}\n\n", i + 1));
            text.push_str(&body(6));
        }
        let (_, report) = detect(&text, &DetectConfig::default());
        assert_eq!(report.chapters, 8);
        assert!(report.score > 0.6, "score was {}", report.score);
    }

    #[test]
    fn does_not_match_chapter_mentioned_inside_prose() {
        let mut text = String::new();
        for i in 1..=8 {
            text.push_str(&format!("\n第{i}章 标题\n\n"));
            text.push_str(&body(5));
            // A sentence that mentions a chapter — must not become a heading.
            text.push_str("他想起第三章讲的那个故事，忍不住笑了起来，觉得世事无常。\n");
        }
        let (vols, report) = detect(&text, &DetectConfig::default());
        assert_eq!(report.chapters, 8);
        assert!(vols[0].chapters.iter().all(|c| c.title != "讲的那个故事"));
    }

    #[test]
    fn builds_two_level_structure_with_volumes() {
        let mut text = String::new();
        for v in 1..=3 {
            text.push_str(&format!("\n第{v}卷 卷名{v}\n\n"));
            for c in 1..=5 {
                text.push_str(&format!("\n第{}章 章名\n\n", (v - 1) * 5 + c));
                text.push_str(&body(5));
            }
        }
        let (vols, report) = detect(&text, &DetectConfig::default());
        assert_eq!(report.volumes, 3);
        assert_eq!(report.chapters, 15);
        assert_eq!(vols[0].title.as_deref(), Some("第1卷 卷名1"));
        assert_eq!(vols[0].chapters.len(), 5);
    }

    #[test]
    fn merges_front_and_back_matter() {
        let mut text = String::new();
        text.push_str("楔子\n\n");
        text.push_str(&body(6));
        for i in 1..=6 {
            text.push_str(&format!("\n第{i}章 标题\n\n"));
            text.push_str(&body(6));
        }
        text.push_str("\n番外 后来的事\n\n");
        text.push_str(&body(6));

        let (vols, report) = detect(&text, &DetectConfig::default());
        let chapters = &vols[0].chapters;
        assert_eq!(chapters.first().unwrap().kind, ChapterKind::Front);
        assert_eq!(chapters.last().unwrap().kind, ChapterKind::Back);
        assert_eq!(report.chapters, 8);
    }

    #[test]
    fn reports_numbering_gaps() {
        let mut text = String::new();
        for i in [1, 2, 3, 7, 8] {
            text.push_str(&format!("\n第{i}章 标题\n\n"));
            text.push_str(&body(6));
        }
        let (_, report) = detect(&text, &DetectConfig::default());
        assert_eq!(report.numbering_gaps, vec![(3, 7)]);
    }

    #[test]
    fn english_chapters() {
        let mut text = String::new();
        for i in 1..=8 {
            text.push_str(&format!("\nChapter {i}\n\n"));
            text.push_str("He stood on the summit and watched the clouds roll in from the west.\n");
            text.push_str(
                "It was a long time before he spoke, and when he did his voice was low.\n",
            );
            text.push_str("The wind had picked up, carrying with it the smell of distant rain.\n");
        }
        let (_, report) = detect(&text, &DetectConfig::default());
        assert_eq!(report.chapter_pattern.as_deref(), Some("en-chapter"));
        assert_eq!(report.chapters, 8);
    }

    #[test]
    fn falls_back_to_size_split() {
        let text = body(400);
        let (vols, report) = detect(&text, &DetectConfig::default());
        assert!(report.fallback_used);
        assert!(vols[0].chapters.len() > 1);
        assert!(vols[0]
            .chapters
            .iter()
            .all(|c| c.kind == ChapterKind::Synthetic));
    }

    #[test]
    fn custom_pattern_wins() {
        let mut text = String::new();
        for i in 1..=8 {
            text.push_str(&format!("\n◆◆◆ {i} ◆◆◆\n\n"));
            text.push_str(&body(6));
        }
        let cfg = DetectConfig {
            extra_chapter_patterns: vec![r"^\s*◆◆◆\s*(?P<num>\d+)\s*◆◆◆\s*$".into()],
            ..Default::default()
        };
        let (_, report) = detect(&text, &cfg);
        assert_eq!(report.chapter_pattern.as_deref(), Some("custom-0"));
        assert_eq!(report.chapters, 8);
    }

    #[test]
    fn separators_become_blocks() {
        let mut text = String::from("\n第1章 标题\n\n");
        text.push_str(&body(3));
        text.push_str("\n* * *\n\n");
        text.push_str(&body(3));
        text.push_str("\n第2章 标题\n\n");
        text.push_str(&body(6));
        let (vols, _) = detect(&text, &DetectConfig::default());
        assert!(vols[0].chapters[0].blocks.contains(&Block::Separator));
    }
}
