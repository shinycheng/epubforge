//! Human-readable conversion reports.
//!
//! Every heuristic in this tool can be wrong on some file, so the report exists
//! to make each decision visible and checkable: which encoding was picked and
//! how confidently, which heading pattern won and why, what was deleted as
//! advertising, and where the chapter numbering skips.

use std::io::IsTerminal;

use serde_json::json;

use crate::book::ChapterKind;
use crate::validate::{Severity, ValidationReport};
use crate::{Analysis, Conversion};

#[derive(Clone, Copy)]
pub struct Style {
    color: bool,
}

impl Style {
    pub fn auto() -> Self {
        let color = std::io::stdout().is_terminal()
            && std::env::var_os("NO_COLOR").is_none()
            && std::env::var("TERM").map(|t| t != "dumb").unwrap_or(true);
        Style { color }
    }
    pub fn plain() -> Self {
        Style { color: false }
    }

    /// Emphasised label, for section headings in interactive prompts.
    pub fn heading(&self, s: &str) -> String {
        self.bold(s)
    }

    /// De-emphasised secondary text.
    pub fn dim_text(&self, s: &str) -> String {
        self.dim(s)
    }

    /// The standard warning tag used across the CLI.
    pub fn warn_tag(&self) -> String {
        self.yellow("提示")
    }

    fn paint(&self, code: &str, s: &str) -> String {
        if self.color {
            format!("\x1b[{code}m{s}\x1b[0m")
        } else {
            s.to_string()
        }
    }
    fn bold(&self, s: &str) -> String {
        self.paint("1", s)
    }
    fn dim(&self, s: &str) -> String {
        self.paint("2", s)
    }
    fn green(&self, s: &str) -> String {
        self.paint("32", s)
    }
    fn yellow(&self, s: &str) -> String {
        self.paint("33", s)
    }
    fn red(&self, s: &str) -> String {
        self.paint("31", s)
    }
    fn cyan(&self, s: &str) -> String {
        self.paint("36", s)
    }
}

