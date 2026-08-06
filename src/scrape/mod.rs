//! Online metadata lookup ("刮削").
//!
//! The flow mirrors what media scrapers (Calibre, Jellyfin, tinyMediaManager)
//! have settled on:
//!
//! ```text
//! txt ─▶ 书名/作者 ─▶ search ─▶ 候选列表 ─▶ 打分/确认 ─▶ id ─▶ fetch ─▶ 元数据 + 官方目录
//!                                                   ▲
//!                        直接给 URL 时从这里切入 ────┘
//! ```
//!
//! Two deliberate constraints:
//!
//! * **Metadata only.** Chapter *content* is never requested — that is
//!   copyrighted text. Only titles, blurbs, tags and cover images are read.
//! * **No bot-detection circumvention.** Providers are limited to endpoints
//!   that serve ordinary server-rendered HTML to a normal client. If a site
//!   starts challenging requests, the provider fails and the conversion falls
//!   back to local inference rather than trying to work around it.

pub mod http;
pub mod og;
pub mod qidian;

use anyhow::{bail, Result};

use crate::book::Metadata;

/// A search hit, before the user (or the scorer) has picked one.
#[derive(Debug, Clone, Default)]
pub struct Candidate {
    pub id: String,
    pub url: String,
    pub title: String,
    pub author: Option<String>,
    pub category: Option<String>,
    pub sub_category: Option<String>,
    /// Free text as the site presents it, e.g. `完结` / `连载中`.
    pub status: Option<String>,
    /// Free text, e.g. `533.23万字`.
    pub words: Option<String>,
    pub description: Option<String>,
    pub cover_url: Option<String>,
    pub update_date: Option<String>,
    /// Filled in by [`score_candidates`].
    pub score: f32,
}

impl Candidate {
    /// Word count in characters, parsed from the site's display string.
    pub fn word_count(&self) -> Option<u64> {
        let s = self.words.as_ref()?;
        let digits: String = s
            .chars()
            .take_while(|c| c.is_ascii_digit() || *c == '.')
            .collect();
        let n: f64 = digits.parse().ok()?;
        let mult = if s.contains('万') {
            10_000.0
        } else if s.contains('亿') {
            100_000_000.0
        } else {
            1.0
        };
        Some((n * mult) as u64)
    }
}

/// One entry of the site's authoritative table of contents.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OfficialChapter {
    /// Volume heading this entry sits under, when the site groups them.
    pub volume: Option<String>,
    /// Ordinal parsed from the title, when it has one.
    pub number: Option<u64>,
    /// Full heading text as the site presents it, e.g. `第一章 陨落的天才`.
    pub title: String,
}

/// Everything a provider managed to retrieve for one book.
#[derive(Debug, Clone, Default)]
pub struct Scraped {
    pub source: String,
    pub url: String,
    pub title: Option<String>,
    pub author: Option<String>,
    pub description: Option<String>,
    pub tags: Vec<String>,
    pub status: Option<String>,
    pub cover_url: Option<String>,
    pub update_date: Option<String>,
    /// Empty when the provider could not read a catalogue.
    pub chapters: Vec<OfficialChapter>,
}

impl Scraped {
    /// Fold the scraped fields into a [`Metadata`], leaving anything the
    /// scraper did not find untouched.
    pub fn to_metadata(&self) -> Metadata {
        let mut m = Metadata {
            title: self.title.clone(),
            author: self.author.clone(),
            description: self.description.clone(),
            ..Default::default()
        };
        m.subjects = self.tags.clone();
        // Serialised fiction has no publication date; the last update is the
        // closest honest equivalent and is what libraries sort by.
        if let Some(d) = &self.update_date {
            m.date = Some(d.split_whitespace().next().unwrap_or(d).to_string());
        }
        m
    }
}

/// A source of book metadata.
pub trait Provider {
    fn name(&self) -> &'static str;

    /// Look up candidates by title, optionally narrowed by author.
    fn search(&self, title: &str, author: Option<&str>) -> Result<Vec<Candidate>>;

    /// Retrieve everything known about one book.
    fn fetch(&self, id: &str) -> Result<Scraped>;

    /// Recognise a book URL belonging to this provider and return its id.
    fn id_from_url(&self, url: &str) -> Option<String>;
}

/// Registry of built-in providers, in preference order.
pub fn providers() -> Vec<Box<dyn Provider>> {
    vec![Box::new(qidian::Qidian)]
}

/// Resolve a book URL to `(provider, id)`.
///
/// Falls back to the generic Open Graph provider, which works on any site that
/// implements the `og:novel:*` tags — that includes most Chinese fiction sites.
pub fn resolve_url(url: &str) -> Result<(Box<dyn Provider>, String)> {
    for p in providers() {
        if let Some(id) = p.id_from_url(url) {
            return Ok((p, id));
        }
    }
    if url.starts_with("http://") || url.starts_with("https://") {
        return Ok((Box::new(og::OpenGraph), url.to_string()));
    }
    bail!("无法识别的链接：{url}")
}

