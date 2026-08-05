//! Encoding detection for Chinese plain-text novels.
//!
//! `chardetng` alone is not reliable enough here: novel dumps are often short,
//! start with an ASCII-only header, or mix a GB18030 body with stray Latin-1
//! bytes from a scraper. So we decode with every plausible candidate and score
//! the *result* — mojibake has a very recognisable signature (replacement
//! characters, private-use codepoints, half-width katakana, Latin-1 accent
//! soup) that is far easier to detect than guessing from the raw bytes.

use anyhow::{bail, Result};
use encoding_rs::{
    Encoding, BIG5, EUC_KR, GB18030, SHIFT_JIS, UTF_16BE, UTF_16LE, UTF_8, WINDOWS_1252,
};

use crate::util::cjk_count;

/// Candidate encodings, ordered by how likely they are for this corpus.
const CANDIDATES: &[&Encoding] = &[
    UTF_8,
    GB18030, // superset of GBK/GB2312 — always prefer it over plain GBK
    BIG5,
    UTF_16LE,
    UTF_16BE,
    SHIFT_JIS,
    EUC_KR,
    WINDOWS_1252,
];

#[derive(Debug, Clone)]
pub struct Candidate {
    pub label: String,
    pub score: f32,
    pub replacements: usize,
}

#[derive(Debug)]
pub struct Decoded {
    pub text: String,
    pub label: String,
    pub confidence: f32,
    pub replacements: usize,
    /// All scored candidates, best first — surfaced in the conversion report.
    pub candidates: Vec<Candidate>,
    /// Set when a byte-order mark determined the answer outright.
    pub from_bom: bool,
}

