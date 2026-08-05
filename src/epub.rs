//! EPUB 3 writer.
//!
//! Everything a TXT cannot express gets expressed here:
//!
//! * one XHTML document per chapter, so long books paginate and bookmark well;
//! * a real `nav.xhtml` table of contents, plus `toc.ncx` for EPUB 2 readers;
//! * full Dublin Core metadata, including series and `file-as` sort keys;
//! * `xml:lang` on every document, which is what makes readers apply the right
//!   line-breaking and punctuation rules for Chinese;
//! * a stylesheet that sets structure but deliberately leaves font family, size
//!   and colour to the reader.

use std::io::{Seek, Write};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use time::macros::format_description;
use time::OffsetDateTime;
use uuid::Uuid;
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipWriter};

use crate::book::{Block, Book, Chapter, ChapterKind};
use crate::config::OutputConfig;
use crate::cover::CoverImage;
use crate::util::escape_xml;

pub const DEFAULT_CSS: &str = include_str!("../assets/main.css");

#[derive(Debug)]
pub struct EpubOutput {
    pub path: PathBuf,
    pub bytes: u64,
    pub entries: usize,
}

struct Entry {
    /// Manifest id.
    id: String,
    /// Path relative to the OPF (which lives in `OEBPS/`).
    href: String,
    media_type: &'static str,
    properties: Option<&'static str>,
    in_spine: bool,
}

