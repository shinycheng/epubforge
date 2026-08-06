//! Align a local TXT's chapters against the site's authoritative catalogue and
//! adopt the official titles.
//!
//! The problem this solves: pirated TXT packs routinely carry damaged headings —
//! `第一章` with the title dropped, OCR typos, or a numbering scheme that lost
//! its subtitles entirely. The site knows the real titles.
//!
//! The problem it must *avoid*: a catalogue contains material the TXT does not
//! (作品相关, 感言, 番外), and ordinals are not globally unique — 斗破苍穹's
//! 新世界 volume restarts at 第一章, colliding with the main sequence.
//!
//! So the catalogue is first cut into **monotonically increasing runs**. The
//! collision disappears, because a run breaks exactly where the numbering
//! restarts. The run overlapping the local book best wins, and matching happens
//! by ordinal inside it. Unnumbered entries (感言, 番外) never join a run and so
//! can never be forced onto a local chapter.

use std::collections::HashMap;

use crate::book::{Book, ChapterKind};
use crate::scrape::OfficialChapter;

#[derive(Debug, Default, Clone)]
pub struct TitleAlignment {
    /// Titles actually replaced.
    pub applied: usize,
    /// Local chapters that found an official counterpart.
    pub matched: usize,
    /// Local chapters that carried an ordinal and were therefore eligible.
    pub eligible: usize,
    /// `matched / eligible`.
    pub ratio: f32,
    /// Ordinal span of the catalogue run that was used.
    pub run: Option<(u64, u64)>,
    /// Volume label the run mostly came from, for the report.
    pub run_volume: Option<String>,
    /// Set when alignment was refused; nothing was modified.
    pub skipped: Option<String>,
}

/// Minimum share of local chapters that must find an official title before the
/// alignment is trusted. Below this, the catalogue is probably a different book.
pub const DEFAULT_MIN_RATIO: f32 = 0.60;

/// Replace local chapter titles with the site's, where they correspond.
///
/// Returns without touching `book` if the correspondence is too weak.
pub fn apply_official_titles(
    book: &mut Book,
    official: &[OfficialChapter],
    min_ratio: f32,
) -> TitleAlignment {
    let mut report = TitleAlignment::default();

    let runs = monotonic_runs(official);
    if runs.is_empty() {
        report.skipped = Some("官方目录没有可用的章节序号".into());
        return report;
    }

    // Local chapters that carry an ordinal are what we can align on.
    let local: Vec<u64> = book
        .chapters()
        .filter(|c| matches!(c.kind, ChapterKind::Numbered))
        .filter_map(|c| c.number)
        .collect();
    report.eligible = local.len();
    if local.is_empty() {
        report.skipped = Some("本地未识别出带序号的章节，无法对齐".into());
        return report;
    }

    // Pick the run that covers the most local ordinals.
    let mut best: Option<(usize, &[OfficialChapter])> = None;
    for run in &runs {
        let map: HashMap<u64, ()> = run
            .iter()
            .filter_map(|c| c.number.map(|n| (n, ())))
            .collect();
        let hits = local.iter().filter(|n| map.contains_key(n)).count();
        if best.as_ref().map(|(h, _)| hits > *h).unwrap_or(true) {
            best = Some((hits, run));
        }
    }

    let Some((hits, run)) = best else {
        report.skipped = Some("官方目录与本地章节没有交集".into());
        return report;
    };

    report.matched = hits;
    report.ratio = hits as f32 / local.len() as f32;
    let numbers: Vec<u64> = run.iter().filter_map(|c| c.number).collect();
    report.run = numbers.first().zip(numbers.last()).map(|(a, b)| (*a, *b));
    report.run_volume = run.iter().find_map(|c| c.volume.clone());

    if report.ratio < min_ratio {
        report.skipped = Some(format!(
            "仅 {:.0}% 的本地章节能在官方目录中对上（低于阈值 {:.0}%），已放弃采用官方标题",
            report.ratio * 100.0,
            min_ratio * 100.0
        ));
        return report;
    }

    let by_number: HashMap<u64, &str> = run
        .iter()
        .filter_map(|c| c.number.map(|n| (n, c.title.as_str())))
        .collect();

    // Unnumbered official entries (楔子, 番外, 后记) are matched by name only,
    // and only when the name is unambiguous within the whole catalogue.
    let mut by_name: HashMap<String, Option<&str>> = HashMap::new();
    for c in official.iter().filter(|c| c.number.is_none()) {
        by_name
            .entry(normalize(&c.title))
            .and_modify(|e| *e = None) // ambiguous
            .or_insert(Some(c.title.as_str()));
    }

    for volume in &mut book.volumes {
        for chapter in &mut volume.chapters {
            let official_title = match chapter.kind {
                ChapterKind::Numbered => chapter.number.and_then(|n| by_number.get(&n)).copied(),
                ChapterKind::Front | ChapterKind::Back => {
                    by_name.get(&normalize(&chapter.title)).copied().flatten()
                }
                _ => None,
            };
            if let Some(t) = official_title {
                if t != chapter.title {
                    chapter.title = t.to_string();
                    report.applied += 1;
                }
            }
        }
    }

    report
}

