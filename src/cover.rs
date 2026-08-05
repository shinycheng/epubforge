//! Cover generation.
//!
//! A cover is not decoration: it is how the book is identified in every library
//! grid (Apple Books, Calibre, KOReader, 微信读书). A TXT has none, so we make
//! one from the title and author — deterministically, so the same book always
//! gets the same colours.
//!
//! The cover is authored as SVG and rasterised to PNG when the `cover` feature
//! is enabled, because a few e-ink readers ignore SVG cover images. Without the
//! feature (or without any usable font) the SVG is embedded as-is.

use std::path::Path;

use anyhow::{Context, Result};
use sha2::{Digest, Sha256};

use crate::book::Metadata;
use crate::config::CoverMode;
use crate::util::str_width;

const WIDTH: u32 = 1600;
const HEIGHT: u32 = 2400;

#[derive(Debug, Clone)]
pub struct CoverImage {
    pub data: Vec<u8>,
    pub media_type: &'static str,
    pub extension: &'static str,
    /// True when the image was generated rather than supplied by the user.
    pub generated: bool,
}

/// Build the cover for a book, if one is wanted.
pub fn build(meta: &Metadata, mode: &CoverMode) -> Result<Option<CoverImage>> {
    match mode {
        CoverMode::None => Ok(None),
        CoverMode::File(path) => Ok(Some(from_file(path)?)),
        CoverMode::Auto => Ok(Some(generate(meta))),
    }
}

fn from_file(path: &Path) -> Result<CoverImage> {
    let data =
        std::fs::read(path).with_context(|| format!("reading cover image {}", path.display()))?;
    let (media_type, extension) = sniff(&data, path)
        .with_context(|| format!("unrecognised cover image format: {}", path.display()))?;
    Ok(CoverImage {
        data,
        media_type,
        extension,
        generated: false,
    })
}

fn sniff(data: &[u8], path: &Path) -> Option<(&'static str, &'static str)> {
    match data {
        [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, ..] => Some(("image/png", "png")),
        [0xFF, 0xD8, 0xFF, ..] => Some(("image/jpeg", "jpg")),
        [b'G', b'I', b'F', b'8', ..] => Some(("image/gif", "gif")),
        [b'R', b'I', b'F', b'F', _, _, _, _, b'W', b'E', b'B', b'P', ..] => {
            Some(("image/webp", "webp"))
        }
        _ => {
            // SVG has no magic number; fall back to the extension plus a sniff.
            let ext = path.extension()?.to_str()?.to_ascii_lowercase();
            let head = String::from_utf8_lossy(&data[..data.len().min(512)]);
            if ext == "svg" || head.contains("<svg") {
                Some(("image/svg+xml", "svg"))
            } else {
                None
            }
        }
    }
}

/// Generate a cover from the metadata. Never fails: the SVG path always works.
pub fn generate(meta: &Metadata) -> CoverImage {
    let svg = render_svg(meta);

    #[cfg(feature = "cover")]
    {
        if let Some(png) = rasterize(&svg) {
            return CoverImage {
                data: png,
                media_type: "image/png",
                extension: "png",
                generated: true,
            };
        }
    }

    CoverImage {
        data: svg.into_bytes(),
        media_type: "image/svg+xml",
        extension: "svg",
        generated: true,
    }
}

/// Font stack covering macOS, Windows, Linux and the Docker image.
const FONT_STACK: &str = "PingFang SC, Hiragino Sans GB, Microsoft YaHei, \
     Noto Sans CJK SC, Noto Sans SC, Source Han Sans SC, WenQuanYi Micro Hei, \
     Heiti SC, SimHei, sans-serif";

/// Foreground colours. Kept as constants so no `"#` sequence ever sits inside a
/// raw string literal, which would close it early.
const TITLE_FILL: &str = "#f6f4ef";
const SUB_FILL: &str = "#e8e4dc";