pub fn write_epub(
    book: &Book,
    cfg: &OutputConfig,
    cover: Option<&CoverImage>,
    path: &Path,
) -> Result<EpubOutput> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent)
                .with_context(|| format!("creating output directory {}", parent.display()))?;
        }
    }
    let file =
        std::fs::File::create(path).with_context(|| format!("creating {}", path.display()))?;
    let mut zip = ZipWriter::new(file);

    let stored = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
    let deflated = SimpleFileOptions::default()
        .compression_method(CompressionMethod::Deflated)
        .compression_level(Some(9));

    // The mimetype entry must be first and uncompressed — this is the one part
    // of the container format that readers sniff byte-for-byte.
    zip.start_file("mimetype", stored)?;
    zip.write_all(b"application/epub+zip")?;

    let mut entries: Vec<Entry> = Vec::new();
    let lang = book.meta.language_or_default().to_string();
    let latin = !lang.starts_with("zh") && !lang.starts_with("ja") && !lang.starts_with("ko");

    write_text(&mut zip, "META-INF/container.xml", CONTAINER_XML, deflated)?;

    let css = match &cfg.css {
        Some(p) => std::fs::read_to_string(p)
            .with_context(|| format!("reading stylesheet {}", p.display()))?,
        None => DEFAULT_CSS.to_string(),
    };
    let css = match &cfg.extra_css {
        Some(extra) => format!("{css}\n\n/* --- extra_css --- */\n{extra}\n"),
        None => css,
    };
    write_text(&mut zip, "OEBPS/style/main.css", &css, deflated)?;
    entries.push(Entry {
        id: "css".into(),
        href: "style/main.css".into(),
        media_type: "text/css",
        properties: None,
        in_spine: false,
    });

    // --- cover ------------------------------------------------------------
    if let Some(cover) = cover {
        let href = format!("image/cover.{}", cover.extension);
        zip.start_file(format!("OEBPS/{href}"), deflated)?;
        zip.write_all(&cover.data)?;
        entries.push(Entry {
            id: "cover-image".into(),
            href,
            media_type: cover.media_type,
            properties: Some("cover-image"),
            in_spine: false,
        });

        let page = cover_page(&lang, cover);
        write_text(&mut zip, "OEBPS/text/cover.xhtml", &page, deflated)?;
        entries.push(Entry {
            id: "cover-page".into(),
            href: "text/cover.xhtml".into(),
            media_type: "application/xhtml+xml",
            properties: None,
            in_spine: true,
        });
    }

    // --- title page -------------------------------------------------------
    if cfg.title_page {
        let page = title_page(book, &lang, latin);
        write_text(&mut zip, "OEBPS/text/titlepage.xhtml", &page, deflated)?;
        entries.push(Entry {
            id: "titlepage".into(),
            href: "text/titlepage.xhtml".into(),
            media_type: "application/xhtml+xml",
            properties: None,
            in_spine: true,
        });
    }

    // --- chapters ---------------------------------------------------------
    // Volume titles are rendered as a heading on their first chapter rather than
    // as separate documents: a page containing only "第二卷" is a dead end when
    // you are paging through on a phone.
    let mut n = 0usize;
    let mut chapter_files: Vec<(String, &Chapter, Option<&str>)> = Vec::new();
    for volume in &book.volumes {
        for (i, chapter) in volume.chapters.iter().enumerate() {
            n += 1;
            let href = format!("text/chap_{n:04}.xhtml");
            let volume_title = if i == 0 && book.has_volumes() {
                volume.title.as_deref()
            } else {
                None
            };
            chapter_files.push((href, chapter, volume_title));
        }
    }

    for (idx, (href, chapter, volume_title)) in chapter_files.iter().enumerate() {
        let xhtml = chapter_page(chapter, *volume_title, &lang, latin);
        write_text(&mut zip, &format!("OEBPS/{href}"), &xhtml, deflated)?;
        entries.push(Entry {
            id: format!("chap-{:04}", idx + 1),
            href: href.clone(),
            media_type: "application/xhtml+xml",
            properties: None,
            in_spine: true,
        });
    }

    // --- navigation -------------------------------------------------------
    let nav = nav_document(book, &chapter_files, &lang, cover.is_some());
    write_text(&mut zip, "OEBPS/nav.xhtml", &nav, deflated)?;
    entries.push(Entry {
        id: "nav".into(),
        href: "nav.xhtml".into(),
        media_type: "application/xhtml+xml",
        properties: Some("nav"),
        in_spine: false,
    });

    let identifier = book
        .meta
        .identifier
        .clone()
        .unwrap_or_else(|| format!("urn:uuid:{}", Uuid::new_v4()));

    if cfg.epub2_compat {
        let ncx = ncx_document(book, &chapter_files, &identifier);
        write_text(&mut zip, "OEBPS/toc.ncx", &ncx, deflated)?;
        entries.push(Entry {
            id: "ncx".into(),
            href: "toc.ncx".into(),
            media_type: "application/x-dtbncx+xml",
            properties: None,
            in_spine: false,
        });
    }

    // --- OPF (written last, needs the full manifest) ----------------------
    let opf = opf_document(book, &entries, &identifier, cfg, cover.is_some());
    write_text(&mut zip, "OEBPS/package.opf", &opf, deflated)?;

    zip.finish()?.sync_all().ok();

    let bytes = std::fs::metadata(path).map(|m| m.len()).unwrap_or(0);
    Ok(EpubOutput {
        path: path.to_path_buf(),
        bytes,
        entries: entries.len() + 3,
    })
}

fn write_text<W: Write + Seek>(
    zip: &mut ZipWriter<W>,
    name: &str,
    content: &str,
    options: SimpleFileOptions,
) -> Result<()> {
    zip.start_file(name, options)?;
    zip.write_all(content.as_bytes())?;
    Ok(())
}

const CONTAINER_XML: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<container version="1.0" xmlns="urn:oasis:names:tc:opendocument:xmlns:container">
  <rootfiles>
    <rootfile full-path="OEBPS/package.opf" media-type="application/oebps-package+xml"/>
  </rootfiles>
</container>
"#;

fn xhtml_head(title: &str, lang: &str, body_class: &str, css_href: &str) -> String {
    format!(
        r#"<?xml version="1.0" encoding="utf-8"?>
<!DOCTYPE html>
<html xmlns="http://www.w3.org/1999/xhtml" xmlns:epub="http://www.idpf.org/2007/ops" xml:lang="{lang}" lang="{lang}">
<head>
  <meta charset="utf-8"/>
  <title>{title}</title>
  <link rel="stylesheet" type="text/css" href="{css_href}"/>
</head>
<body class="{body_class}">
"#,
        title = escape_xml(title),
        lang = escape_xml(lang),
    )
}

