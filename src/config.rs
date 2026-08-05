//! Configuration: built-in profiles, `epubforge.toml`, and the layering rules.
//!
//! Priority, lowest to highest: profile defaults < config file < CLI flags.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

use crate::book::Metadata;

/// A three-state switch for heuristics that can be forced on or off.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AutoFlag {
    /// Decide from the text itself.
    #[default]
    Auto,
    Always,
    Never,
}

impl AutoFlag {
    pub fn resolve(self, detected: bool) -> bool {
        match self {
            AutoFlag::Auto => detected,
            AutoFlag::Always => true,
            AutoFlag::Never => false,
        }
    }
}

/// Target for Simplified/Traditional conversion.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Variant {
    #[default]
    None,
    /// Simplified (generic).
    Hans,
    /// Traditional (generic).
    Hant,
    /// Traditional, Taiwan vocabulary.
    Tw,
    /// Traditional, Hong Kong vocabulary.
    Hk,
    /// Simplified, Mainland vocabulary.
    Cn,
}

/// What to do when no chapter headings can be detected at all.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Fallback {
    /// Split into fixed-size synthetic chapters so the reader still paginates well.
    #[default]
    Split,
    /// Emit the whole book as one chapter.
    Single,
    /// Refuse to produce an EPUB — useful in scripted batch runs.
    Fail,
}

/// Built-in presets. `webnovel` is the default because that is where the
/// dirtiest input lives.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Profile {
    /// Serialised web fiction: hard-wrapped, ad-ridden, 卷/章 structure.
    #[default]
    Webnovel,
    /// Published prose: conservative cleaning, keep the author's line breaks.
    Published,
    /// Illustrated light novels: keep images, expect 插图 markers.
    Lightnovel,
    /// Touch nothing but the structure.
    Raw,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct CleanConfig {
    /// Re-join lines that were hard-wrapped at a fixed column.
    pub join_hard_wraps: AutoFlag,
    /// Remove site watermarks, "求推荐票", QQ groups, download URLs, …
    pub strip_ads: bool,
    /// Extra regexes treated as advertising.
    pub extra_ad_patterns: Vec<String>,
    /// Regexes that must never be treated as advertising.
    pub keep_patterns: Vec<String>,
    /// A short line repeated in at least this fraction of chapters is an ad.
    pub ad_frequency_threshold: f32,
    /// Normalise ellipses, dashes, quotes and full/half-width punctuation.
    pub normalize_punctuation: bool,
    /// Collapse runs of blank lines down to this many.
    pub max_blank_lines: usize,
    /// Recognise `* * *`, `———`, `※※※` as scene separators.
    pub detect_separators: bool,
    /// Simplified/Traditional conversion target.
    pub convert: Variant,
}