/// Decode `bytes`, optionally forcing an encoding by label (e.g. `gbk`).
pub fn decode(bytes: &[u8], forced: Option<&str>) -> Result<Decoded> {
    if let Some(label) = forced {
        let enc = Encoding::for_label(label.as_bytes())
            .ok_or_else(|| anyhow::anyhow!("unknown encoding label: {label}"))?;
        let (text, _, had_errors) = enc.decode(strip_bom(bytes, enc));
        let text = text.into_owned();
        let replacements = count_replacements(&text);
        return Ok(Decoded {
            label: enc.name().to_string(),
            confidence: if had_errors { 0.5 } else { 1.0 },
            replacements,
            candidates: Vec::new(),
            from_bom: false,
            text,
        });
    }

    if let Some(dec) = decode_by_bom(bytes) {
        return Ok(dec);
    }

    // A clean UTF-8 parse is decisive: no other multi-byte encoding produces
    // valid UTF-8 by accident at any meaningful length.
    if let Ok(s) = std::str::from_utf8(bytes) {
        if !s.is_empty() {
            return Ok(Decoded {
                text: s.to_string(),
                label: "UTF-8".into(),
                confidence: 1.0,
                replacements: 0,
                candidates: Vec::new(),
                from_bom: false,
            });
        }
    }

    // Sample the middle of the file for scoring: headers are often pure ASCII
    // and would make every candidate look equally good.
    let sample = sample_bytes(bytes, 256 * 1024);

    let mut scored: Vec<(Candidate, &'static Encoding)> = Vec::new();
    for enc in CANDIDATES {
        // UTF-16 without a BOM is only plausible when NUL bytes are frequent.
        if (*enc == UTF_16LE || *enc == UTF_16BE) && !looks_like_utf16(&sample) {
            continue;
        }
        let (text, _, _) = enc.decode(&sample);
        let replacements = count_replacements(&text);
        let score = score_text(&text, replacements);
        scored.push((
            Candidate {
                label: enc.name().to_string(),
                score,
                replacements,
            },
            *enc,
        ));
    }

    // chardetng gets a vote, used only to break near-ties.
    let mut detector = chardetng::EncodingDetector::new();
    detector.feed(&sample, true);
    let guessed = detector.guess(None, true);
    for (cand, enc) in scored.iter_mut() {
        if *enc == guessed || (guessed.name() == "GBK" && *enc == GB18030) {
            cand.score += 0.04;
        }
    }

    scored.sort_by(|a, b| {
        b.0.score
            .partial_cmp(&a.0.score)
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    let Some((best, enc)) = scored.first() else {
        bail!("could not decode input with any known encoding");
    };

    let (text, _, _) = enc.decode(strip_bom(bytes, enc));
    let text = text.into_owned();
    let replacements = count_replacements(&text);

    // Confidence is the margin over the runner-up: a clear winner means we can
    // stay quiet, a photo-finish means the report should warn the user.
    let runner_up = scored.get(1).map(|(c, _)| c.score).unwrap_or(0.0);
    let confidence = ((best.score - runner_up) * 3.0 + best.score * 0.5).clamp(0.0, 1.0);

    Ok(Decoded {
        label: enc.name().to_string(),
        confidence,
        replacements,
        candidates: scored.into_iter().map(|(c, _)| c).collect(),
        from_bom: false,
        text,
    })
}

fn decode_by_bom(bytes: &[u8]) -> Option<Decoded> {
    let (enc, len) = match bytes {
        [0xEF, 0xBB, 0xBF, ..] => (UTF_8, 3),
        [0xFF, 0xFE, ..] => (UTF_16LE, 2),
        [0xFE, 0xFF, ..] => (UTF_16BE, 2),
        _ => return None,
    };
    let (text, had_errors) = enc.decode_without_bom_handling(&bytes[len..]);
    let text = text.into_owned();
    let replacements = count_replacements(&text);
    Some(Decoded {
        label: format!("{} (BOM)", enc.name()),
        confidence: if had_errors { 0.8 } else { 1.0 },
        replacements,
        candidates: Vec::new(),
        from_bom: true,
        text,
    })
}

fn strip_bom<'a>(bytes: &'a [u8], enc: &'static Encoding) -> &'a [u8] {
    match (enc.name(), bytes) {
        ("UTF-8", [0xEF, 0xBB, 0xBF, rest @ ..]) => rest,
        ("UTF-16LE", [0xFF, 0xFE, rest @ ..]) => rest,
        ("UTF-16BE", [0xFE, 0xFF, rest @ ..]) => rest,
        _ => bytes,
    }
}

fn sample_bytes(bytes: &[u8], max: usize) -> Vec<u8> {
    if bytes.len() <= max {
        return bytes.to_vec();
    }
    // Take from 20% in, aligned to an even offset so UTF-16 stays in phase.
    let start = ((bytes.len() / 5) / 2) * 2;
    let end = (start + max).min(bytes.len());
    bytes[start..end].to_vec()
}

fn looks_like_utf16(bytes: &[u8]) -> bool {
    if bytes.len() < 64 {
        return false;
    }
    let nul = bytes.iter().filter(|b| **b == 0).count();
    nul * 100 / bytes.len() > 15
}

fn count_replacements(s: &str) -> usize {
    s.chars().filter(|c| *c == '\u{FFFD}').count()
}

/// Heuristic quality score for a decoded string, in roughly 0.0..1.0.
///
/// The signal we exploit: correctly decoded Chinese text is almost entirely
/// CJK ideographs, CJK punctuation, ASCII and newlines. Every classic mojibake
/// pattern lands outside that set.
fn score_text(s: &str, replacements: usize) -> f32 {
    let total = s.chars().count();
    if total == 0 {
        return 0.0;
    }

    let mut good = 0usize; // CJK, ASCII printable, CJK punctuation, whitespace
    let mut suspicious = 0usize; // private use, half-width katakana, Latin-1 soup
    let mut fatal = 0usize; // control characters that never appear in prose

    for c in s.chars() {
        let cp = c as u32;
        match cp {
            0x09 | 0x0A | 0x0D | 0x20..=0x7E => good += 1,
            0x3000..=0x303F => good += 1, // CJK punctuation
            0x3400..=0x4DBF | 0x4E00..=0x9FFF => good += 1, // ideographs
            0xFF01..=0xFF5E | 0xFFE0..=0xFFE5 => good += 1, // full-width forms
            0x2010..=0x203B => good += 1, // dashes, quotes, ellipsis
            0xE000..=0xF8FF => suspicious += 2, // private use area
            0xFF61..=0xFF9F => suspicious += 2, // half-width katakana
            0x00A0..=0x00FF => suspicious += 1, // Latin-1 accent soup
            0x0080..=0x009F => fatal += 1, // C1 controls
            0x00..=0x08 | 0x0B | 0x0C | 0x0E..=0x1F => fatal += 1,
            0xFFFD => {} // counted separately
            _ => {}
        }
    }

    let t = total as f32;
    let base = good as f32 / t;
    let penalty =
        (suspicious as f32 / t) * 1.5 + (fatal as f32 / t) * 6.0 + (replacements as f32 / t) * 8.0;

    // Prose should be mostly ideographs; a candidate that yields almost no CJK
    // for a file that clearly contains CJK is wrong even if it "decodes".
    let cjk_bonus = if cjk_count(s) as f32 / t > 0.3 {
        0.10
    } else {
        0.0
    };

    (base + cjk_bonus - penalty).clamp(0.0, 1.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str =
        "第一章 风起\n\n他站在山巅，看着远方的云海翻涌。这一刻，天地间只剩下风声。\n\n\
                          “你终于来了。”那人缓缓转身，脸上带着一丝笑意。\n";

    fn encoded(enc: &'static Encoding) -> Vec<u8> {
        let (bytes, _, _) = enc.encode(SAMPLE);
        bytes.into_owned()
    }

    #[test]
    fn detects_utf8() {
        let d = decode(SAMPLE.as_bytes(), None).unwrap();
        assert_eq!(d.label, "UTF-8");
        assert_eq!(d.text, SAMPLE);
    }

    #[test]
    fn detects_utf8_bom() {
        let mut bytes = vec![0xEF, 0xBB, 0xBF];
        bytes.extend_from_slice(SAMPLE.as_bytes());
        let d = decode(&bytes, None).unwrap();
        assert!(d.from_bom);
        assert_eq!(d.text, SAMPLE);
    }

    #[test]
    fn detects_gb18030() {
        let d = decode(&encoded(GB18030), None).unwrap();
        // encoding_rs reports WHATWG labels, which are lower-case for gb18030.
        assert!(d.label.eq_ignore_ascii_case("gb18030"), "got {}", d.label);
        assert_eq!(d.text, SAMPLE);
        assert_eq!(d.replacements, 0);
    }

    #[test]
    fn detects_big5() {
        let trad = "第一章 風起\n\n他站在山巔，看著遠方的雲海翻湧。這一刻，天地間只剩下風聲。\n";
        let (bytes, _, _) = BIG5.encode(trad);
        let d = decode(&bytes, None).unwrap();
        assert_eq!(d.label, "Big5");
        assert_eq!(d.text, trad);
    }

    #[test]
    fn detects_utf16le_with_bom() {
        let mut bytes = vec![0xFF, 0xFE];
        for u in SAMPLE.encode_utf16() {
            bytes.extend_from_slice(&u.to_le_bytes());
        }
        let d = decode(&bytes, None).unwrap();
        assert_eq!(d.text, SAMPLE);
    }

    #[test]
    fn forced_encoding_is_respected() {
        let d = decode(&encoded(GB18030), Some("gbk")).unwrap();
        assert_eq!(d.text, SAMPLE);
    }

    #[test]
    fn mojibake_scores_below_correct_decoding() {
        let bytes = encoded(GB18030);
        let (wrong, _, _) = WINDOWS_1252.decode(&bytes);
        let (right, _, _) = GB18030.decode(&bytes);
        assert!(score_text(&right, 0) > score_text(&wrong, 0));
    }
}