fn cover_page(lang: &str, cover: &CoverImage) -> String {
    let mut s = xhtml_head("封面", lang, "cover", "../style/main.css");
    s.push_str(&format!(
        r#"  <section epub:type="cover" class="cover-wrap">
    <img src="../image/cover.{ext}" alt="封面"/>
  </section>
"#,
        ext = cover.extension
    ));
    s.push_str("</body>\n</html>\n");
    s
}

fn title_page(book: &Book, lang: &str, latin: bool) -> String {
    let meta = &book.meta;
    let mut s = xhtml_head(
        meta.title_or_default(),
        lang,
        if latin {
            "latin titlepage"
        } else {
            "titlepage"
        },
        "../style/main.css",
    );
    s.push_str("  <section epub:type=\"titlepage\">\n");
    s.push_str(&format!(
        "    <h1 class=\"tp-title\">{}</h1>\n",
        escape_xml(meta.title_or_default())
    ));
    if let Some(series) = &meta.series {
        let label = match meta.series_index {
            Some(i) if i.fract() == 0.0 => format!("{} · 第 {} 部", series, i as i64),
            Some(i) => format!("{series} · {i}"),
            None => series.clone(),
        };
        s.push_str(&format!(
            "    <p class=\"tp-series\">{}</p>\n",
            escape_xml(&label)
        ));
    }
    s.push_str(&format!(
        "    <p class=\"tp-author\">{}</p>\n",
        escape_xml(meta.author_or_default())
    ));
    if let Some(desc) = &meta.description {
        s.push_str("    <div class=\"tp-desc\">\n");
        for line in desc.lines().filter(|l| !l.trim().is_empty()) {
            s.push_str(&format!("      <p>{}</p>\n", escape_xml(line.trim())));
        }
        s.push_str("    </div>\n");
    }
    s.push_str("  </section>\n</body>\n</html>\n");
    s
}

fn chapter_page(chapter: &Chapter, volume_title: Option<&str>, lang: &str, latin: bool) -> String {
    let epub_type = match chapter.kind {
        ChapterKind::Front | ChapterKind::Preface => "frontmatter",
        ChapterKind::Back => "backmatter",
        _ => "bodymatter chapter",
    };
    let mut s = xhtml_head(
        &chapter.title,
        lang,
        if latin { "latin" } else { "cn" },
        "../style/main.css",
    );
    s.push_str(&format!("  <section epub:type=\"{epub_type}\">\n"));

    if let Some(vt) = volume_title {
        s.push_str(&format!(
            "    <h1 class=\"volume-title\">{}</h1>\n",
            escape_xml(vt)
        ));
    }
    s.push_str(&format!(
        "    <h2 class=\"chapter-title\">{}</h2>\n",
        escape_xml(&chapter.title)
    ));

    for block in &chapter.blocks {
        match block {
            Block::Para(p) => {
                s.push_str(&format!("    <p>{}</p>\n", escape_xml(p)));
            }
            Block::Separator => {
                s.push_str("    <p class=\"sep\">* * *</p>\n");
            }
            Block::Verse(lines) => {
                s.push_str("    <div class=\"verse\">\n");
                for l in lines {
                    s.push_str(&format!("      <p>{}</p>\n", escape_xml(l)));
                }
                s.push_str("    </div>\n");
            }
        }
    }

    s.push_str("  </section>\n</body>\n</html>\n");
    s
}