fn render_svg(meta: &Metadata) -> String {
    let title = meta.title_or_default();
    let author = meta.author_or_default();

    let (bg_top, bg_bottom, accent) = palette(title);
    let (title_lines, title_size) = layout_title(title);

    let mut body = String::new();

    // Title block, vertically centred in the upper two-thirds.
    let line_height = (title_size as f32 * 1.28) as i32;
    let block_height = line_height * title_lines.len() as i32;
    let start_y = (HEIGHT as i32 * 42 / 100) - block_height / 2 + title_size as i32;

    for (i, line) in title_lines.iter().enumerate() {
        body.push_str(&format!(
            r#"<text x="{cx}" y="{y}" font-size="{size}" fill="{fill}" font-family="{font}" font-weight="700" text-anchor="middle" letter-spacing="{ls}">{text}</text>"#,
            cx = WIDTH / 2,
            y = start_y + line_height * i as i32,
            size = title_size,
            fill = TITLE_FILL,
            font = FONT_STACK,
            ls = title_size / 20,
            text = crate::util::escape_xml(line),
        ));
    }

    // Rule between title and author.
    let rule_y = start_y + line_height * title_lines.len() as i32 + 90;
    body.push_str(&format!(
        r#"<rect x="{x}" y="{y}" width="{w}" height="6" fill="{accent}" opacity="0.9"/>"#,
        x = WIDTH / 2 - 160,
        y = rule_y,
        w = 320,
    ));

    body.push_str(&format!(
        r#"<text x="{cx}" y="{y}" font-size="64" fill="{fill}" font-family="{font}" text-anchor="middle" opacity="0.92">{author}</text>"#,
        cx = WIDTH / 2,
        y = rule_y + 130,
        fill = SUB_FILL,
        font = FONT_STACK,
        author = crate::util::escape_xml(author),
    ));

    if let Some(series) = &meta.series {
        let label = match meta.series_index {
            Some(i) if i.fract() == 0.0 => format!("{} · 第 {} 部", series, i as i64),
            Some(i) => format!("{series} · {i}"),
            None => series.clone(),
        };
        body.push_str(&format!(
            r#"<text x="{cx}" y="240" font-size="48" fill="{fill}" font-family="{font}" text-anchor="middle" opacity="0.75" letter-spacing="6">{label}</text>"#,
            cx = WIDTH / 2,
            fill = SUB_FILL,
            font = FONT_STACK,
            label = crate::util::escape_xml(&label),
        ));
    }

    format!(
        r##"<?xml version="1.0" encoding="UTF-8"?>
<svg xmlns="http://www.w3.org/2000/svg" width="{w}" height="{h}" viewBox="0 0 {w} {h}">
  <defs>
    <linearGradient id="bg" x1="0" y1="0" x2="0.35" y2="1">
      <stop offset="0%" stop-color="{top}"/>
      <stop offset="100%" stop-color="{bottom}"/>
    </linearGradient>
  </defs>
  <rect width="{w}" height="{h}" fill="url(#bg)"/>
  <circle cx="{cw}" cy="{ch}" r="{r}" fill="{accent}" opacity="0.10"/>
  <rect x="60" y="60" width="{iw}" height="{ih}" fill="none" stroke="{accent}" stroke-width="4" opacity="0.45"/>
  {body}
</svg>
"##,
        w = WIDTH,
        h = HEIGHT,
        top = bg_top,
        bottom = bg_bottom,
        accent = accent,
        cw = WIDTH as i32 - 180,
        ch = HEIGHT as i32 - 260,
        r = WIDTH / 2,
        iw = WIDTH - 120,
        ih = HEIGHT - 120,
        body = body,
    )
}

