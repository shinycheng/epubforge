//! epubforge — turn messy TXT novels into proper EPUB 3.
//!
//! The pipeline, in order:
//!
//! ```text
//! bytes ──▶ decode ──▶ infer metadata ──▶ clean ──▶ detect structure ──▶ write ──▶ validate
//!           (encoding)   (meta)          (clean)     (detect)          (epub)   (validate)
//! ```
//!
//! Each stage returns a report as well as its output, so `epubforge inspect`
//! can explain every decision without running the conversion.

pub mod book;
pub mod clean;
pub mod config;
pub mod cover;
pub mod detect;
pub mod encoding;
pub mod epub;
pub mod meta;
pub mod report;
pub mod util;
pub mod validate;

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use anyhow::{bail, Context, Result};
use uuid::Uuid;

use crate::book::{Book, Metadata, Volume};
use crate::config::{Config, CoverMode};
use crate::epub::EpubOutput;
use crate::validate::ValidationReport;

#[derive(Debug, Clone, Default)]
pub struct ConvertOptions {
    /// Force a specific input encoding instead of detecting one.
    pub forced_encoding: Option<String>,
    /// Re-open and check the written file.
    pub validate: bool,
    /// Additionally shell out to `epubcheck` when it is on `PATH`.
    pub epubcheck: bool,
    /// Overwrite an existing output file.
    pub force: bool,
}

/// Everything learned about the input without writing anything.
pub struct Analysis {
    pub input: PathBuf,
    pub source_bytes: u64,
    pub encoding: encoding::Decoded,
    pub clean: clean::CleanReport,
    pub detect: detect::DetectReport,
    pub meta: meta::MetaReport,
    pub book: Book,
    /// Characters remaining after cleaning.
    pub clean_chars: usize,
}

pub struct Output {
    pub epub: EpubOutput,
    pub validation: Option<ValidationReport>,
    pub epubcheck: Option<String>,
    pub skipped: bool,
}

pub struct Conversion {
    pub analysis: Analysis,
    pub outputs: Vec<Output>,
    pub elapsed: Duration,
}

/// Read, decode, clean and structure the input — without producing a file.
pub fn analyze(path: &Path, cfg: &Config, forced_encoding: Option<&str>) -> Result<Analysis> {
    let bytes = std::fs::read(path).with_context(|| format!("reading {}", path.display()))?;
    let source_bytes = bytes.len() as u64;
    if bytes.is_empty() {
        bail!("{} is empty", path.display());
    }

    let decoded = encoding::decode(&bytes, forced_encoding)?;
    let text = clean::normalize_newlines(&decoded.text);

    // Metadata is read from the raw head, before cleaning renumbers the lines.
    let (inferred, meta_report) = meta::infer(path, &text);

    // Drop the scraper header so it does not become a bogus first chapter.
    let body: String = if meta_report.header_lines > 0 {
        text.lines()
            .skip(meta_report.header_lines)
            .collect::<Vec<_>>()
            .join("\n")
    } else {
        text
    };

    let (cleaned, clean_report) = clean::clean(&body, &cfg.clean);
    let clean_chars = cleaned.chars().count();
    let (volumes, detect_report) = detect::detect(&cleaned, &cfg.detect);

    if volumes.is_empty() || volumes.iter().all(|v| v.chapters.is_empty()) {
        bail!(
            "{} 未能切分出任何章节（fallback = \"fail\"）",
            path.display()
        );
    }

    let mut merged = inferred;
    merged.overlay(cfg.meta.clone());
    ensure_identifier(&mut merged);

    Ok(Analysis {
        input: path.to_path_buf(),
        source_bytes,
        encoding: decoded,
        clean: clean_report,
        detect: detect_report,
        meta: meta_report,
        book: Book {
            meta: merged,
            volumes,
        },
        clean_chars,
    })
}

/// A book converted twice should keep the same identity in the reader's library,
/// so the identifier is derived from title+author rather than being random.
fn ensure_identifier(meta: &mut Metadata) {
    if meta.identifier.is_some() {
        return;
    }
    let seed = format!(
        "epubforge:{}:{}",
        meta.title.as_deref().unwrap_or(""),
        meta.author.as_deref().unwrap_or("")
    );
    let uuid = Uuid::new_v5(&Uuid::NAMESPACE_URL, seed.as_bytes());
    meta.identifier = Some(format!("urn:uuid:{uuid}"));
}