/// Normalise a title for comparison: strip decorations, punctuation and case.
pub fn normalize_title(s: &str) -> String {
    s.chars()
        .filter(|c| {
            !c.is_whitespace()
                && !matches!(
                    c,
                    '《' | '》'
                        | '「'
                        | '」'
                        | '『'
                        | '』'
                        | '('
                        | ')'
                        | '（'
                        | '）'
                        | '['
                        | ']'
                        | '【'
                        | '】'
                        | '-'
                        | '_'
                        | '·'
                        | '.'
                        | '~'
                )
        })
        .flat_map(|c| c.to_lowercase())
        .collect()
}

/// Score candidates against what we know locally and sort best-first.
///
/// The author is weighted as heavily as the title on purpose: web fiction has
/// enormous title collision, but "same title *and* same author" essentially
/// never collides.
pub fn score_candidates(
    candidates: &mut [Candidate],
    title: &str,
    author: Option<&str>,
    local_chars: Option<u64>,
) {
    let want_title = normalize_title(title);
    let want_author = author.map(normalize_title);

    for c in candidates.iter_mut() {
        let mut score = 0.0f32;

        let got_title = normalize_title(&c.title);
        if got_title == want_title {
            score += 45.0;
        } else if got_title.contains(&want_title) || want_title.contains(&got_title) {
            score += 25.0;
        }

        match (&want_author, c.author.as_ref().map(|a| normalize_title(a))) {
            (Some(w), Some(g)) if *w == g => score += 45.0,
            (Some(w), Some(g)) if g.contains(w.as_str()) || w.contains(&g) => score += 25.0,
            // Unknown local author is not evidence against the candidate.
            (None, _) => score += 12.0,
            _ => {}
        }

        // Word count is a weak but useful tiebreaker between same-titled books.
        if let (Some(local), Some(remote)) = (local_chars, c.word_count()) {
            if local > 0 && remote > 0 {
                let ratio = local.min(remote) as f32 / local.max(remote) as f32;
                score += if ratio > 0.8 {
                    15.0
                } else if ratio > 0.5 {
                    6.0
                } else {
                    -10.0
                };
            }
        }

        c.score = score;
    }

    candidates.sort_by(|a, b| {
        b.score
            .partial_cmp(&a.score)
            .unwrap_or(std::cmp::Ordering::Equal)
    });
}

/// Score at or above which a candidate is accepted without asking.
pub const AUTO_ACCEPT: f32 = 80.0;
/// Score below which a candidate is not even offered.
pub const MIN_PLAUSIBLE: f32 = 50.0;

#[cfg(test)]
mod tests {
    use super::*;

    fn cand(title: &str, author: &str, words: &str) -> Candidate {
        Candidate {
            id: "1".into(),
            title: title.into(),
            author: Some(author.into()),
            words: Some(words.into()),
            ..Default::default()
        }
    }

    #[test]
    fn word_count_parsing() {
        assert_eq!(cand("x", "y", "533.23万字").word_count(), Some(5_332_300));
        assert_eq!(cand("x", "y", "1200字").word_count(), Some(1200));
        assert_eq!(cand("x", "y", "1.2亿字").word_count(), Some(120_000_000));
    }

    #[test]
    fn title_normalisation() {
        assert_eq!(normalize_title("《斗破 苍穹》"), "斗破苍穹");
        assert_eq!(normalize_title("Dou-Po_Cang.Qiong"), "doupocangqiong");
    }

    #[test]
    fn exact_title_and_author_auto_accepts() {
        let mut v = vec![cand("斗破苍穹", "天蚕土豆", "533.23万字")];
        score_candidates(&mut v, "斗破苍穹", Some("天蚕土豆"), Some(5_300_000));
        assert!(v[0].score >= AUTO_ACCEPT, "score was {}", v[0].score);
    }

    #[test]
    fn same_title_different_author_ranks_below() {
        let mut v = vec![
            cand("斗破苍穹", "李四", "10万字"),
            cand("斗破苍穹", "天蚕土豆", "533.23万字"),
        ];
        score_candidates(&mut v, "斗破苍穹", Some("天蚕土豆"), Some(5_300_000));
        assert_eq!(v[0].author.as_deref(), Some("天蚕土豆"));
        assert!(v[1].score < MIN_PLAUSIBLE, "impostor scored {}", v[1].score);
    }

    #[test]
    fn unknown_local_author_still_ranks_by_title() {
        let mut v = vec![
            cand("别的书", "某人", "5万字"),
            cand("斗破苍穹", "天蚕土豆", "533万字"),
        ];
        score_candidates(&mut v, "斗破苍穹", None, None);
        assert_eq!(v[0].title, "斗破苍穹");
        assert!(v[0].score >= MIN_PLAUSIBLE);
    }

    #[test]
    fn length_mismatch_lowers_the_score_but_never_vetoes_an_exact_match() {
        // A half-downloaded TXT is extremely common in this corpus, so an exact
        // title *and* author match still identifies the right book — the word
        // count is only ever a tiebreaker.
        let mut close = vec![cand("斗破苍穹", "天蚕土豆", "533.23万字")];
        let mut far = vec![cand("斗破苍穹", "天蚕土豆", "3万字")];
        score_candidates(&mut close, "斗破苍穹", Some("天蚕土豆"), Some(5_300_000));
        score_candidates(&mut far, "斗破苍穹", Some("天蚕土豆"), Some(5_300_000));
        assert!(far[0].score < close[0].score);
        assert!(far[0].score >= AUTO_ACCEPT, "score was {}", far[0].score);
    }
}