fn nav_document(
    book: &Book,
    files: &[(String, &Chapter, Option<&str>)],
    lang: &str,
    has_cover: bool,
) -> String {
    let mut s = xhtml_head("目录", lang, "nav", "style/main.css");
    s.push_str("  <nav epub:type=\"toc\" id=\"toc\" role=\"doc-toc\">\n");
    s.push_str("    <h1>目录</h1>\n");

    let mut idx = 0usize;
    if book.has_volumes() {
        s.push_str("    <ol>\n");
        for volume in &book.volumes {
            if volume.chapters.is_empty() {
                continue;
            }
            match &volume.title {
                // A real volume nests its chapters one level down.
                Some(label) => {
                    let first_href = files[idx].0.clone();
                    s.push_str(&format!(
                        "      <li>\n        <a href=\"{}\">{}</a>\n        <ol>\n",
                        escape_xml(&first_href),
                        escape_xml(label)
                    ));
                    for chapter in &volume.chapters {
                        let (href, _, _) = &files[idx];
                        s.push_str(&format!(
                            "          <li><a href=\"{}\">{}</a></li>\n",
                            escape_xml(href),
                            escape_xml(&chapter.title)
                        ));
                        idx += 1;
                    }
                    s.push_str("        </ol>\n      </li>\n");
                }
                // Front/back matter outside any volume stays at the top level
                // rather than hiding under an invented "正文" heading.
                None => {
                    for chapter in &volume.chapters {
                        let (href, _, _) = &files[idx];
                        s.push_str(&format!(
                            "      <li><a href=\"{}\">{}</a></li>\n",
                            escape_xml(href),
                            escape_xml(&chapter.title)
                        ));
                        idx += 1;
                    }
                }
            }
        }
        s.push_str("    </ol>\n");
    } else {
        s.push_str("    <ol>\n");
        for (href, chapter, _) in files {
            s.push_str(&format!(
                "      <li><a href=\"{}\">{}</a></li>\n",
                escape_xml(href),
                escape_xml(&chapter.title)
            ));
        }
        s.push_str("    </ol>\n");
    }
    s.push_str("  </nav>\n");

    // Landmarks let readers jump to "start reading" instead of the cover.
    s.push_str("  <nav epub:type=\"landmarks\" hidden=\"hidden\">\n    <ol>\n");
    if has_cover {
        s.push_str("      <li><a epub:type=\"cover\" href=\"text/cover.xhtml\">封面</a></li>\n");
    }
    s.push_str("      <li><a epub:type=\"toc\" href=\"nav.xhtml\">目录</a></li>\n");
    if let Some((href, _, _)) = files.first() {
        s.push_str(&format!(
            "      <li><a epub:type=\"bodymatter\" href=\"{}\">正文</a></li>\n",
            escape_xml(href)
        ));
    }
    s.push_str("    </ol>\n  </nav>\n</body>\n</html>\n");
    s
}

fn ncx_document(
    book: &Book,
    files: &[(String, &Chapter, Option<&str>)],
    identifier: &str,
) -> String {
    let mut s = String::from(
        r#"<?xml version="1.0" encoding="utf-8"?>
<ncx xmlns="http://www.daisy.org/z3986/2005/ncx/" version="2005-1">
"#,
    );
    s.push_str(&format!(
        "  <head>\n    <meta name=\"dtb:uid\" content=\"{}\"/>\n    <meta name=\"dtb:depth\" content=\"{}\"/>\n    <meta name=\"dtb:totalPageCount\" content=\"0\"/>\n    <meta name=\"dtb:maxPageNumber\" content=\"0\"/>\n  </head>\n",
        escape_xml(identifier),
        if book.has_volumes() { 2 } else { 1 }
    ));
    s.push_str(&format!(
        "  <docTitle><text>{}</text></docTitle>\n  <docAuthor><text>{}</text></docAuthor>\n",
        escape_xml(book.meta.title_or_default()),
        escape_xml(book.meta.author_or_default())
    ));
    s.push_str("  <navMap>\n");

    let mut play = 1usize;
    let mut idx = 0usize;
    if book.has_volumes() {
        for (v, volume) in book.volumes.iter().enumerate() {
            if volume.chapters.is_empty() {
                continue;
            }
            match &volume.title {
                Some(label) => {
                    let first_href = files[idx].0.clone();
                    s.push_str(&format!(
                        "    <navPoint id=\"vol-{v}\" playOrder=\"{play}\">\n      <navLabel><text>{}</text></navLabel>\n      <content src=\"{}\"/>\n",
                        escape_xml(label),
                        escape_xml(&first_href)
                    ));
                    play += 1;
                    for chapter in &volume.chapters {
                        let (href, _, _) = &files[idx];
                        s.push_str(&format!(
                            "      <navPoint id=\"nav-{idx}\" playOrder=\"{play}\">\n        <navLabel><text>{}</text></navLabel>\n        <content src=\"{}\"/>\n      </navPoint>\n",
                            escape_xml(&chapter.title),
                            escape_xml(href)
                        ));
                        play += 1;
                        idx += 1;
                    }
                    s.push_str("    </navPoint>\n");
                }
                None => {
                    for chapter in &volume.chapters {
                        let (href, _, _) = &files[idx];
                        s.push_str(&format!(
                            "    <navPoint id=\"nav-{idx}\" playOrder=\"{play}\">\n      <navLabel><text>{}</text></navLabel>\n      <content src=\"{}\"/>\n    </navPoint>\n",
                            escape_xml(&chapter.title),
                            escape_xml(href)
                        ));
                        play += 1;
                        idx += 1;
                    }
                }
            }
        }
    } else {
        for (i, (href, chapter, _)) in files.iter().enumerate() {
            s.push_str(&format!(
                "    <navPoint id=\"nav-{i}\" playOrder=\"{play}\">\n      <navLabel><text>{}</text></navLabel>\n      <content src=\"{}\"/>\n    </navPoint>\n",
                escape_xml(&chapter.title),
                escape_xml(href)
            ));
            play += 1;
        }
    }

    s.push_str("  </navMap>\n</ncx>\n");
    s
}

