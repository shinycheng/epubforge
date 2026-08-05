//! Small helpers shared across the pipeline: CJK-aware width, XML escaping,
//! and Chinese numeral parsing (needed to validate chapter numbering).

/// Display width of a character in terminal / typographic columns.
/// CJK ideographs, kana, Hangul and full-width forms count as 2.
pub fn char_width(c: char) -> usize {
    let cp = c as u32;
    match cp {
        // Combining marks and zero-width characters.
        0x0300..=0x036F | 0x200B..=0x200F | 0xFEFF => 0,
        // CJK Radicals, Kangxi, ideographic punctuation
        0x2E80..=0x303E
        // Hiragana, Katakana, Bopomofo, Hangul Compatibility Jamo, Kanbun
        | 0x3041..=0x33FF
        // CJK Unified Ideographs Extension A + CJK Unified Ideographs
        | 0x3400..=0x4DBF | 0x4E00..=0x9FFF
        // Yi syllables, Hangul syllables
        | 0xA000..=0xA4CF | 0xAC00..=0xD7A3
        // CJK Compatibility Ideographs
        | 0xF900..=0xFAFF
        // Vertical forms, CJK Compatibility Forms, small form variants
        | 0xFE10..=0xFE6F
        // Full-width forms
        | 0xFF00..=0xFF60 | 0xFFE0..=0xFFE6 => 2,
        // Supplementary ideographic plane
        0x20000..=0x3FFFD => 2,
        _ => 1,
    }
}

/// Display width of a string.
pub fn str_width(s: &str) -> usize {
    s.chars().map(char_width).sum()
}

/// Number of CJK ideographs in a string. Used for encoding confidence scoring.
pub fn cjk_count(s: &str) -> usize {
    s.chars()
        .filter(|c| {
            let cp = *c as u32;
            (0x3400..=0x4DBF).contains(&cp)
                || (0x4E00..=0x9FFF).contains(&cp)
                || (0xF900..=0xFAFF).contains(&cp)
        })
        .count()
}

/// Escape text for inclusion in XML character data or a double-quoted attribute.
pub fn escape_xml(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 16);
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            // Strip control characters that are illegal in XML 1.0.
            c if (c as u32) < 0x20 && c != '\t' && c != '\n' && c != '\r' => {}
            c => out.push(c),
        }
    }
    out
}

const CN_DIGITS: [(char, u64); 22] = [
    ('零', 0),
    ('〇', 0),
    ('○', 0),
    ('一', 1),
    ('壹', 1),
    ('二', 2),
    ('两', 2),
    ('兩', 2),
    ('贰', 2),
    ('三', 3),
    ('叁', 3),
    ('四', 4),
    ('肆', 4),
    ('五', 5),
    ('伍', 5),
    ('六', 6),
    ('陆', 6),
    ('七', 7),
    ('柒', 7),
    ('八', 8),
    ('九', 9),
    ('玖', 9),
];

fn cn_digit(c: char) -> Option<u64> {
    CN_DIGITS.iter().find(|(k, _)| *k == c).map(|(_, v)| *v)
}

fn cn_unit(c: char) -> Option<u64> {
    match c {
        '十' | '拾' => Some(10),
        '百' | '佰' => Some(100),
        '千' | '仟' => Some(1000),
        '万' | '萬' => Some(10_000),
        '亿' | '億' => Some(100_000_000),
        _ => None,
    }
}

/// Parse a chapter/volume ordinal written in Arabic digits, full-width digits,
/// Chinese numerals, or Roman numerals. Returns `None` if it is not a number.
///
/// Handles the forms that actually show up in novel headings: `12`, `１２`,
/// `十二`, `一百零八`, `二〇一`, `廿三`, `XIV`.
pub fn parse_ordinal(s: &str) -> Option<u64> {
    let s: String = s.trim().chars().filter(|c| !c.is_whitespace()).collect();
    if s.is_empty() {
        return None;
    }

    // Arabic and full-width digits.
    let normalized: String = s
        .chars()
        .map(|c| match c {
            '０'..='９' => char::from_u32(c as u32 - 0xFF10 + 0x30).unwrap_or(c),
            c => c,
        })
        .collect();
    if normalized.chars().all(|c| c.is_ascii_digit()) {
        return normalized.parse::<u64>().ok();
    }

    if let Some(v) = parse_roman(&normalized) {
        return Some(v);
    }

    // 廿/卅/卌 are archaic shorthands for 20/30/40 and appear in older texts.
    let s: String = s
        .chars()
        .flat_map(|c| match c {
            '廿' => vec!['二', '十'],
            '卅' => vec!['三', '十'],
            '卌' => vec!['四', '十'],
            c => vec![c],
        })
        .collect();

    // Positional form without units, e.g. 二〇一九 (a year-like sequence).
    if s.chars().count() >= 2 && s.chars().all(|c| cn_digit(c).is_some()) {
        let mut v: u64 = 0;
        for c in s.chars() {
            v = v.checked_mul(10)?.checked_add(cn_digit(c)?)?;
        }
        return Some(v);
    }

    // Standard multiplicative form, e.g. 一千零八十五.
    let mut total: u64 = 0;
    let mut section: u64 = 0;
    let mut current: u64 = 0;
    let mut seen_any = false;

    for c in s.chars() {
        if let Some(d) = cn_digit(c) {
            current = d;
            seen_any = true;
            continue;
        }
        let u = cn_unit(c)?;
        seen_any = true;
        if u >= 10_000 {
            section = (section + current) * u;
            total += section;
            section = 0;
        } else {
            // Bare 十 means 10 (十二 = 12), not 0.
            let mult = if current == 0 { 1 } else { current };
            section += mult * u;
        }
        current = 0;
    }

    if !seen_any {
        return None;
    }
    Some(total + section + current)
}

