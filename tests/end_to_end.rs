//! End-to-end test against a deliberately nasty input.
//!
//! The fixture reproduces what a scraped web novel actually looks like: GB18030
//! bytes, a metadata header, text hard-wrapped at a fixed column, a site
//! watermark stamped into every chapter, 求推荐票 asides, 卷/章 structure, plus
//! 楔子 and 番外 that carry no ordinal.

use std::io::Read;
use std::path::Path;

use encoding_rs::GB18030;
use epubforge::config::{Config, Profile};
use epubforge::{convert, ConvertOptions};

const WRAP_COLUMN: usize = 36;

/// Fold a paragraph at a fixed display column, the way an old TXT dump does.
fn fold(text: &str, cols: usize) -> String {
    let mut out = String::new();
    let mut width = 0usize;
    for c in text.chars() {
        let w = if (c as u32) > 0x2000 { 2 } else { 1 };
        if width + w > cols {
            out.push('\n');
            width = 0;
        }
        out.push(c);
        width += w;
    }
    out.push('\n');
    out
}

fn paragraphs(seed: usize) -> Vec<String> {
    let bank = [
        "他站在山巅，看着远方的云海翻涌，风从袖口灌进来，凉得像是初春的溪水，把他心里那点犹豫也一并吹散了。",
        "这一路走来，见过太多人来了又走，留下的不过是几句没头没尾的话，和一柄早已卷刃的旧剑。",
        "老人从怀里摸出半块干粮，掰开递过来，说吃吧，前面还有三十里山路，饿着肚子走不动的。",
        "夜色沉下来的时候，山下的灯次第亮起，像有人把一把碎星撒进了那片黑里，一颗一颗，安静地烧着。",
        "他忽然想起很多年前的那个黄昏，师父也是这样站在檐下，背对着他，说了一句他当时没听懂的话。",
    ];
    // Real novels do not repeat paragraphs verbatim, and the frequency-based ad
    // detector would rightly be suspicious if they did — so each paragraph gets
    // a unique tail.
    (0..7)
        .map(|i| {
            format!(
                "{}这是本章的第{}段落，编号{}，写在这里只是为了让每一段都各不相同。",
                bank[(seed + i) % bank.len()],
                i + 1,
                seed * 10 + i
            )
        })
        .collect()
}

fn dirty_novel() -> String {
    let mut s = String::new();

    // Scraper header block.
    s.push_str("书名：山海遗音\n");
    s.push_str("作者：测试作者\n");
    s.push_str("分类：玄幻、修真\n");
    s.push_str("简介：一个关于风、山，以及一柄旧剑的故事。\n");
    s.push('\n');

    let push_body = |s: &mut String, seed: usize| {
        for (i, p) in paragraphs(seed).iter().enumerate() {
            s.push_str(&fold(p, WRAP_COLUMN));
            if i == 3 {
                s.push_str("* * *\n");
            }
        }
    };

    // Front matter with no ordinal.
    s.push_str("楔子\n\n");
    push_body(&mut s, 0);
    s.push_str("本书由天天书吧整理制作\n\n");

    let mut chapter = 1;
    for volume in 1..=3 {
        s.push_str(&format!("\n第{volume}卷 风起山海\n\n"));
        for _ in 0..8 {
            s.push_str(&format!("\n第{chapter}章 测试章节标题\n\n"));
            push_body(&mut s, chapter);
            // Per-chapter advertising, three different flavours.
            s.push_str("www.piaotian.com 最新章节请访问飘天文学网\n");
            s.push_str("求推荐票！求收藏！\n");
            s.push_str("本书由天天书吧整理制作\n");
            s.push_str("（本章完）\n\n");
            chapter += 1;
        }
    }

    // Back matter with no ordinal.
    s.push_str("\n番外 后来的事\n\n");
    push_body(&mut s, 3);

    s
}

fn read_zip_entry(path: &Path, name: &str) -> String {
    let file = std::fs::File::open(path).unwrap();
    let mut zip = zip::ZipArchive::new(file).unwrap();
    let mut f = zip
        .by_name(name)
        .unwrap_or_else(|_| panic!("missing {name}"));
    let mut s = String::new();
    f.read_to_string(&mut s).unwrap();
    s
}

fn zip_names(path: &Path) -> Vec<String> {
    let file = std::fs::File::open(path).unwrap();
    let mut zip = zip::ZipArchive::new(file).unwrap();
    (0..zip.len())
        .map(|i| zip.by_index(i).unwrap().name().to_string())
        .collect()
}