/// Cut the catalogue into runs whose ordinals strictly increase.
///
/// Entries without an ordinal are skipped rather than breaking a run, so a
/// stray 感言 in the middle of the main sequence does not split it in two.
fn monotonic_runs(official: &[OfficialChapter]) -> Vec<&[OfficialChapter]> {
    let mut runs = Vec::new();
    let mut start = 0usize;
    let mut previous: Option<u64> = None;

    for (i, c) in official.iter().enumerate() {
        let Some(n) = c.number else { continue };
        if let Some(p) = previous {
            if n <= p {
                if i > start {
                    runs.push(&official[start..i]);
                }
                start = i;
            }
        }
        previous = Some(n);
    }
    if start < official.len() {
        runs.push(&official[start..]);
    }
    runs.retain(|r| r.iter().any(|c| c.number.is_some()));
    runs
}

fn normalize(s: &str) -> String {
    s.chars()
        .filter(|c| !c.is_whitespace() && !c.is_ascii_punctuation())
        .filter(|c| !matches!(c, '，' | '。' | '、' | '：' | '；' | '！' | '？' | '·'))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::book::{Block, Chapter, Metadata, Volume};

    fn official(items: &[(&str, &str)]) -> Vec<OfficialChapter> {
        items
            .iter()
            .map(|(vol, title)| OfficialChapter {
                volume: Some((*vol).into()),
                number: crate::scrape::qidian::leading_ordinal(title),
                title: (*title).to_string(),
            })
            .collect()
    }

    fn local(titles: &[(&str, Option<u64>, ChapterKind)]) -> Book {
        Book {
            meta: Metadata::default(),
            volumes: vec![Volume::unnamed(
                titles
                    .iter()
                    .map(|(t, n, k)| Chapter {
                        title: (*t).to_string(),
                        number: *n,
                        kind: *k,
                        blocks: vec![Block::Para("正文".into())],
                        source_line: 0,
                    })
                    .collect(),
            )],
        }
    }

    /// The catalogue that motivated the design: front matter with no ordinals,
    /// a long main sequence, and a trailing volume that restarts at 第一章.
    fn full_catalog() -> Vec<OfficialChapter> {
        official(&[
            ("作品相关", "上架感言"),
            ("作品相关", "封推感言"),
            ("正文", "第一章 陨落的天才"),
            ("正文", "第二章 斗气大陆"),
            ("正文", "第三章 客人"),
            ("VIP卷", "第四章 云岚宗"),
            ("VIP卷", "第五章 聚气散"),
            ("新世界", "第一章 五帝破空"),
            ("新世界", "萧炎云韵篇"),
        ])
    }

    #[test]
    fn adopts_official_titles_for_a_bare_local_txt() {
        // A TXT with nothing but 第N章 and no subtitles at all.
        let mut book = local(&[
            ("第一章", Some(1), ChapterKind::Numbered),
            ("第二章", Some(2), ChapterKind::Numbered),
            ("第三章", Some(3), ChapterKind::Numbered),
            ("第四章", Some(4), ChapterKind::Numbered),
            ("第五章", Some(5), ChapterKind::Numbered),
        ]);
        let r = apply_official_titles(&mut book, &full_catalog(), DEFAULT_MIN_RATIO);

        assert!(r.skipped.is_none(), "{:?}", r.skipped);
        assert_eq!(r.applied, 5);
        assert_eq!(r.matched, 5);
        assert_eq!(r.run, Some((1, 5)));
        let titles: Vec<&str> = book.chapters().map(|c| c.title.as_str()).collect();
        assert_eq!(titles[0], "第一章 陨落的天才");
        assert_eq!(titles[4], "第五章 聚气散");
    }

    #[test]
    fn restarting_volume_does_not_hijack_chapter_one() {
        let mut book = local(&[
            ("第一章", Some(1), ChapterKind::Numbered),
            ("第二章", Some(2), ChapterKind::Numbered),
            ("第三章", Some(3), ChapterKind::Numbered),
        ]);
        apply_official_titles(&mut book, &full_catalog(), DEFAULT_MIN_RATIO);
        let first = book.chapters().next().unwrap();
        assert_eq!(
            first.title, "第一章 陨落的天才",
            "must not take 新世界's 第一章 五帝破空"
        );
    }

    #[test]
    fn front_matter_the_txt_lacks_is_never_invented() {
        let mut book = local(&[
            ("第一章", Some(1), ChapterKind::Numbered),
            ("第二章", Some(2), ChapterKind::Numbered),
            ("第三章", Some(3), ChapterKind::Numbered),
        ]);
        apply_official_titles(&mut book, &full_catalog(), DEFAULT_MIN_RATIO);
        assert_eq!(book.chapter_count(), 3);
        assert!(!book.chapters().any(|c| c.title.contains("感言")));
    }

    #[test]
    fn unnumbered_local_sections_match_by_name() {
        let mut book = local(&[
            ("上架感言", None, ChapterKind::Front),
            ("第一章", Some(1), ChapterKind::Numbered),
            ("第二章", Some(2), ChapterKind::Numbered),
        ]);
        let r = apply_official_titles(&mut book, &full_catalog(), DEFAULT_MIN_RATIO);
        assert!(r.skipped.is_none());
        assert_eq!(book.chapters().next().unwrap().title, "上架感言");
    }

    #[test]
    fn refuses_when_the_catalogue_is_a_different_book() {
        let mut book = local(&[
            ("第九百章", Some(900), ChapterKind::Numbered),
            ("第九百零一章", Some(901), ChapterKind::Numbered),
            ("第九百零二章", Some(902), ChapterKind::Numbered),
        ]);
        let before: Vec<String> = book.chapters().map(|c| c.title.clone()).collect();
        let r = apply_official_titles(&mut book, &full_catalog(), DEFAULT_MIN_RATIO);

        assert!(r.skipped.is_some(), "should have refused");
        assert_eq!(r.applied, 0);
        let after: Vec<String> = book.chapters().map(|c| c.title.clone()).collect();
        assert_eq!(before, after, "nothing may be modified when refusing");
    }

    #[test]
    fn partial_overlap_above_threshold_still_applies() {
        // Local book is missing 第三章 — 4 of 5 present, ratio 1.0 of what exists.
        let mut book = local(&[
            ("第一章", Some(1), ChapterKind::Numbered),
            ("第二章", Some(2), ChapterKind::Numbered),
            ("第四章", Some(4), ChapterKind::Numbered),
            ("第五章", Some(5), ChapterKind::Numbered),
        ]);
        let r = apply_official_titles(&mut book, &full_catalog(), DEFAULT_MIN_RATIO);
        assert!(r.skipped.is_none());
        assert_eq!(r.applied, 4);
    }

    #[test]
    fn already_correct_titles_are_not_counted_as_changes() {
        let mut book = local(&[
            ("第一章 陨落的天才", Some(1), ChapterKind::Numbered),
            ("第二章 斗气大陆", Some(2), ChapterKind::Numbered),
            ("第三章 客人", Some(3), ChapterKind::Numbered),
        ]);
        let r = apply_official_titles(&mut book, &full_catalog(), DEFAULT_MIN_RATIO);
        assert_eq!(r.matched, 3);
        assert_eq!(r.applied, 0, "identical titles are not rewrites");
    }

    #[test]
    fn runs_split_where_numbering_restarts() {
        let catalog = full_catalog();
        let runs = monotonic_runs(&catalog);
        assert_eq!(runs.len(), 2, "main sequence and 新世界");
        let first: Vec<u64> = runs[0].iter().filter_map(|c| c.number).collect();
        assert_eq!(first, vec![1, 2, 3, 4, 5]);
        let second: Vec<u64> = runs[1].iter().filter_map(|c| c.number).collect();
        assert_eq!(second, vec![1]);
    }

    #[test]
    fn stray_unnumbered_entry_does_not_split_a_run() {
        let cat = official(&[
            ("正文", "第一章 甲"),
            ("正文", "作者的话"),
            ("正文", "第二章 乙"),
        ]);
        let runs = monotonic_runs(&cat);
        assert_eq!(runs.len(), 1);
    }
}
