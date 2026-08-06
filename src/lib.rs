//! epubforge — turn messy TXT novels into proper EPUB 3.
//!
//! The pipeline, in order:
//!
//! ```text
//! bytes ─▶ decode ─▶ infer metadata ─▶ clean ─▶ detect structure ─▶ [scrape] ─▶ write ─▶ validate
//! ```
//!
//! Each stage returns a report as well as its output, so `epubforge inspect`
//! can explain every decision without running the conversion. The scrape stage
//! is optional and always degrades to local inference when it cannot complete.

pub mod align;
pub mod book;
pub mod clean;
pub mod config;
pub mod cover;
pub mod detect;
pub mod encoding;
pub mod epub;
pub mod meta;
pub mod report;
pub mod scrape;
pub mod util;
pub mod validate;

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use anyhow::{bail, Context, Result};
use uuid::Uuid;

use crate::align::TitleAlignment;
use crate::book::{Book, Metadata, Volume};
use crate::config::{Config, CoverMode};
use crate::cover::CoverImage;
use crate::epub::EpubOutput;
use crate::scrape::{Candidate, Scraped};
use crate::validate::ValidationReport;

/// How the online metadata lookup should behave.
#[derive(Debug, Clone)]
pub struct ScrapeOptions {
    /// A book URL, which skips the search step entirely.
    pub url: Option<String>,
    /// Search term overrides. When absent, the locally inferred title/author
    /// are used.
    pub query_title: Option<String>,
    pub query_author: Option<String>,
    /// Take the best candidate even when it is not a confident match.
    pub auto: bool,
    /// Replace local chapter titles with the site's.
    pub adopt_titles: bool,
    /// Minimum share of chapters that must line up before titles are adopted.
    pub min_title_ratio: f32,
    /// Download the site's cover instead of generating one.
    pub download_cover: bool,
    /// Minimum interval between HTTP requests.
    pub delay: Duration,
}

impl Default for ScrapeOptions {
    fn default() -> Self {
        Self {
            url: None,
            query_title: None,
            query_author: None,
            auto: false,
            adopt_titles: true,
            min_title_ratio: align::DEFAULT_MIN_RATIO,
            download_cover: true,
            delay: Duration::from_millis(1500),
        }
    }
}

#[derive(Debug, Default, Clone)]
pub struct ScrapeReport {
    pub source: String,
    pub url: String,
    pub matched_title: Option<String>,
    pub matched_author: Option<String>,
    pub score: Option<f32>,
    /// Populated when no candidate was confident enough to use.
    pub candidates: Vec<Candidate>,
    /// Metadata fields the scrape actually filled in.
    pub filled: Vec<&'static str>,
    pub official_chapters: usize,
    pub titles: Option<TitleAlignment>,
    pub cover_downloaded: bool,
    /// Non-fatal problems, e.g. the cover could not be downloaded.
    pub warnings: Vec<String>,
    /// Set when the lookup failed; the conversion continues regardless.
    pub error: Option<String>,
}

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
    /// Enable online metadata lookup.
    pub scrape: Option<ScrapeOptions>,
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
    /// Present when an online lookup was attempted.
    pub scrape: Option<ScrapeReport>,
    /// A cover fetched from the site, used in place of the generated one.
    pub cover_override: Option<CoverImage>,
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
        scrape: None,
        cover_override: None,
    })
}

/// Search a provider for candidates matching an analysed book.
///
/// Exposed separately so the CLI can show the list and let the user choose,
/// keeping interactive concerns out of the library.
pub fn search_candidates(analysis: &Analysis, opts: &ScrapeOptions) -> Result<Vec<Candidate>> {
    scrape::http::set_delay(opts.delay);

    let title = opts
        .query_title
        .clone()
        .or_else(|| analysis.book.meta.title.clone())
        .ok_or_else(|| anyhow::anyhow!("无法确定搜索用的书名，请用 --title 指定"))?;
    let author = opts
        .query_author
        .clone()
        .or_else(|| analysis.book.meta.author.clone());

    let provider = scrape::providers()
        .into_iter()
        .next()
        .ok_or_else(|| anyhow::anyhow!("没有可用的元数据源"))?;

    let mut candidates = provider.search(&title, author.as_deref())?;
    scrape::score_candidates(
        &mut candidates,
        &title,
        author.as_deref(),
        Some(analysis.book.char_count() as u64),
    );
    Ok(candidates)
}