fn opf_document(
    book: &Book,
    entries: &[Entry],
    identifier: &str,
    cfg: &OutputConfig,
    has_cover: bool,
) -> String {
    let meta = &book.meta;
    let now = OffsetDateTime::now_utc();
    let modified = now
        .format(format_description!(
            "[year]-[month]-[day]T[hour]:[minute]:[second]Z"
        ))
        .unwrap_or_else(|_| "1970-01-01T00:00:00Z".into());
    let date = meta.date.clone().unwrap_or_else(|| {
        now.format(format_description!("[year]-[month]-[day]"))
            .unwrap_or_else(|_| "1970-01-01".into())
    });

    let lang = meta.language_or_default();
    let title = meta.title_or_default();
    let author = meta.author_or_default();

    let mut s = format!(
        r##"<?xml version="1.0" encoding="utf-8"?>
<package xmlns="http://www.idpf.org/2007/opf" version="3.0" unique-identifier="bookid" xml:lang="{lang}" prefix="calibre: https://calibre-ebook.com">
  <metadata xmlns:dc="http://purl.org/dc/elements/1.1/">
    <dc:identifier id="bookid">{identifier}</dc:identifier>
    <dc:title id="title">{title}</dc:title>
    <meta refines="#title" property="title-type">main</meta>
    <meta refines="#title" property="file-as">{title_sort}</meta>
    <dc:creator id="creator">{author}</dc:creator>
    <meta refines="#creator" property="role" scheme="marc:relators">aut</meta>
    <meta refines="#creator" property="file-as">{author_sort}</meta>
    <dc:language>{lang}</dc:language>
    <dc:date>{date}</dc:date>
    <meta property="dcterms:modified">{modified}</meta>
"##,
        lang = escape_xml(lang),
        identifier = escape_xml(identifier),
        title = escape_xml(title),
        title_sort = escape_xml(meta.title_sort.as_deref().unwrap_or(title)),
        author = escape_xml(author),
        author_sort = escape_xml(meta.author_sort.as_deref().unwrap_or(author)),
        date = escape_xml(&date),
        modified = modified,
    );

    if let Some(d) = &meta.description {
        s.push_str(&format!(
            "    <dc:description>{}</dc:description>\n",
            escape_xml(d)
        ));
    }
    if let Some(p) = &meta.publisher {
        s.push_str(&format!(
            "    <dc:publisher>{}</dc:publisher>\n",
            escape_xml(p)
        ));
    }
    for subject in &meta.subjects {
        s.push_str(&format!(
            "    <dc:subject>{}</dc:subject>\n",
            escape_xml(subject)
        ));
    }
    if let Some(series) = &meta.series {
        // EPUB 3 collections, plus the legacy calibre form that most Chinese
        // reading apps still key off.
        s.push_str(&format!(
            "    <meta property=\"belongs-to-collection\" id=\"series\">{}</meta>\n    <meta refines=\"#series\" property=\"collection-type\">series</meta>\n",
            escape_xml(series)
        ));
        if let Some(i) = meta.series_index {
            let idx = if i.fract() == 0.0 {
                format!("{}", i as i64)
            } else {
                format!("{i}")
            };
            s.push_str(&format!(
                "    <meta refines=\"#series\" property=\"group-position\">{idx}</meta>\n"
            ));
            s.push_str(&format!(
                "    <meta name=\"calibre:series_index\" content=\"{idx}\"/>\n"
            ));
        }
        s.push_str(&format!(
            "    <meta name=\"calibre:series\" content=\"{}\"/>\n",
            escape_xml(series)
        ));
    }
    if has_cover {
        s.push_str("    <meta name=\"cover\" content=\"cover-image\"/>\n");
    }
    s.push_str("  </metadata>\n  <manifest>\n");

    for e in entries {
        let props = e
            .properties
            .map(|p| format!(" properties=\"{p}\""))
            .unwrap_or_default();
        s.push_str(&format!(
            "    <item id=\"{}\" href=\"{}\" media-type=\"{}\"{}/>\n",
            escape_xml(&e.id),
            escape_xml(&e.href),
            e.media_type,
            props
        ));
    }

    let toc_attr = if cfg.epub2_compat { " toc=\"ncx\"" } else { "" };
    s.push_str(&format!(
        "  </manifest>\n  <spine{toc_attr} page-progression-direction=\"ltr\">\n"
    ));
    for e in entries.iter().filter(|e| e.in_spine) {
        let linear = if e.id == "cover-page" {
            " linear=\"no\""
        } else {
            ""
        };
        s.push_str(&format!(
            "    <itemref idref=\"{}\"{}/>\n",
            escape_xml(&e.id),
            linear
        ));
    }
    s.push_str("  </spine>\n");

    if cfg.epub2_compat {
        s.push_str("  <guide>\n");
        if has_cover {
            s.push_str(
                "    <reference type=\"cover\" title=\"封面\" href=\"text/cover.xhtml\"/>\n",
            );
        }
        s.push_str("    <reference type=\"toc\" title=\"目录\" href=\"nav.xhtml\"/>\n");
        if let Some(first) = entries
            .iter()
            .find(|e| e.in_spine && e.id.starts_with("chap-"))
        {
            s.push_str(&format!(
                "    <reference type=\"text\" title=\"正文\" href=\"{}\"/>\n",
                escape_xml(&first.href)
            ));
        }
        s.push_str("  </guide>\n");
    }

    s.push_str("</package>\n");
    s
}