impl Default for CleanConfig {
    fn default() -> Self {
        Self {
            join_hard_wraps: AutoFlag::Auto,
            strip_ads: true,
            extra_ad_patterns: Vec::new(),
            keep_patterns: Vec::new(),
            ad_frequency_threshold: 0.25,
            normalize_punctuation: true,
            max_blank_lines: 1,
            detect_separators: true,
            convert: Variant::None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct DetectConfig {
    /// Look for 第 N 卷 / 第 N 部 and build a two-level table of contents.
    pub volumes: bool,
    /// Additional chapter-heading regexes, tried alongside the built-ins.
    pub extra_chapter_patterns: Vec<String>,
    /// Additional volume-heading regexes.
    pub extra_volume_patterns: Vec<String>,
    /// Use only the user's patterns and ignore the built-in library.
    pub replace_builtin_patterns: bool,
    /// A heading line wider than this (in display columns) is prose, not a heading.
    pub max_heading_width: usize,
    /// Reject a pattern whose average chapter is shorter than this.
    pub min_chapter_chars: usize,
    pub fallback: Fallback,
    /// Target size of synthetic chapters when `fallback = "split"`.
    pub fallback_chars: usize,
}

impl Default for DetectConfig {
    fn default() -> Self {
        Self {
            volumes: true,
            extra_chapter_patterns: Vec::new(),
            extra_volume_patterns: Vec::new(),
            replace_builtin_patterns: false,
            max_heading_width: 60,
            min_chapter_chars: 150,
            fallback: Fallback::Split,
            fallback_chars: 8000,
        }
    }
}

/// How the cover image is produced.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CoverMode {
    /// Generate one from the title and author.
    #[default]
    Auto,
    /// No cover at all.
    None,
    /// Use this image file.
    File(PathBuf),
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct OutputConfig {
    /// Output directory. Defaults to the input file's directory.
    pub dir: Option<PathBuf>,
    /// Filename template. Placeholders: `{title}` `{author}` `{series}`
    /// `{series_index}` `{stem}`.
    pub filename: String,
    pub cover: CoverMode,
    /// Replace the built-in stylesheet entirely.
    pub css: Option<PathBuf>,
    /// Appended after the built-in stylesheet.
    pub extra_css: Option<String>,
    /// Also emit `toc.ncx` and an OPF `<guide>` so EPUB 2 readers work.
    pub epub2_compat: bool,
    /// Emit a title page as the first content document.
    pub title_page: bool,
    /// Write one EPUB per volume instead of a single file.
    pub split_volumes: bool,
}

impl Default for OutputConfig {
    fn default() -> Self {
        Self {
            dir: None,
            filename: "{title} - {author}".into(),
            cover: CoverMode::Auto,
            css: None,
            extra_css: None,
            epub2_compat: true,
            title_page: true,
            split_volumes: false,
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    pub profile: Profile,
    pub meta: Metadata,
    pub clean: CleanConfig,
    pub detect: DetectConfig,
    pub output: OutputConfig,
}

impl Config {
    /// Defaults for a profile, before any file or flag is applied.
    pub fn for_profile(profile: Profile) -> Self {
        let mut c = Config {
            profile,
            ..Default::default()
        };
        match profile {
            Profile::Webnovel => {}
            Profile::Published => {
                c.clean.join_hard_wraps = AutoFlag::Never;
                c.clean.ad_frequency_threshold = 0.6;
                c.detect.fallback = Fallback::Single;
            }
            Profile::Lightnovel => {
                c.clean.join_hard_wraps = AutoFlag::Auto;
                c.detect.min_chapter_chars = 80;
            }
            Profile::Raw => {
                c.clean.join_hard_wraps = AutoFlag::Never;
                c.clean.strip_ads = false;
                c.clean.normalize_punctuation = false;
                c.clean.detect_separators = false;
                c.clean.max_blank_lines = 2;
            }
        }
        c
    }

    /// Load a config file, applying it on top of its declared profile.
    pub fn load(path: &Path) -> Result<Self> {
        let raw = std::fs::read_to_string(path)
            .with_context(|| format!("reading config {}", path.display()))?;
        let value: toml::Value =
            toml::from_str(&raw).with_context(|| format!("parsing config {}", path.display()))?;
        let merged: Config = value
            .clone()
            .try_into()
            .with_context(|| format!("parsing config {}", path.display()))?;

        // Profile defaults sit *underneath* the file, so a section the user did
        // not write must keep its profile value rather than the struct default.
        // Serde cannot express that, so the presence of each table is checked
        // against the parsed document.
        let present = |key: &str| value.get(key).is_some();
        let base = Config::for_profile(merged.profile);

        Ok(Config {
            profile: merged.profile,
            meta: merged.meta,
            clean: if present("clean") {
                merged.clean
            } else {
                base.clean
            },
            detect: if present("detect") {
                merged.detect
            } else {
                base.detect
            },
            output: if present("output") {
                merged.output
            } else {
                base.output
            },
        })
    }

    /// Look for `epubforge.toml`, then `<stem>.epubforge.toml`, next to the input.
    pub fn discover(input: &Path) -> Option<PathBuf> {
        let dir = input.parent()?;
        let stem = input.file_stem()?.to_string_lossy().to_string();
        let candidates = [
            dir.join(format!("{stem}.epubforge.toml")),
            dir.join("epubforge.toml"),
        ];
        candidates.into_iter().find(|p| p.is_file())
    }

    pub fn example_toml() -> &'static str {
        include_str!("../assets/epubforge.example.toml")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn load_str(toml_src: &str) -> Config {
        let dir = std::env::temp_dir().join(format!(
            "epubforge-cfg-{}",
            toml_src.len() * 31 + toml_src.as_bytes().first().copied().unwrap_or(0) as usize
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("epubforge.toml");
        std::fs::write(&path, toml_src).unwrap();
        let cfg = Config::load(&path).unwrap();
        std::fs::remove_dir_all(&dir).ok();
        cfg
    }

    #[test]
    fn shipped_example_is_valid() {
        let cfg = load_str(Config::example_toml());
        assert_eq!(cfg.profile, Profile::Webnovel);
        assert_eq!(cfg.output.filename, "{title} - {author}");
    }

    #[test]
    fn profile_defaults_survive_sections_the_user_did_not_write() {
        // `published` turns hard-wrap joining off; writing only [meta] must not
        // silently restore the struct default of "auto".
        let cfg = load_str("profile = \"published\"\n\n[meta]\ntitle = \"x\"\n");
        assert_eq!(cfg.clean.join_hard_wraps, AutoFlag::Never);
        assert_eq!(cfg.detect.fallback, Fallback::Single);
        assert_eq!(cfg.meta.title.as_deref(), Some("x"));
    }

    #[test]
    fn an_explicit_section_wins_over_the_profile() {
        let cfg = load_str("profile = \"published\"\n\n[clean]\njoin_hard_wraps = \"always\"\n");
        assert_eq!(cfg.clean.join_hard_wraps, AutoFlag::Always);
        // Untouched sections still follow the profile.
        assert_eq!(cfg.detect.fallback, Fallback::Single);
    }

    #[test]
    fn cover_file_variant_round_trips() {
        let cfg = load_str("[output]\ncover = { file = \"cover.jpg\" }\n");
        assert_eq!(
            cfg.output.cover,
            CoverMode::File(PathBuf::from("cover.jpg"))
        );
    }

    #[test]
    fn unknown_keys_are_rejected_rather_than_silently_ignored() {
        let dir = std::env::temp_dir().join("epubforge-cfg-bad");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("epubforge.toml");
        std::fs::write(&path, "[clean]\nstrip_adds = true\n").unwrap();
        assert!(Config::load(&path).is_err());
        std::fs::remove_dir_all(&dir).ok();
    }
}