/// Apply an online lookup to an analysed book.
///
/// `chosen` short-circuits the search when the caller has already picked one.
/// Never fails the conversion: problems are recorded in the report.
pub fn scrape_into(analysis: &mut Analysis, opts: &ScrapeOptions, chosen: Option<&Candidate>) {
    let mut report = ScrapeReport::default();
    match run_scrape(analysis, opts, chosen, &mut report) {
        Ok(()) => {}
        Err(e) => report.error = Some(format!("{e:#}")),
    }
    analysis.scrape = Some(report);
}

fn run_scrape(
    analysis: &mut Analysis,
    opts: &ScrapeOptions,
    chosen: Option<&Candidate>,
    report: &mut ScrapeReport,
) -> Result<()> {
    scrape::http::set_delay(opts.delay);

    // Resolve to (provider, id): an explicit URL wins, then a pre-chosen
    // candidate, then a search.
    let (provider, id) = if let Some(url) = &opts.url {
        scrape::resolve_url(url)?
    } else if let Some(c) = chosen {
        (
            scrape::providers()
                .into_iter()
                .next()
                .ok_or_else(|| anyhow::anyhow!("没有可用的元数据源"))?,
            c.id.clone(),
        )
    } else {
        let mut candidates = search_candidates(analysis, opts)?;
        let best = candidates.first().cloned();
        let Some(best) = best else {
            bail!("搜索没有返回结果");
        };
        let accept =
            best.score >= scrape::AUTO_ACCEPT || (opts.auto && best.score >= scrape::MIN_PLAUSIBLE);
        if !accept {
            candidates.retain(|c| c.score >= scrape::MIN_PLAUSIBLE);
            candidates.truncate(8);
            report.candidates = candidates;
            bail!(
                "没有足够可信的匹配（最高分 {:.0}）；可加 --scrape-auto 采用最佳结果，或用 --scrape-url 指定链接",
                best.score
            );
        }
        report.score = Some(best.score);
        (
            scrape::providers()
                .into_iter()
                .next()
                .ok_or_else(|| anyhow::anyhow!("没有可用的元数据源"))?,
            best.id.clone(),
        )
    };

    let scraped = provider.fetch(&id)?;
    report.source = scraped.source.clone();
    report.url = scraped.url.clone();
    report.matched_title = scraped.title.clone();
    report.matched_author = scraped.author.clone();
    report.official_chapters = scraped.chapters.len();

    apply_scraped_metadata(analysis, &scraped, report);

    if opts.adopt_titles && !scraped.chapters.is_empty() {
        let alignment = align::apply_official_titles(
            &mut analysis.book,
            &scraped.chapters,
            opts.min_title_ratio,
        );
        report.titles = Some(alignment);
    }

    if opts.download_cover {
        if let Some(url) = &scraped.cover_url {
            match fetch_cover(url) {
                Ok(image) => {
                    analysis.cover_override = Some(image);
                    report.cover_downloaded = true;
                }
                Err(e) => report.warnings.push(format!("封面下载失败：{e:#}")),
            }
        }
    }

    Ok(())
}

/// Layer scraped values under anything the user set explicitly.
fn apply_scraped_metadata(analysis: &mut Analysis, scraped: &Scraped, report: &mut ScrapeReport) {
    let m = &mut analysis.book.meta;
    let from_site = scraped.to_metadata();

    // Only fill fields the local pipeline could not determine, except for the
    // blurb and tags which a TXT essentially never carries reliably.
    macro_rules! fill_if_absent {
        ($($f:ident => $label:literal),* $(,)?) => {$(
            if m.$f.is_none() && from_site.$f.is_some() {
                m.$f = from_site.$f.clone();
                report.filled.push($label);
            }
        )*};
    }
    fill_if_absent!(
        title => "书名",
        author => "作者",
        date => "日期",
    );

    if from_site.description.is_some() && m.description.is_none() {
        m.description = from_site.description.clone();
        report.filled.push("简介");
    }
    if !from_site.subjects.is_empty() && m.subjects.is_empty() {
        m.subjects = from_site.subjects.clone();
        report.filled.push("标签");
    }

    // The identifier is derived from title+author, so it has to be recomputed
    // if either of those just changed.
    m.identifier = None;
    ensure_identifier(m);
}