fn thousands(n: u64) -> String {
    let s = n.to_string();
    let mut out = String::new();
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

fn bytes_human(n: u64) -> String {
    const UNITS: [&str; 4] = ["B", "KB", "MB", "GB"];
    let mut v = n as f64;
    let mut u = 0;
    while v >= 1024.0 && u < UNITS.len() - 1 {
        v /= 1024.0;
        u += 1;
    }
    if u == 0 {
        format!("{n} B")
    } else {
        format!("{v:.1} {}", UNITS[u])
    }
}

/// One-book summary printed after a conversion.
pub fn render_conversion(c: &Conversion, style: Style) -> String {
    let a = &c.analysis;
    let mut s = String::new();

    s.push_str(&header(a, style));
    s.push_str(&stage_lines(a, style));

    for output in &c.outputs {
        if output.skipped {
            s.push_str(&format!(
                "  {}  {} {}\n",
                style.yellow("跳过"),
                output.epub.path.display(),
                style.dim("已存在，使用 --force 覆盖")
            ));
            continue;
        }
        s.push_str(&format!(
            "  {}  {}  {}\n",
            style.bold("输出"),
            output.epub.path.display(),
            style.dim(&format!(
                "({}, {} 个条目)",
                bytes_human(output.epub.bytes),
                output.epub.entries
            ))
        ));
        if let Some(v) = &output.validation {
            s.push_str(&format!(
                "  {}  {}\n",
                style.bold("校验"),
                validation_summary(v, style)
            ));
            for issue in v.issues.iter().take(8) {
                let tag = match issue.severity {
                    Severity::Error => style.red("错误"),
                    Severity::Warning => style.yellow("警告"),
                };
                s.push_str(&format!("        {tag} {}\n", issue.message));
            }
        }
        if let Some(check) = &output.epubcheck {
            s.push_str(&format!(
                "  {}  {}\n",
                style.bold("参考"),
                check.replace('\n', "\n        ")
            ));
        }
    }

    s.push_str(&warnings(a, style));
    s.push_str(&format!(
        "  {}  {:.2}s\n",
        style.dim("耗时"),
        c.elapsed.as_secs_f32()
    ));
    s
}

fn header(a: &Analysis, style: Style) -> String {
    format!(
        "\n{} {} — {}\n",
        style.cyan("📖"),
        style.bold(&format!("《{}》", a.book.meta.title_or_default())),
        a.book.meta.author_or_default()
    )
}

fn stage_lines(a: &Analysis, style: Style) -> String {
    let mut s = String::new();

    // encoding
    let confidence = (a.encoding.confidence * 100.0).round() as u32;
    let decisive = a.encoding.from_bom || a.encoding.label == "UTF-8" || confidence >= 70;
    let enc = if decisive {
        style.green(&a.encoding.label)
    } else {
        style.yellow(&a.encoding.label)
    };
    let mut enc_line = format!("{enc}  {}", style.dim(&format!("置信度 {confidence}%")));
    if a.encoding.replacements > 0 {
        enc_line.push_str(&style.yellow(&format!(
            "  {} 个字符无法解码",
            thousands(a.encoding.replacements as u64)
        )));
    }
    s.push_str(&format!("  {}  {}\n", style.bold("编码"), enc_line));

    // cleaning
    let mut parts: Vec<String> = Vec::new();
    if a.clean.hard_wrapped {
        parts.push(format!(
            "合并硬换行 {} 处（第 {} 列）",
            thousands(a.clean.joined_lines as u64),
            a.clean.wrap_column.unwrap_or(0)
        ));
    }
    if !a.clean.ads.is_empty() {
        parts.push(format!(
            "清除广告 {} 行 / {} 类",
            thousands(a.clean.removed_ad_lines() as u64),
            a.clean.ads.len()
        ));
    }
    if a.clean.blank_lines_collapsed > 0 {
        parts.push(format!(
            "折叠空行 {}",
            thousands(a.clean.blank_lines_collapsed as u64)
        ));
    }
    if let Some(v) = a.clean.converted {
        parts.push(format!("转换为{v}"));
    }
    if parts.is_empty() {
        parts.push(style.dim("无需处理").to_string());
    }
    s.push_str(&format!(
        "  {}  {}\n",
        style.bold("清洗"),
        parts.join(" · ")
    ));

    // structure
    let d = &a.detect;
    let pattern = d.chapter_pattern.as_deref().unwrap_or("—");
    // Count only real volumes: unnamed ones exist solely to hold front/back
    // matter and would be confusing in a "N 卷" figure.
    let mut structure = if a.book.has_volumes() {
        format!(
            "{} 卷 / {} 章",
            a.book.named_volumes().count(),
            a.book.chapter_count()
        )
    } else {
        format!("{} 章", a.book.chapter_count())
    };
    structure.push_str(&format!("  {}", style.dim(&format!("[{pattern}]"))));
    if d.specials > 0 {
        structure.push_str(&style.dim(&format!(" · 前后记 {}", d.specials)));
    }
    if d.fallback_used {
        structure.push_str(&style.yellow(" · 未识别到标题，已按字数切分"));
    }
    structure.push_str(&style.dim(&format!(" · {} 字", thousands(a.book.char_count() as u64))));
    s.push_str(&format!("  {}  {}\n", style.bold("结构"), structure));

    s.push_str(&scrape_lines(a, style));
    s
}

/// The online-lookup section. Absent entirely when scraping was not requested.
fn scrape_lines(a: &Analysis, style: Style) -> String {
    let Some(sc) = &a.scrape else {
        return String::new();
    };
    let mut s = String::new();

    if let Some(err) = &sc.error {
        s.push_str(&format!(
            "  {}  {}\n",
            style.bold("刮削"),
            style.yellow(&format!("未应用：{err}"))
        ));
        for c in sc.candidates.iter().take(5) {
            s.push_str(&format!(
                "        {} {}  {}\n",
                style.dim("候选"),
                c.title,
                style.dim(&format!(
                    "{} · {} · {:.0}",
                    c.author.as_deref().unwrap_or("佚名"),
                    c.words.as_deref().unwrap_or("—"),
                    c.score
                ))
            ));
        }
        return s;
    }

    let mut head = format!(
        "{} · {} / {}",
        sc.source,
        sc.matched_title.as_deref().unwrap_or("—"),
        sc.matched_author.as_deref().unwrap_or("—")
    );
    if let Some(score) = sc.score {
        head.push_str(&style.dim(&format!("  匹配度 {score:.0}")));
    }
    s.push_str(&format!("  {}  {}\n", style.bold("刮削"), head));

    let mut detail: Vec<String> = Vec::new();
    if !sc.filled.is_empty() {
        detail.push(format!("补全 {}", sc.filled.join("·")));
    }
    if sc.cover_downloaded {
        detail.push("封面已下载".into());
    }
    match &sc.titles {
        Some(t) if t.skipped.is_none() => detail.push(format!(
            "官方标题 {}/{} 已采用（改写 {}）",
            t.matched, t.eligible, t.applied
        )),
        Some(t) => detail.push(style.yellow(&format!(
            "官方标题未采用：{}",
            t.skipped.as_deref().unwrap_or("")
        ))),
        None => {}
    }
    if !detail.is_empty() {
        s.push_str(&format!("        {}\n", detail.join(" · ")));
    }
    for w in sc.warnings.iter().take(3) {
        s.push_str(&format!("        {} {w}\n", style.yellow("提示")));
    }
    s
}

fn validation_summary(v: &ValidationReport, style: Style) -> String {
    if v.is_ok() && v.warnings() == 0 {
        style.green(&format!("通过（检查了 {} 个文档）", v.documents_checked))
    } else if v.is_ok() {
        format!("{}（{} 个警告）", style.green("通过"), v.warnings())
    } else {
        style.red(&format!("{} 个错误 / {} 个警告", v.errors(), v.warnings()))
    }
}

fn warnings(a: &Analysis, style: Style) -> String {
    let mut s = String::new();
    let mut all: Vec<String> = Vec::new();
    all.extend(a.clean.warnings.iter().cloned());
    all.extend(a.detect.warnings.iter().cloned());
    all.extend(a.meta.notes.iter().cloned());
    if !a.detect.numbering_gaps.is_empty() {
        let sample: Vec<String> = a
            .detect
            .numbering_gaps
            .iter()
            .take(5)
            .map(|(a, b)| format!("{a}→{b}"))
            .collect();
        all.push(format!(
            "章节序号有 {} 处跳号（{}），源文件可能缺章",
            a.detect.numbering_gaps.len(),
            sample.join(", ")
        ));
    }
    for w in all.iter().take(10) {
        s.push_str(&format!("  {}  {w}\n", style.yellow("提示")));
    }
    s
}

/// Detailed output for `epubforge inspect`.
pub fn render_analysis(a: &Analysis, style: Style, verbose: bool) -> String {
    let mut s = String::new();
    s.push_str(&header(a, style));
    s.push_str(&format!(
        "  {}  {}  {}\n",
        style.bold("输入"),
        a.input.display(),
        style.dim(&bytes_human(a.source_bytes))
    ));
    s.push_str(&stage_lines(a, style));

    // Metadata provenance — which field came from where.
    s.push_str(&format!("\n  {}\n", style.bold("元数据来源")));
    let m = &a.book.meta;
    let src = |o: Option<crate::meta::Source>| {
        o.map(|s| s.label().to_string())
            .unwrap_or_else(|| "—".into())
    };
    s.push_str(&format!(
        "    书名    {}  {}\n",
        m.title_or_default(),
        style.dim(&src(a.meta.title))
    ));
    s.push_str(&format!(
        "    作者    {}  {}\n",
        m.author_or_default(),
        style.dim(&src(a.meta.author))
    ));
    s.push_str(&format!(
        "    语言    {}  {}\n",
        m.language_or_default(),
        style.dim(&src(a.meta.language))
    ));
    if let Some(d) = &m.description {
        let first: String = d.chars().take(50).collect();
        s.push_str(&format!(
            "    简介    {}{}\n",
            first,
            if d.chars().count() > 50 { "…" } else { "" }
        ));
    }
    if !m.subjects.is_empty() {
        s.push_str(&format!("    标签    {}\n", m.subjects.join(" / ")));
    }
    s.push_str(&format!(
        "    标识    {}\n",
        m.identifier.as_deref().unwrap_or("—")
    ));

    // Encoding candidates.
    if verbose && !a.encoding.candidates.is_empty() {
        s.push_str(&format!("\n  {}\n", style.bold("编码候选")));
        for c in a.encoding.candidates.iter().take(5) {
            s.push_str(&format!(
                "    {:<12} 得分 {:.3}  替换字符 {}\n",
                c.label, c.score, c.replacements
            ));
        }
    }

    // Pattern scoring — the part that explains chapter detection.
    s.push_str(&format!("\n  {}\n", style.bold("章节模式打分")));
    for c in a
        .detect
        .candidates
        .iter()
        .take(if verbose { 20 } else { 6 })
    {
        let mark = if Some(&c.id) == a.detect.chapter_pattern.as_ref() {
            style.green("✔")
        } else {
            " ".to_string()
        };
        let note = match &c.rejected {
            Some(r) => style.dim(&format!("已排除：{r}")),
            None => style.dim(&format!(
                "序号连续度 {:.0}%  平均 {} 字",
                c.monotonic * 100.0,
                thousands(c.avg_chars as u64)
            )),
        };
        s.push_str(&format!(
            "   {mark} {:<16} {:>5} 处  得分 {:.3}  {note}\n",
            c.id, c.matches, c.score
        ));
    }

    // What was deleted.
    if !a.clean.ads.is_empty() {
        s.push_str(&format!("\n  {}\n", style.bold("被清除的行")));
        for ad in a.clean.ads.iter().take(if verbose { 30 } else { 8 }) {
            s.push_str(&format!(
                "    {:>5}×  {}  {}\n",
                ad.count,
                ad.sample,
                style.dim(ad.reason.label())
            ));
        }
        if a.clean.ads.len() > 8 && !verbose {
            s.push_str(&style.dim(&format!(
                "    … 另有 {} 类，用 -v 查看\n",
                a.clean.ads.len() - 8
            )));
        }
    }

    // Structure preview.
    s.push_str(&format!("\n  {}\n", style.bold("结构预览")));
    let mut shown = 0usize;
    for volume in &a.book.volumes {
        if let Some(t) = &volume.title {
            s.push_str(&format!("    {} {}\n", style.cyan("▸"), style.bold(t)));
        }
        for chapter in &volume.chapters {
            if shown >= if verbose { 200 } else { 12 } {
                break;
            }
            let kind = match chapter.kind {
                ChapterKind::Front | ChapterKind::Preface => "前",
                ChapterKind::Back => "后",
                ChapterKind::Synthetic => "切",
                ChapterKind::Numbered => "  ",
            };
            s.push_str(&format!(
                "      {} {:<34} {}\n",
                style.dim(kind),
                chapter.title.chars().take(30).collect::<String>(),
                style.dim(&format!("{} 字", thousands(chapter.char_count() as u64)))
            ));
            shown += 1;
        }
    }
    let total = a.book.chapter_count();
    if shown < total {
        s.push_str(&style.dim(&format!("      … 共 {total} 章，用 -v 查看更多\n")));
    }

    s.push_str(&warnings(a, style));
    s
}

/// Machine-readable report for scripting and CI.
pub fn conversion_json(c: &Conversion) -> serde_json::Value {
    let a = &c.analysis;
    json!({
        "input": a.input.to_string_lossy(),
        "source_bytes": a.source_bytes,
        "encoding": {
            "label": a.encoding.label,
            "confidence": a.encoding.confidence,
            "replacements": a.encoding.replacements,
            "from_bom": a.encoding.from_bom,
        },
        "metadata": {
            "title": a.book.meta.title,
            "author": a.book.meta.author,
            "language": a.book.meta.language,
            "series": a.book.meta.series,
            "series_index": a.book.meta.series_index,
            "subjects": a.book.meta.subjects,
            "identifier": a.book.meta.identifier,
        },
        "clean": {
            "hard_wrapped": a.clean.hard_wrapped,
            "wrap_column": a.clean.wrap_column,
            "joined_lines": a.clean.joined_lines,
            "removed_ad_lines": a.clean.removed_ad_lines(),
            "ad_classes": a.clean.ads.len(),
            "blank_lines_collapsed": a.clean.blank_lines_collapsed,
        },
        "structure": {
            "chapter_pattern": a.detect.chapter_pattern,
            "volume_pattern": a.detect.volume_pattern,
            "volumes": a.book.named_volumes().count(),
            "chapters": a.book.chapter_count(),
            "specials": a.detect.specials,
            "characters": a.book.char_count(),
            "fallback_used": a.detect.fallback_used,
            "numbering_gaps": a.detect.numbering_gaps,
            "score": a.detect.score,
        },
        "scrape": a.scrape.as_ref().map(|sc| json!({
            "source": sc.source,
            "url": sc.url,
            "matched_title": sc.matched_title,
            "matched_author": sc.matched_author,
            "score": sc.score,
            "filled": sc.filled,
            "official_chapters": sc.official_chapters,
            "cover_downloaded": sc.cover_downloaded,
            "titles": sc.titles.as_ref().map(|t| json!({
                "matched": t.matched,
                "eligible": t.eligible,
                "applied": t.applied,
                "ratio": t.ratio,
                "run": t.run,
                "skipped": t.skipped,
            })),
            "warnings": sc.warnings,
            "error": sc.error,
            "candidates": sc.candidates.iter().map(|c| json!({
                "id": c.id, "title": c.title, "author": c.author,
                "words": c.words, "score": c.score, "url": c.url,
            })).collect::<Vec<_>>(),
        })),
        "outputs": c.outputs.iter().map(|o| json!({
            "path": o.epub.path.to_string_lossy(),
            "bytes": o.epub.bytes,
            "skipped": o.skipped,
            "errors": o.validation.as_ref().map(|v| v.errors()),
            "warnings": o.validation.as_ref().map(|v| v.warnings()),
            "issues": o.validation.as_ref().map(|v| v.issues.iter().map(|i| json!({
                "severity": match i.severity { Severity::Error => "error", Severity::Warning => "warning" },
                "message": i.message,
            })).collect::<Vec<_>>()),
        })).collect::<Vec<_>>(),
        "elapsed_ms": c.elapsed.as_millis() as u64,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_thousands() {
        assert_eq!(thousands(0), "0");
        assert_eq!(thousands(999), "999");
        assert_eq!(thousands(1234), "1,234");
        assert_eq!(thousands(1234567), "1,234,567");
    }

    #[test]
    fn formats_bytes() {
        assert_eq!(bytes_human(512), "512 B");
        assert_eq!(bytes_human(2048), "2.0 KB");
        assert_eq!(bytes_human(5 * 1024 * 1024), "5.0 MB");
    }

    #[test]
    fn plain_style_emits_no_ansi() {
        let s = Style::plain();
        assert_eq!(s.green("x"), "x");
        assert!(!s.bold("x").contains('\x1b'));
    }
}