fn parse_roman(s: &str) -> Option<u64> {
    if s.is_empty() || !s.chars().all(|c| "IVXLCDMivxlcdm".contains(c)) {
        return None;
    }
    let val = |c: char| -> u64 {
        match c.to_ascii_uppercase() {
            'I' => 1,
            'V' => 5,
            'X' => 10,
            'L' => 50,
            'C' => 100,
            'D' => 500,
            'M' => 1000,
            _ => 0,
        }
    };
    let chars: Vec<char> = s.chars().collect();
    let mut total: i64 = 0;
    for i in 0..chars.len() {
        let v = val(chars[i]) as i64;
        let next = chars.get(i + 1).map(|c| val(*c) as i64).unwrap_or(0);
        // Subtractive notation: IV = 4, IX = 9, XC = 90.
        if v < next {
            total -= v;
        } else {
            total += v;
        }
    }
    if total <= 0 {
        None
    } else {
        Some(total as u64)
    }
}

/// Collapse a string to a stable slug usable as an XML id or file name stem.
pub fn slug(s: &str, fallback: &str) -> String {
    let mut out: String = s
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() {
                c.to_ascii_lowercase()
            } else {
                '-'
            }
        })
        .collect();
    while out.contains("--") {
        out = out.replace("--", "-");
    }
    let out = out.trim_matches('-').to_string();
    if out.is_empty() {
        fallback.to_string()
    } else {
        out.chars().take(48).collect()
    }
}

/// True when the line looks like it terminates a sentence — used by the
/// hard-wrap joiner to decide whether the next line is a continuation.
pub fn ends_sentence(line: &str) -> bool {
    const TERMINALS: &[char] = &[
        '。', '！', '？', '…', '"', '”', '’', '』', '」', '）', ')', '】', '》', '〉', '—', '.',
        '!', '?', ':', '：', '；', ';', '·',
    ];
    match line.chars().last() {
        Some(c) => TERMINALS.contains(&c),
        None => true,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn widths() {
        assert_eq!(str_width("abc"), 3);
        assert_eq!(str_width("第一章"), 6);
        assert_eq!(str_width("第1章"), 5);
    }

    #[test]
    fn arabic_and_fullwidth() {
        assert_eq!(parse_ordinal("12"), Some(12));
        assert_eq!(parse_ordinal("１２"), Some(12));
        assert_eq!(parse_ordinal("0007"), Some(7));
    }

    #[test]
    fn chinese_numerals() {
        assert_eq!(parse_ordinal("一"), Some(1));
        assert_eq!(parse_ordinal("十"), Some(10));
        assert_eq!(parse_ordinal("十二"), Some(12));
        assert_eq!(parse_ordinal("二十"), Some(20));
        assert_eq!(parse_ordinal("一百零八"), Some(108));
        assert_eq!(parse_ordinal("一千零八十五"), Some(1085));
        assert_eq!(parse_ordinal("两千零一"), Some(2001));
        assert_eq!(parse_ordinal("廿三"), Some(23));
        assert_eq!(parse_ordinal("二〇一九"), Some(2019));
    }

    #[test]
    fn roman() {
        assert_eq!(parse_ordinal("IV"), Some(4));
        assert_eq!(parse_ordinal("XIV"), Some(14));
        assert_eq!(parse_ordinal("MCMXCIV"), Some(1994));
    }

    #[test]
    fn not_numbers() {
        assert_eq!(parse_ordinal(""), None);
        assert_eq!(parse_ordinal("你好"), None);
    }

    #[test]
    fn xml_escaping() {
        assert_eq!(escape_xml("a<b>&\"c\""), "a&lt;b&gt;&amp;&quot;c&quot;");
    }
}