/// Render the output filename template.
pub fn render_filename(template: &str, book: &Book, stem: &str) -> String {
    let meta = &book.meta;
    let index = meta
        .series_index
        .map(|i| {
            if i.fract() == 0.0 {
                format!("{}", i as i64)
            } else {
                format!("{i}")
            }
        })
        .unwrap_or_default();
    let rendered = template
        .replace("{title}", meta.title_or_default())
        .replace("{author}", meta.author_or_default())
        .replace("{series}", meta.series.as_deref().unwrap_or(""))
        .replace("{series_index}", &index)
        .replace("{stem}", stem);

    sanitize_filename(&rendered)
}

/// Strip characters that are illegal or awkward in filenames on any platform.
pub fn sanitize_filename(name: &str) -> String {
    let cleaned: String = name
        .chars()
        .map(|c| match c {
            '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|' => '_',
            c if (c as u32) < 0x20 => '_',
            c => c,
        })
        .collect();
    let cleaned = cleaned.trim().trim_matches('.').trim().to_string();
    // Keep well clear of the 255-byte limit that most filesystems impose.
    let mut out = String::new();
    for c in cleaned.chars() {
        if out.len() + c.len_utf8() > 180 {
            break;
        }
        out.push(c);
    }
    if out.is_empty() {
        "untitled".into()
    } else {
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::book::{Metadata, Volume};

    fn sample_book() -> Book {
        let chapter = |t: &str, n: u64| Chapter {
            title: t.into(),
            number: Some(n),
            kind: ChapterKind::Numbered,
            blocks: vec![Block::Para("正文内容。".into()), Block::Separator],
            source_line: 0,
        };
        Book {
            meta: Metadata {
                title: Some("测试书名".into()),
                author: Some("测试作者".into()),
                language: Some("zh-Hans".into()),
                series: Some("测试系列".into()),
                series_index: Some(2.0),
                subjects: vec!["玄幻".into()],
                description: Some("一句话简介".into()),
                ..Default::default()
            },
            volumes: vec![Volume::unnamed(vec![
                chapter("第一章", 1),
                chapter("第二章", 2),
            ])],
        }
    }

    #[test]
    fn filename_sanitising() {
        assert_eq!(sanitize_filename("a/b:c*d"), "a_b_c_d");
        assert_eq!(sanitize_filename("   "), "untitled");
        assert_eq!(sanitize_filename("正常书名"), "正常书名");
    }

    #[test]
    fn filename_template() {
        let book = sample_book();
        assert_eq!(
            render_filename("{title} - {author}", &book, "stem"),
            "测试书名 - 测试作者"
        );
        assert_eq!(
            render_filename("{series}{series_index} {title}", &book, "stem"),
            "测试系列2 测试书名"
        );
    }

    #[test]
    fn opf_contains_required_metadata() {
        let book = sample_book();
        let entries = vec![Entry {
            id: "chap-0001".into(),
            href: "text/chap_0001.xhtml".into(),
            media_type: "application/xhtml+xml",
            properties: None,
            in_spine: true,
        }];
        let opf = opf_document(
            &book,
            &entries,
            "urn:uuid:x",
            &OutputConfig::default(),
            false,
        );
        assert!(opf.contains("<dc:title id=\"title\">测试书名</dc:title>"));
        assert!(opf.contains("<dc:language>zh-Hans</dc:language>"));
        assert!(opf.contains("dcterms:modified"));
        assert!(opf.contains("belongs-to-collection"));
        assert!(opf.contains("calibre:series"));
        assert!(opf.contains("<dc:subject>玄幻</dc:subject>"));
    }

    #[test]
    fn chapter_xhtml_escapes_and_structures() {
        let chapter = Chapter {
            title: "<危险> & 标题".into(),
            number: Some(1),
            kind: ChapterKind::Numbered,
            blocks: vec![Block::Para("a < b & c".into()), Block::Separator],
            source_line: 0,
        };
        let page = chapter_page(&chapter, Some("第一卷"), "zh-Hans", false);
        assert!(page.contains("&lt;危险&gt; &amp; 标题"));
        assert!(!page.contains("<危险>"));
        assert!(page.contains("class=\"volume-title\""));
        assert!(page.contains("class=\"sep\""));
        assert!(page.contains("xml:lang=\"zh-Hans\""));
    }

    #[test]
    fn nav_is_nested_when_volumes_exist() {
        let mut book = sample_book();
        book.volumes = vec![
            Volume {
                title: Some("第一卷".into()),
                number: Some(1),
                chapters: vec![Chapter {
                    title: "第一章".into(),
                    number: Some(1),
                    kind: ChapterKind::Numbered,
                    blocks: vec![Block::Para("x".into())],
                    source_line: 0,
                }],
            },
            Volume {
                title: Some("第二卷".into()),
                number: Some(2),
                chapters: vec![Chapter {
                    title: "第二章".into(),
                    number: Some(2),
                    kind: ChapterKind::Numbered,
                    blocks: vec![Block::Para("y".into())],
                    source_line: 0,
                }],
            },
        ];
        let files: Vec<(String, &Chapter, Option<&str>)> = vec![
            (
                "text/chap_0001.xhtml".into(),
                &book.volumes[0].chapters[0],
                Some("第一卷"),
            ),
            (
                "text/chap_0002.xhtml".into(),
                &book.volumes[1].chapters[0],
                Some("第二卷"),
            ),
        ];
        let nav = nav_document(&book, &files, "zh-Hans", true);
        assert!(nav.contains("第一卷"));
        assert!(nav.contains("<ol>"));
        assert!(nav.contains("epub:type=\"landmarks\""));
        // Nested list: the volume entry owns an inner <ol>.
        assert!(nav.matches("<ol>").count() >= 3);
    }
}
