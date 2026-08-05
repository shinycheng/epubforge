//! The structured book model that sits between "a pile of text" and "an EPUB".
//!
//! Everything downstream (nav, NCX, spine, per-chapter XHTML) is generated from
//! this tree, which is exactly what a TXT file does *not* have and what makes an
//! EPUB worth producing.

use serde::{Deserialize, Serialize};

/// Book-level metadata. Every field is optional at parse time and filled in by
/// [`crate::meta`] from the filename, the text itself, config files, and CLI flags.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Metadata {
    pub title: Option<String>,
    /// Sort key for the title (`file-as`). Defaults to the title.
    pub title_sort: Option<String>,
    pub author: Option<String>,
    pub author_sort: Option<String>,
    /// BCP-47 tag. `zh-Hans` / `zh-Hant` matter: readers use it to pick line
    /// breaking rules and punctuation squeezing.
    pub language: Option<String>,
    pub description: Option<String>,
    pub publisher: Option<String>,
    pub series: Option<String>,
    pub series_index: Option<f32>,
    #[serde(alias = "tags")]
    pub subjects: Vec<String>,
    /// ISO-8601 date; defaults to the current UTC date.
    pub date: Option<String>,
    /// Stable identifier. Generated as a UUIDv4 when absent.
    pub identifier: Option<String>,
}

impl Metadata {
    pub fn title_or_default(&self) -> &str {
        self.title.as_deref().unwrap_or("未命名")
    }

    pub fn author_or_default(&self) -> &str {
        self.author.as_deref().unwrap_or("佚名")
    }

    pub fn language_or_default(&self) -> &str {
        self.language.as_deref().unwrap_or("zh-Hans")
    }

    /// Merge `other` into `self`, with `other` taking priority on every field
    /// it actually sets. Used to layer filename < content < config < CLI.
    pub fn overlay(&mut self, other: Metadata) {
        macro_rules! take {
            ($($f:ident),* $(,)?) => { $( if other.$f.is_some() { self.$f = other.$f; } )* };
        }
        take!(
            title,
            title_sort,
            author,
            author_sort,
            language,
            description,
            publisher,
            series,
            series_index,
            date,
            identifier
        );
        if !other.subjects.is_empty() {
            self.subjects = other.subjects;
        }
    }
}

/// A block of content inside a chapter. Keeping paragraphs and separators
/// distinct is what lets the CSS indent prose without indenting scene breaks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Block {
    /// A normal prose paragraph.
    Para(String),
    /// A scene break (`* * *`, `———`, a run of `※`, …).
    Separator,
    /// A verse / letter / quotation block, rendered without first-line indent.
    Verse(Vec<String>),
}

/// What kind of section a chapter is, so the nav and CSS can treat front and
/// back matter differently from numbered chapters.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ChapterKind {
    /// 第 N 章 — a numbered chapter.
    Numbered,
    /// 楔子 / 序章 / 引子 — front matter inside the body.
    Front,
    /// 番外 / 后记 / 完本感言 — back matter.
    Back,
    /// Text that appeared before any heading was found.
    Preface,
    /// Produced by the fallback splitter when no headings could be detected.
    Synthetic,
}

#[derive(Debug, Clone)]
pub struct Chapter {
    pub title: String,
    /// Parsed ordinal, when the heading carried one. Used to detect gaps.
    pub number: Option<u64>,
    pub kind: ChapterKind,
    pub blocks: Vec<Block>,
    /// Byte offset of the heading in the cleaned source, for diagnostics.
    pub source_line: usize,
}

impl Chapter {
    pub fn char_count(&self) -> usize {
        self.blocks
            .iter()
            .map(|b| match b {
                Block::Para(p) => p.chars().count(),
                Block::Separator => 0,
                Block::Verse(lines) => lines.iter().map(|l| l.chars().count()).sum(),
            })
            .sum()
    }

    pub fn is_empty(&self) -> bool {
        self.blocks.is_empty()
    }
}

/// A volume (第 N 卷 / 第 N 部). Books without volumes get a single unnamed one,
/// which the nav renders flat rather than as a one-item nesting level.
#[derive(Debug, Clone)]
pub struct Volume {
    pub title: Option<String>,
    pub number: Option<u64>,
    pub chapters: Vec<Chapter>,
}

impl Volume {
    pub fn unnamed(chapters: Vec<Chapter>) -> Self {
        Self {
            title: None,
            number: None,
            chapters,
        }
    }
}

#[derive(Debug, Clone)]
pub struct Book {
    pub meta: Metadata,
    pub volumes: Vec<Volume>,
}

impl Book {
    pub fn chapters(&self) -> impl Iterator<Item = &Chapter> {
        self.volumes.iter().flat_map(|v| v.chapters.iter())
    }

    pub fn chapter_count(&self) -> usize {
        self.volumes.iter().map(|v| v.chapters.len()).sum()
    }

    pub fn char_count(&self) -> usize {
        self.chapters().map(|c| c.char_count()).sum()
    }

    /// True when the book has real volume structure worth nesting in the nav.
    ///
    /// Unnamed volumes exist only to hold front/back matter that sits outside
    /// any volume, so they do not by themselves make this a multi-volume book.
    pub fn has_volumes(&self) -> bool {
        self.volumes.iter().any(|v| v.title.is_some())
    }

    /// Volumes that carry a real title.
    pub fn named_volumes(&self) -> impl Iterator<Item = (usize, &Volume)> {
        self.volumes
            .iter()
            .enumerate()
            .filter(|(_, v)| v.title.is_some())
    }
}