#[test]
fn converts_a_realistically_dirty_gbk_novel() {
    let dir = tempfile::tempdir().unwrap();
    let input = dir.path().join("《山海遗音》测试作者(校对版全本).txt");

    // Write the fixture as GB18030 — the encoding most Chinese TXT dumps use.
    let source = dirty_novel();
    let (bytes, _, had_errors) = GB18030.encode(&source);
    assert!(!had_errors, "fixture must be representable in GB18030");
    std::fs::write(&input, &bytes).unwrap();

    let mut cfg = Config::for_profile(Profile::Webnovel);
    cfg.output.dir = Some(dir.path().to_path_buf());

    let opts = ConvertOptions {
        validate: true,
        ..Default::default()
    };
    let conversion = convert(&input, &cfg, &opts).expect("conversion should succeed");
    let a = &conversion.analysis;

    // --- encoding ---------------------------------------------------------
    assert!(
        a.encoding.label.eq_ignore_ascii_case("gb18030"),
        "expected GB18030, got {}",
        a.encoding.label
    );
    assert_eq!(a.encoding.replacements, 0);

    // --- cleaning ---------------------------------------------------------
    assert!(
        a.clean.hard_wrapped,
        "hard wrapping should have been detected"
    );
    assert!(
        a.clean.joined_lines > 100,
        "joined {} lines",
        a.clean.joined_lines
    );
    assert!(
        a.clean.removed_ad_lines() >= 24 * 3,
        "expected the per-chapter watermarks to be removed, got {}",
        a.clean.removed_ad_lines()
    );

    // --- metadata ---------------------------------------------------------
    assert_eq!(a.book.meta.title.as_deref(), Some("山海遗音"));
    assert_eq!(a.book.meta.author.as_deref(), Some("测试作者"));
    assert_eq!(a.book.meta.language.as_deref(), Some("zh-Hans"));
    assert_eq!(a.book.meta.subjects, vec!["玄幻", "修真"]);
    assert!(a.book.meta.description.as_deref().unwrap().contains("旧剑"));

    // --- structure --------------------------------------------------------
    assert_eq!(a.detect.chapter_pattern.as_deref(), Some("cn-chapter"));
    assert_eq!(a.detect.volume_pattern.as_deref(), Some("cn-volume"));
    assert_eq!(a.book.named_volumes().count(), 3);
    // 楔子 and 番外 live outside the volumes, in their own unnamed groups.
    assert_eq!(a.book.volumes.len(), 5);
    assert_eq!(a.book.volumes[0].title, None);
    assert_eq!(a.book.volumes[0].chapters.len(), 1);
    assert_eq!(a.book.volumes[4].title, None);
    assert_eq!(a.book.volumes[4].chapters[0].title, "番外 后来的事");
    // 24 numbered chapters + 楔子 + 番外.
    assert_eq!(a.book.chapter_count(), 26);
    assert!(a.detect.numbering_gaps.is_empty());
    assert!(!a.detect.fallback_used);

    // --- the file itself ---------------------------------------------------
    let output = &conversion.outputs[0];
    assert!(!output.skipped);
    let epub = &output.epub.path;
    assert_eq!(epub.file_name().unwrap(), "山海遗音 - 测试作者.epub");

    let names = zip_names(epub);
    assert_eq!(names[0], "mimetype", "mimetype must be the first entry");
    assert!(names.contains(&"META-INF/container.xml".to_string()));
    assert!(names.contains(&"OEBPS/package.opf".to_string()));
    assert!(names.contains(&"OEBPS/nav.xhtml".to_string()));
    assert!(names.contains(&"OEBPS/toc.ncx".to_string()));
    assert_eq!(
        names
            .iter()
            .filter(|n| n.starts_with("OEBPS/text/chap_"))
            .count(),
        26
    );

    // --- validation -------------------------------------------------------
    let validation = output.validation.as_ref().unwrap();
    assert!(
        validation.is_ok(),
        "validation errors: {:?}",
        validation.issues
    );

    // --- content correctness ----------------------------------------------
    let opf = read_zip_entry(epub, "OEBPS/package.opf");
    assert!(opf.contains("<dc:title id=\"title\">山海遗音</dc:title>"));
    assert!(opf.contains("<dc:creator id=\"creator\">测试作者</dc:creator>"));
    assert!(opf.contains("<dc:language>zh-Hans</dc:language>"));
    assert!(opf.contains("<dc:subject>玄幻</dc:subject>"));
    assert!(opf.contains("properties=\"nav\""));
    assert!(opf.contains("properties=\"cover-image\""));

    let nav = read_zip_entry(epub, "OEBPS/nav.xhtml");
    assert!(nav.contains("风起山海"), "volume titles belong in the TOC");
    // Nested list: one outer <ol> plus one per volume.
    assert!(
        nav.matches("<ol>").count() >= 4,
        "TOC should be two levels deep"
    );
    assert!(nav.contains("epub:type=\"landmarks\""));

    let first = read_zip_entry(epub, "OEBPS/text/chap_0001.xhtml");
    assert!(first.contains("楔子"));
    assert!(first.contains("xml:lang=\"zh-Hans\""));

    // A chapter in the middle: the hard wrapping must be gone and the site
    // watermarks must not have survived into the output.
    let mid = read_zip_entry(epub, "OEBPS/text/chap_0005.xhtml");
    assert!(
        mid.contains("他站在山巅，看着远方的云海翻涌，风从袖口灌进来，凉得像是初春的溪水，把他心里那点犹豫也一并吹散了。")
            || mid.contains("这一路走来，见过太多人来了又走，留下的不过是几句没头没尾的话，和一柄早已卷刃的旧剑。"),
        "paragraphs should be re-joined into single <p> elements"
    );
    assert!(!mid.contains("piaotian"));
    assert!(!mid.contains("求推荐票"));
    assert!(!mid.contains("天天书吧"));
    assert!(!mid.contains("本章完"));
    assert!(
        mid.contains("class=\"sep\""),
        "scene separators should survive"
    );

    // Volume headings render on the first chapter of each volume.
    let vol_start = read_zip_entry(epub, "OEBPS/text/chap_0002.xhtml");
    assert!(vol_start.contains("class=\"volume-title\""));
}