/// Wrap the title and pick a font size that fills the cover without overflowing.
fn layout_title(title: &str) -> (Vec<String>, u32) {
    let width = str_width(title);
    let has_cjk = crate::util::cjk_count(title) > 0;

    // Line length in display columns (one CJK glyph = 2). Short Chinese titles
    // belong on a single line — breaking 《活着》 across two lines looks broken,
    // not designed — so only longer ones get wrapped into a block.
    let per_line = if has_cjk {
        let chars = title.chars().filter(|c| !c.is_whitespace()).count();
        if chars <= 7 {
            width.max(2)
        } else {
            (2 * (chars as f32 * 1.5).sqrt().ceil() as usize).clamp(10, 20)
        }
    } else {
        ((width as f32 * 3.0).sqrt().ceil() as usize).clamp(10, 24)
    };

    let lines = wrap(title, per_line, has_cjk);
    let longest = lines.iter().map(|l| str_width(l)).max().unwrap_or(1).max(1);

    // 80% of the canvas width, divided by the widest line. `str_width` counts a
    // CJK glyph as 2 columns, which is exactly one em, hence the /2.
    let size = ((WIDTH as f32 * 0.80) / (longest as f32 / 2.0)) as u32;
    let size = size.clamp(48, 220);

    // Keep the block from running past the author rule.
    let max_lines = 6;
    let lines = if lines.len() > max_lines {
        let mut trimmed: Vec<String> = lines.into_iter().take(max_lines).collect();
        if let Some(last) = trimmed.last_mut() {
            last.push('…');
        }
        trimmed
    } else {
        lines
    };

    (lines, size)
}

fn wrap(text: &str, per_line: usize, by_char: bool) -> Vec<String> {
    let mut lines = Vec::new();
    if by_char {
        let mut current = String::new();
        let mut w = 0usize;
        for c in text.chars() {
            let cw = crate::util::char_width(c);
            if w + cw > per_line && !current.is_empty() {
                lines.push(std::mem::take(&mut current));
                w = 0;
            }
            current.push(c);
            w += cw;
        }
        if !current.is_empty() {
            lines.push(current);
        }
    } else {
        let mut current = String::new();
        for word in text.split_whitespace() {
            if !current.is_empty() && str_width(&current) + 1 + str_width(word) > per_line {
                lines.push(std::mem::take(&mut current));
            }
            if !current.is_empty() {
                current.push(' ');
            }
            current.push_str(word);
        }
        if !current.is_empty() {
            lines.push(current);
        }
    }
    if lines.is_empty() {
        lines.push(text.to_string());
    }
    lines
}

/// Deterministic palette: the same title always yields the same cover.
fn palette(seed: &str) -> (String, String, String) {
    let digest = Sha256::digest(seed.as_bytes());
    // u32, not u16: 255 * 360 overflows a u16 and panics in debug builds.
    let hue = (u32::from(digest[0]) * 360 / 255) as f32;

    let top = hsl_to_hex(hue, 0.34, 0.30);
    let bottom = hsl_to_hex((hue + 24.0) % 360.0, 0.42, 0.13);
    let accent = hsl_to_hex((hue + 186.0) % 360.0, 0.55, 0.62);
    (top, bottom, accent)
}

fn hsl_to_hex(h: f32, s: f32, l: f32) -> String {
    let c = (1.0 - (2.0 * l - 1.0).abs()) * s;
    let hp = h / 60.0;
    let x = c * (1.0 - (hp % 2.0 - 1.0).abs());
    let (r, g, b) = match hp as u32 {
        0 => (c, x, 0.0),
        1 => (x, c, 0.0),
        2 => (0.0, c, x),
        3 => (0.0, x, c),
        4 => (x, 0.0, c),
        _ => (c, 0.0, x),
    };
    let m = l - c / 2.0;
    format!(
        "#{:02x}{:02x}{:02x}",
        (((r + m) * 255.0).round() as i32).clamp(0, 255),
        (((g + m) * 255.0).round() as i32).clamp(0, 255),
        (((b + m) * 255.0).round() as i32).clamp(0, 255),
    )
}

#[cfg(feature = "cover")]
fn rasterize(svg: &str) -> Option<Vec<u8>> {
    use resvg::tiny_skia;
    use resvg::usvg;

    let mut opt = usvg::Options::default();
    opt.fontdb_mut().load_system_fonts();
    // Without at least one CJK-capable font the title would render as blank
    // boxes; embedding the SVG is strictly better than shipping that.
    let family = first_available_family(&opt.fontdb)?;
    opt.font_family = family;

    let tree = usvg::Tree::from_str(svg, &opt).ok()?;
    let size = tree.size().to_int_size();
    let mut pixmap = tiny_skia::Pixmap::new(size.width(), size.height())?;
    resvg::render(&tree, tiny_skia::Transform::default(), &mut pixmap.as_mut());
    pixmap.encode_png().ok()
}