/// Run the full conversion and write one or more `.epub` files.
pub fn convert(path: &Path, cfg: &Config, opts: &ConvertOptions) -> Result<Conversion> {
    let start = Instant::now();
    let analysis = analyze(path, cfg, opts.forced_encoding.as_deref())?;

    let out_dir = cfg
        .output
        .dir
        .clone()
        .or_else(|| path.parent().map(|p| p.to_path_buf()))
        .unwrap_or_else(|| PathBuf::from("."));
    let stem = path
        .file_stem()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_default();

    let books = if cfg.output.split_volumes && analysis.book.has_volumes() {
        split_volumes(&analysis.book)
    } else {
        vec![analysis.book.clone()]
    };

    let mut outputs = Vec::new();
    for book in &books {
        let name = epub::render_filename(&cfg.output.filename, book, &stem);
        let target = out_dir.join(format!("{name}.epub"));

        if target.exists() && !opts.force {
            outputs.push(Output {
                epub: EpubOutput {
                    path: target,
                    bytes: 0,
                    entries: 0,
                },
                validation: None,
                epubcheck: None,
                skipped: true,
            });
            continue;
        }

        let cover = cover::build(&book.meta, &cfg.output.cover)?;
        let written = epub::write_epub(book, &cfg.output, cover.as_ref(), &target)?;

        let validation = if opts.validate {
            Some(validate::validate(&written.path)?)
        } else {
            None
        };
        let epubcheck = if opts.epubcheck {
            validate::run_epubcheck(&written.path)
        } else {
            None
        };

        outputs.push(Output {
            epub: written,
            validation,
            epubcheck,
            skipped: false,
        });
    }

    Ok(Conversion {
        analysis,
        outputs,
        elapsed: start.elapsed(),
    })
}

/// One EPUB per volume, linked together as a series so libraries group them.
///
/// Only *named* volumes produce a file. Front matter that precedes the first
/// volume joins it, and back matter that follows the last one joins that —
/// shipping a separate one-chapter EPUB containing just 楔子 helps nobody.
fn split_volumes(book: &Book) -> Vec<Book> {
    let named: Vec<usize> = book
        .volumes
        .iter()
        .enumerate()
        .filter(|(_, v)| v.title.is_some())
        .map(|(i, _)| i)
        .collect();
    if named.is_empty() {
        return vec![book.clone()];
    }

    let mut groups: Vec<Vec<usize>> = vec![Vec::new(); named.len()];
    for i in 0..book.volumes.len() {
        // Anything before the first named volume attaches to it; everything
        // else attaches to the most recent named volume.
        let g = named.iter().rposition(|n| *n <= i).unwrap_or(0);
        groups[g].push(i);
    }

    let series = book.meta.title.clone();
    groups
        .iter()
        .enumerate()
        .map(|(g, indices)| {
            let anchor = &book.volumes[named[g]];
            let volume_title = anchor
                .title
                .clone()
                .unwrap_or_else(|| format!("第{}卷", g + 1));

            let mut chapters = Vec::new();
            for i in indices {
                chapters.extend(book.volumes[*i].chapters.clone());
            }

            let mut meta = book.meta.clone();
            meta.title = Some(match &series {
                Some(s) => format!("{s} · {volume_title}"),
                None => volume_title.clone(),
            });
            meta.series = series.clone();
            meta.series_index = Some(anchor.number.unwrap_or(g as u64 + 1) as f32);
            // Each volume needs its own identity in the library.
            meta.identifier = None;
            ensure_identifier(&mut meta);

            Book {
                meta,
                volumes: vec![Volume::unnamed(chapters)],
            }
        })
        .collect()
}

/// Expand a list of inputs into `.txt` files, recursing into directories.
pub fn collect_inputs(paths: &[PathBuf], recursive: bool) -> Result<Vec<PathBuf>> {
    let mut out = Vec::new();
    for path in paths {
        if path.is_file() {
            out.push(path.clone());
        } else if path.is_dir() {
            let walker = walkdir::WalkDir::new(path).max_depth(if recursive { 100 } else { 1 });
            for entry in walker.into_iter().filter_map(|e| e.ok()) {
                if entry.file_type().is_file()
                    && entry
                        .path()
                        .extension()
                        .map(|e| e.eq_ignore_ascii_case("txt"))
                        .unwrap_or(false)
                {
                    out.push(entry.path().to_path_buf());
                }
            }
        } else {
            bail!("input not found: {}", path.display());
        }
    }
    out.sort();
    out.dedup();
    if out.is_empty() {
        bail!("no .txt files found in the given inputs");
    }
    Ok(out)
}

/// Convenience: the cover mode implied by a CLI flag pair.
pub fn cover_mode(no_cover: bool, cover: Option<PathBuf>) -> Option<CoverMode> {
    if no_cover {
        Some(CoverMode::None)
    } else {
        cover.map(CoverMode::File)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn identifier_is_stable_for_the_same_book() {
        let mut a = Metadata {
            title: Some("书".into()),
            author: Some("人".into()),
            ..Default::default()
        };
        let mut b = a.clone();
        ensure_identifier(&mut a);
        ensure_identifier(&mut b);
        assert_eq!(a.identifier, b.identifier);
        assert!(a.identifier.unwrap().starts_with("urn:uuid:"));
    }

    #[test]
    fn identifier_differs_between_books() {
        let mut a = Metadata {
            title: Some("甲".into()),
            ..Default::default()
        };
        let mut b = Metadata {
            title: Some("乙".into()),
            ..Default::default()
        };
        ensure_identifier(&mut a);
        ensure_identifier(&mut b);
        assert_ne!(a.identifier, b.identifier);
    }
}