/// Cover URLs on these CDNs encode the requested width as the last path
/// segment; ask for a large one, and without a `.webp` suffix so the server
/// returns JPEG, which every reader can display.
fn upgrade_cover_url(url: &str) -> String {
    use once_cell::sync::Lazy;
    use regex::Regex;
    static SIZE: Lazy<Regex> =
        Lazy::new(|| Regex::new(r"/(\d{2,4})(\.(?i:webp|jpg|jpeg|png))?$").unwrap());
    SIZE.replace(url, "/600").into_owned()
}

fn fetch_cover(url: &str) -> Result<CoverImage> {
    let upgraded = upgrade_cover_url(url);
    let data = scrape::http::get_bytes(&upgraded)
        .or_else(|_| scrape::http::get_bytes(url))
        .context("下载封面失败")?;

    let (media_type, extension) = match data.as_slice() {
        [0x89, b'P', b'N', b'G', ..] => ("image/png", "png"),
        [0xFF, 0xD8, 0xFF, ..] => ("image/jpeg", "jpg"),
        [b'G', b'I', b'F', b'8', ..] => ("image/gif", "gif"),
        [b'R', b'I', b'F', b'F', _, _, _, _, b'W', b'E', b'B', b'P', ..] => ("image/webp", "webp"),
        _ => bail!("下载到的封面不是可识别的图片格式"),
    };
    if data.len() < 2048 {
        bail!("下载到的封面过小（{} 字节），疑似占位图", data.len());
    }
    Ok(CoverImage {
        data,
        media_type,
        extension,
        generated: false,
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

/// Write the EPUB(s) for an already-analysed book.
pub fn write_outputs(
    analysis: &Analysis,
    cfg: &Config,
    opts: &ConvertOptions,
) -> Result<Vec<Output>> {
    let out_dir = cfg
        .output
        .dir
        .clone()
        .or_else(|| analysis.input.parent().map(|p| p.to_path_buf()))
        .unwrap_or_else(|| PathBuf::from("."));
    let stem = analysis
        .input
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

        // A downloaded cover replaces the generated one, but never a cover the
        // user explicitly supplied or disabled.
        let cover = match (&cfg.output.cover, &analysis.cover_override) {
            (CoverMode::Auto, Some(image)) => Some(image.clone()),
            (mode, _) => cover::build(&book.meta, mode)?,
        };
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
    Ok(outputs)
}

/// Run the full conversion and write one or more `.epub` files.
pub fn convert(path: &Path, cfg: &Config, opts: &ConvertOptions) -> Result<Conversion> {
    let start = Instant::now();
    let mut analysis = analyze(path, cfg, opts.forced_encoding.as_deref())?;

    if let Some(scrape_opts) = &opts.scrape {
        scrape_into(&mut analysis, scrape_opts, None);
    }

    let outputs = write_outputs(&analysis, cfg, opts)?;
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

    #[test]
    fn cover_urls_are_upgraded_to_a_large_jpeg() {
        assert_eq!(
            upgrade_cover_url("https://bookcover.yuewen.com/qdbimg/349573/1209977/180"),
            "https://bookcover.yuewen.com/qdbimg/349573/1209977/600"
        );
        assert_eq!(
            upgrade_cover_url("https://bookcover.yuewen.com/qdbimg/349573/1209977/180.webp"),
            "https://bookcover.yuewen.com/qdbimg/349573/1209977/600"
        );
        // Nothing that looks like a size — leave it alone.
        assert_eq!(
            upgrade_cover_url("https://example.com/cover.jpg"),
            "https://example.com/cover.jpg"
        );
    }
}