#[cfg(feature = "cover")]
fn first_available_family(db: &resvg::usvg::fontdb::Database) -> Option<String> {
    let wanted = [
        "PingFang SC",
        "Hiragino Sans GB",
        "Microsoft YaHei",
        "Noto Sans CJK SC",
        "Noto Sans SC",
        "Source Han Sans SC",
        "WenQuanYi Micro Hei",
        "Heiti SC",
        "SimHei",
        "Arial",
        "DejaVu Sans",
    ];
    let available: Vec<String> = db
        .faces()
        .flat_map(|f| {
            f.families
                .iter()
                .map(|(name, _)| name.clone())
                .collect::<Vec<_>>()
        })
        .collect();
    wanted
        .iter()
        .find(|w| available.iter().any(|a| a.eq_ignore_ascii_case(w)))
        .map(|s| s.to_string())
        .or_else(|| available.into_iter().next())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn meta(title: &str) -> Metadata {
        Metadata {
            title: Some(title.into()),
            author: Some("测试作者".into()),
            ..Default::default()
        }
    }

    #[test]
    fn palette_is_deterministic() {
        assert_eq!(palette("剑来"), palette("剑来"));
        assert_ne!(palette("剑来"), palette("三体"));
    }

    #[test]
    fn palette_never_overflows_for_any_hash_byte() {
        // Exercises the full 0..=255 range of the first digest byte.
        for i in 0..2000 {
            let _ = palette(&format!("书名{i}"));
        }
    }

    #[test]
    fn hsl_conversion() {
        assert_eq!(hsl_to_hex(0.0, 0.0, 0.0), "#000000");
        assert_eq!(hsl_to_hex(0.0, 0.0, 1.0), "#ffffff");
    }

    #[test]
    fn wraps_cjk_title_by_character() {
        let (lines, size) = layout_title("大奉打更人");
        assert!(!lines.is_empty());
        assert!((48..=220).contains(&size));
        assert_eq!(lines.concat(), "大奉打更人");
    }

    #[test]
    fn wraps_latin_title_by_word() {
        let (lines, _) = layout_title("The Lord of the Rings");
        assert!(lines.iter().all(|l| !l.starts_with(' ')));
        assert_eq!(lines.join(" "), "The Lord of the Rings");
    }

    #[test]
    fn long_title_is_truncated_to_six_lines() {
        let long = "这是一个非常非常非常非常非常非常非常非常非常非常非常非常长的书名".repeat(3);
        let (lines, _) = layout_title(&long);
        assert!(lines.len() <= 6);
    }

    #[test]
    fn generated_svg_is_well_formed_enough() {
        let svg = render_svg(&meta("测试书名"));
        assert!(svg.starts_with("<?xml"));
        assert!(svg.contains("</svg>"));
        assert!(svg.contains("测试书名"));
        assert!(svg.contains("测试作者"));
    }

    #[test]
    fn escapes_titles_with_markup() {
        let svg = render_svg(&meta("<script>&"));
        assert!(!svg.contains("<script>"));
        assert!(svg.contains("&lt;script&gt;&amp;"));
    }

    #[test]
    fn generate_always_produces_something() {
        let c = generate(&meta("测试"));
        assert!(!c.data.is_empty());
        assert!(c.generated);
    }

    #[test]
    fn sniffs_png_and_jpeg() {
        let png = [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 0, 0];
        assert_eq!(sniff(&png, Path::new("a.png")).unwrap().0, "image/png");
        let jpg = [0xFF, 0xD8, 0xFF, 0xE0, 0, 0];
        assert_eq!(sniff(&jpg, Path::new("a.jpg")).unwrap().0, "image/jpeg");
    }
}
