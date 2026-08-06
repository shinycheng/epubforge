# Changelog

All notable changes to this project are documented here. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and the project
adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

### Added

- **Online metadata lookup** (`--scrape`, `--scrape-url`, `--scrape-auto`).
  Searches by title and author — either inferred or given with
  `--title`/`--author` — scores the candidates, and fills in the author, blurb,
  genre tags, completion status, update date and cover, verbatim. A book URL can
  be given directly to skip the search. Scraped values only ever fill gaps;
  anything set in a config file or on the command line wins.
- **Generic `og:novel` provider**, so `--scrape-url` works on any site
  implementing that meta convention rather than a single hard-coded one.
- Chapter titles now keep the whole heading line (`第一章 陨落的天才` rather
  than `陨落的天才`), matching Chinese ebook convention.

### Fixed

- **Advertising rules no longer delete prose.** A release-credit pattern
  matched any line ending near 制作 / 整理 / 校对 — ordinary verbs that appear
  constantly in 修仙 fiction. On a real 6.4M-character novel it silently removed
  ~10,000 characters of story. That rule is gone entirely, and author asides
  (求月票 and friends) now only apply to short lines, so a paragraph that merely
  starts with one is kept intact. The bias is explicit: a surviving author's
  note is a blemish, deleted prose is data loss.

### Notes

- Scraping requests metadata only — not chapter text, and not the chapter list.
  It is rate limited to one request per 1.5 s by default, runs sequentially, and
  falls back to local inference on any failure, including a site returning an
  access challenge, which is never worked around.

## [0.1.0] - 2026-08-05

First release.

### Added

- **Encoding repair** — candidate-scoring detector covering UTF-8/16, GB18030,
  Big5, Shift_JIS, EUC-KR and windows-1252. Scores the *decoded result* rather
  than guessing from raw bytes, so mojibake is caught even on short files.
- **Hard-wrap re-joining** — detects text folded at a fixed column by measuring
  how tightly line widths cluster under a ceiling, then rebuilds the paragraphs
  without inserting spaces into CJK or splitting numbers.
- **Advertising removal** — a built-in pattern library (site watermarks,
  download URLs, 求推荐票, QQ groups, 本章完) plus a frequency heuristic that
  catches anything short repeating once per chapter. Every deletion is reported.
- **Chapter detection** — a library of heading patterns scored on the result set
  they produce (ordinal continuity, chapter evenness, coverage, standalone
  lines), so 章/回/话/节, `Chapter N`, bracketed and bare-number headings all
  work, and `第三章讲的是…` inside a paragraph does not become a heading.
- **Two-level structure** — 卷/部/篇 detection with 楔子/番外/后记 kept at book
  level rather than buried inside a volume.
- **Metadata inference** — from `《书名》作者.txt`-style filenames, scraper
  header blocks, config files and CLI flags, with the source of each field shown
  in the report. Language is classified as `zh-Hans`/`zh-Hant`/`en`.
- **Generated covers** — deterministic SVG covers rasterised to PNG via resvg,
  falling back to embedded SVG when no CJK font is available.
- **EPUB 3 output** — per-chapter XHTML, `nav.xhtml` plus `toc.ncx`, Dublin Core
  metadata with `file-as` sort keys, EPUB 3 collections and calibre series tags,
  landmarks, and a stylesheet that sets structure without pinning font family,
  size or colour.
- **Built-in validation** — container invariants, manifest/spine consistency,
  XML well-formedness and unescaped-`&` detection on every document, with
  optional hand-off to `epubcheck` when it is installed.
- **`inspect` subcommand** — full diagnostics without writing a file: encoding
  candidates, pattern scores, deleted lines and a structure preview.
- **Batch conversion** — directories, recursion, and parallel processing.
- **Profiles** — `webnovel`, `published`, `lightnovel`, `raw`.
- Distribution: static binaries for Linux (gnu + musl, x86_64/aarch64), macOS
  (Intel + Apple Silicon), Windows (x86_64/aarch64), and a multi-arch Docker
  image.

[Unreleased]: https://github.com/shinycheng/epubforge/compare/v0.1.0...HEAD
[0.1.0]: https://github.com/shinycheng/epubforge/releases/tag/v0.1.0
