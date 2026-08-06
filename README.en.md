# epubforge

Turn messy TXT novels into **proper EPUB 3** — real chapters, real metadata, real typography.

[![CI](https://github.com/shinycheng/epubforge/actions/workflows/ci.yml/badge.svg)](https://github.com/shinycheng/epubforge/actions/workflows/ci.yml)
[![Release](https://img.shields.io/github/v/release/shinycheng/epubforge)](https://github.com/shinycheng/epubforge/releases)
[![License](https://img.shields.io/badge/license-MIT-blue.svg)](LICENSE)

*中文说明：[README.md](README.md)*

---

## Why

Almost every TXT→EPUB converter — Calibre's built-in path included — does one
thing: dump the whole text into a single XHTML file and guess chapters with one
hard-coded `第.*章` regex. What comes out is a file that has **none of the
benefits of EPUB except the extension**: a table of contents full of garbage
entries, three million characters in one document, a blank card labelled
"Unknown Author" in your library, and "本书由XX整理制作" still sitting in the prose.

epubforge is built to get each of those right.

| | Typical converters | epubforge |
|---|---|---|
| Encoding | One wrong guess ruins the book | 8 candidates, scored on the decoded result |
| Chapters | One hard-coded regex | Pattern library scored on ordinal continuity, evenness, coverage |
| Volumes | None | Two-level TOC; front/back matter kept at book level |
| Hard wrapping | Kept as-is, one line per paragraph | Statistically detected and rebuilt |
| Watermarks | Kept as-is | Pattern library + frequency heuristic, every deletion reported |
| Metadata | Empty | Title, author, series, blurb, tags, language — with provenance |
| Cover | None | Generated from the title, or downloaded when scraping |
| Typography | Often pins fonts and sizes | Structure only; the reader owns the appearance |
| Validation | None | Built-in spec checks, optional `epubcheck` hand-off |

Chinese web fiction is the primary target — that is where the dirtiest input
lives — but the pipeline is language-agnostic and handles English novels
(`Chapter N`, word-boundary wrapping, no first-line indent) too.

---

## Install

Download a binary from [Releases](https://github.com/shinycheng/epubforge/releases).
No runtime dependencies.

| Platform | Archive |
|---|---|
| Windows | `epubforge-<ver>-x86_64-pc-windows-msvc.zip` (contains `epubforge.exe`) |
| macOS (Apple Silicon) | `epubforge-<ver>-aarch64-apple-darwin.tar.gz` |
| macOS (Intel) | `epubforge-<ver>-x86_64-apple-darwin.tar.gz` |
| Linux | `epubforge-<ver>-x86_64-unknown-linux-musl.tar.gz` (static) |
| Linux (ARM) | `epubforge-<ver>-aarch64-unknown-linux-musl.tar.gz` |

Docker:

```bash
docker run --rm -v "$PWD:/work" ghcr.io/shinycheng/epubforge book.txt
```

From source:

```bash
cargo install --git https://github.com/shinycheng/epubforge
```

---

## Use

```bash
epubforge book.txt                      # convert, output next to the input
epubforge ./library -r -o ./out         # batch, recursive, parallel
epubforge inspect book.txt -v           # analyse without writing anything
epubforge init                          # write a commented epubforge.toml
```

```text
📖 《山海遗音》 — 测试作者
  编码  gb18030  置信度 100%
  清洗  合并硬换行 728 处（第 36 列） · 清除广告 97 行 / 4 类 · 折叠空行 30
  结构  3 卷 / 26 章  [cn-chapter] · 前后记 2 · 14,149 字
  输出  out/山海遗音 - 测试作者.epub  (137.6 KB, 35 个条目)
  校验  通过（检查了 31 个文档）
```

Exit codes: `0` success, `1` conversion failed, `2` converted but validation
found errors — useful in CI.

---

## How it works

**Encoding.** Byte-level detectors misfire on short files, ASCII-only headers,
and scraper junk. epubforge decodes with every plausible candidate and scores
the *result*: mojibake has an obvious signature — replacement characters,
private-use codepoints, half-width katakana, Latin-1 accent soup. Covers UTF-8,
UTF-16 LE/BE, GB18030, Big5, Shift_JIS, EUC-KR and windows-1252.

**Hard wrapping.** Old dumps are folded at a fixed column, so every paragraph
arrives as several lines. Variance-based detection is too brittle — a scene
separator and two ad lines push it over any threshold. The stable signal is
*concentration at a ceiling*: a folder never exceeds its column, so many lines
sit just under it, almost none above it, and most do not end on sentence
punctuation. Re-joining inserts no space into CJK and never splits a number.

**Structure.** A library of heading patterns, each scored on the result set it
produces: do the ordinals really increase by one, are chapters plausibly even,
do matches span the file, do headings sit alone on a line? That is why
`第三章讲的是…` inside a paragraph does not become a chapter. Covers 章/节/回/话,
`Chapter N`, bracketed and bare-number headings, plus 卷/部/篇 for volumes.
Unnumbered sections (楔子, 番外, 后记) are merged in afterwards and stay at book
level rather than being buried in a volume.

**Metadata.** Layered filename → header block → config file → CLI flags, with
the source of every field shown in the report. The identifier is derived from
title+author, so re-converting a book keeps its identity in your library.

**Typography.** The stylesheet defines structure and nothing else — no
`font-family`, no `font-size`, no `color`, no `!important`. Those belong to the
reader. Because no colours are declared, dark mode works for free.

**Scraping (optional).** `--scrape` looks the book up by title and author —
either inferred or supplied with `--title`/`--author` — and `--scrape-url`
takes a book page directly. It fills in the author, blurb, genre tags,
completion status, update date and cover, and only ever fills gaps: anything
set in a config file or on the command line wins. Pages are read through the
`og:novel:*` meta convention, which most Chinese fiction sites implement, so
the URL path is not tied to one provider.

Metadata only: neither chapter text nor the chapter list is requested. An
earlier version used the official catalogue to repair local chapter titles, but
real books renumber across volumes, duplicate ordinals and skip them, and the
result was not dependable enough to enable by default — so it was removed
rather than left as a footgun. No bot-detection is ever circumvented: a
challenged request simply falls back to local inference.

**Validation.** `epubcheck` is the reference validator but is a Java app and
cannot be bundled into a static binary. So the invariants that actually break
readers are checked in-process: mimetype first and stored, manifest/spine
consistency, a `nav` document, and XML well-formedness on every file including
unescaped `&`.

Full details, configuration reference and custom-pattern examples are in the
[Chinese README](README.md), which is the more complete document.

---

## Limitations

- Verse and letter blocks are not auto-detected (too many false positives).
- Footnote pairing (`[1]` → note) is planned, not implemented.
- Images are limited to a user-supplied cover; embedded illustrations are not
  scanned from the input directory yet.
- Plain text input only — no HTML or Markdown.

## Development

```bash
cargo test --all-features
cargo clippy --all-targets --all-features -- -D warnings
cargo fmt --all -- --check
```

The end-to-end test builds a realistically filthy fixture in memory — GB18030,
a scraper header, 36-column hard wrapping, three flavours of per-chapter
watermark, three volumes plus a prologue and an epilogue — converts it, and
asserts on the container structure, TOC nesting, metadata and prose.

## License

MIT