#[test]
fn split_volumes_produces_one_file_per_volume() {
    let dir = tempfile::tempdir().unwrap();
    let input = dir.path().join("山海遗音.txt");
    std::fs::write(&input, dirty_novel()).unwrap();

    let mut cfg = Config::for_profile(Profile::Webnovel);
    cfg.output.dir = Some(dir.path().to_path_buf());
    cfg.output.split_volumes = true;
    cfg.output.filename = "{series} {series_index} - {title}".into();

    let conversion = convert(&input, &cfg, &ConvertOptions::default()).unwrap();
    assert_eq!(conversion.outputs.len(), 3);
    for (i, output) in conversion.outputs.iter().enumerate() {
        assert!(output.epub.path.exists());
        let opf = read_zip_entry(&output.epub.path, "OEBPS/package.opf");
        assert!(opf.contains("belongs-to-collection"));
        assert!(
            opf.contains(&format!("group-position\">{}", i + 1)),
            "volume {} should carry its series position",
            i + 1
        );
    }
}

#[test]
fn existing_output_is_not_clobbered_without_force() {
    let dir = tempfile::tempdir().unwrap();
    let input = dir.path().join("山海遗音.txt");
    std::fs::write(&input, dirty_novel()).unwrap();

    let mut cfg = Config::for_profile(Profile::Webnovel);
    cfg.output.dir = Some(dir.path().to_path_buf());

    let first = convert(&input, &cfg, &ConvertOptions::default()).unwrap();
    assert!(!first.outputs[0].skipped);

    let second = convert(&input, &cfg, &ConvertOptions::default()).unwrap();
    assert!(
        second.outputs[0].skipped,
        "second run must not overwrite silently"
    );

    let forced = convert(
        &input,
        &cfg,
        &ConvertOptions {
            force: true,
            ..Default::default()
        },
    )
    .unwrap();
    assert!(!forced.outputs[0].skipped);
}

#[test]
fn identifier_is_stable_across_runs() {
    let dir = tempfile::tempdir().unwrap();
    let input = dir.path().join("山海遗音.txt");
    std::fs::write(&input, dirty_novel()).unwrap();

    let mut cfg = Config::for_profile(Profile::Webnovel);
    cfg.output.dir = Some(dir.path().to_path_buf());

    let a = convert(&input, &cfg, &ConvertOptions::default()).unwrap();
    let b = convert(
        &input,
        &cfg,
        &ConvertOptions {
            force: true,
            ..Default::default()
        },
    )
    .unwrap();

    assert_eq!(
        a.analysis.book.meta.identifier, b.analysis.book.meta.identifier,
        "re-converting the same book must keep its library identity"
    );
}
