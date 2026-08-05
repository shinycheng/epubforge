//! Built-in EPUB validation.
//!
//! `epubcheck` is the reference validator, but it is a Java application and
//! cannot be bundled into a single static binary. So we re-open the file we
//! just wrote and check the invariants that actually break readers in practice.
//! When `epubcheck` happens to be installed, [`run_epubcheck`] defers to it for
//! the full spec sweep.

use std::io::Read;
use std::path::Path;
use std::process::Command;

use anyhow::{Context, Result};
use quick_xml::events::Event;
use quick_xml::Reader;

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub enum Severity {
    Warning,
    Error,
}

#[derive(Debug, Clone)]
pub struct Issue {
    pub severity: Severity,
    pub message: String,
}

impl Issue {
    fn error(msg: impl Into<String>) -> Self {
        Issue {
            severity: Severity::Error,
            message: msg.into(),
        }
    }
    fn warn(msg: impl Into<String>) -> Self {
        Issue {
            severity: Severity::Warning,
            message: msg.into(),
        }
    }
}

#[derive(Debug, Default)]
pub struct ValidationReport {
    pub issues: Vec<Issue>,
    pub documents_checked: usize,
    pub epubcheck: Option<String>,
}

impl ValidationReport {
    pub fn errors(&self) -> usize {
        self.issues
            .iter()
            .filter(|i| i.severity == Severity::Error)
            .count()
    }
    pub fn warnings(&self) -> usize {
        self.issues
            .iter()
            .filter(|i| i.severity == Severity::Warning)
            .count()
    }
    pub fn is_ok(&self) -> bool {
        self.errors() == 0
    }
}

/// Validate a written `.epub` by re-reading it from disk.
pub fn validate(path: &Path) -> Result<ValidationReport> {
    let mut report = ValidationReport::default();
    let file = std::fs::File::open(path)
        .with_context(|| format!("opening {} for validation", path.display()))?;
    let mut zip = zip::ZipArchive::new(file)
        .with_context(|| format!("{} is not a valid zip container", path.display()))?;

    // --- container invariants --------------------------------------------
    match zip.by_index_raw(0) {
        Ok(first) => {
            if first.name() != "mimetype" {
                report.issues.push(Issue::error(format!(
                    "第一个 zip 条目必须是 mimetype，实际是 `{}`",
                    first.name()
                )));
            } else if first.compression() != zip::CompressionMethod::Stored {
                report
                    .issues
                    .push(Issue::error("mimetype 条目必须以 Stored（不压缩）方式存储"));
            }
        }
        Err(e) => report
            .issues
            .push(Issue::error(format!("无法读取首个 zip 条目: {e}"))),
    }

    let names: Vec<String> = (0..zip.len())
        .filter_map(|i| zip.by_index(i).ok().map(|f| f.name().to_string()))
        .collect();

    for required in ["mimetype", "META-INF/container.xml", "OEBPS/package.opf"] {
        if !names.iter().any(|n| n == required) {
            report
                .issues
                .push(Issue::error(format!("缺少必需文件 {required}")));
        }
    }

    if let Ok(mut f) = zip.by_name("mimetype") {
        let mut s = String::new();
        f.read_to_string(&mut s).ok();
        if s.trim() != "application/epub+zip" {
            report
                .issues
                .push(Issue::error(format!("mimetype 内容错误: `{}`", s.trim())));
        }
    }

    // --- OPF: manifest / spine consistency --------------------------------
    let opf = read_entry(&mut zip, "OEBPS/package.opf")?;
    let (manifest, spine, has_nav) = parse_opf(&opf, &mut report);

    for (id, href) in &manifest {
        let full = format!("OEBPS/{href}");
        if !names.iter().any(|n| n == &full) {
            report.issues.push(Issue::error(format!(
                "manifest 项 `{id}` 指向不存在的文件 {href}"
            )));
        }
    }
    for idref in &spine {
        if !manifest.iter().any(|(id, _)| id == idref) {
            report.issues.push(Issue::error(format!(
                "spine 引用了不存在的 manifest id `{idref}`"
            )));
        }
    }
    if spine.is_empty() {
        report
            .issues
            .push(Issue::error("spine 为空，阅读器将无法翻页"));
    }
    if !has_nav {
        report.issues.push(Issue::error(
            "manifest 中缺少 properties=\"nav\" 的导航文档",
        ));
    }

    let mut ids = manifest
        .iter()
        .map(|(id, _)| id.clone())
        .collect::<Vec<_>>();
    ids.sort();
    let before = ids.len();
    ids.dedup();
    if ids.len() != before {
        report.issues.push(Issue::error("manifest 中存在重复的 id"));
    }

    // --- every XHTML document must be well-formed XML ---------------------
    let xhtml: Vec<String> = names
        .iter()
        .filter(|n| n.ends_with(".xhtml") || n.ends_with(".ncx") || n.ends_with(".opf"))
        .cloned()
        .collect();
    for name in xhtml {
        let content = read_entry(&mut zip, &name)?;
        report.documents_checked += 1;
        if let Err(e) = check_well_formed(&content) {
            report
                .issues
                .push(Issue::error(format!("{name} 不是良构 XML: {e}")));
        }
    }

    // --- quality warnings --------------------------------------------------
    if !names.iter().any(|n| n == "OEBPS/toc.ncx") {
        report.issues.push(Issue::warn(
            "未生成 toc.ncx，EPUB 2 时代的老设备可能看不到目录",
        ));
    }
    if !names.iter().any(|n| n.starts_with("OEBPS/image/cover.")) {
        report
            .issues
            .push(Issue::warn("未包含封面图，书库中将显示为空白卡片"));
    }

    Ok(report)
}

fn read_entry<R: std::io::Read + std::io::Seek>(
    zip: &mut zip::ZipArchive<R>,
    name: &str,
) -> Result<String> {
    let mut f = zip
        .by_name(name)
        .with_context(|| format!("reading {name} from the container"))?;
    let mut buf = String::new();
    f.read_to_string(&mut buf)?;
    Ok(buf)
}

type Manifest = Vec<(String, String)>;

fn parse_opf(opf: &str, report: &mut ValidationReport) -> (Manifest, Vec<String>, bool) {
    let mut manifest: Manifest = Vec::new();
    let mut spine: Vec<String> = Vec::new();
    let mut has_nav = false;

    let mut reader = Reader::from_str(opf);
    reader.config_mut().trim_text(true);
    let mut buf = Vec::new();

    loop {
        match reader.read_event_into(&mut buf) {
            Ok(Event::Empty(e)) | Ok(Event::Start(e)) => {
                let name = e.name();
                let local = String::from_utf8_lossy(name.local_name().as_ref()).to_string();
                let attr = |key: &str| -> Option<String> {
                    e.attributes().flatten().find_map(|a| {
                        (a.key.local_name().as_ref() == key.as_bytes())
                            .then(|| String::from_utf8_lossy(&a.value).to_string())
                    })
                };
                match local.as_str() {
                    "item" => {
                        if let (Some(id), Some(href)) = (attr("id"), attr("href")) {
                            if attr("properties").as_deref().map(|p| p.contains("nav"))
                                == Some(true)
                            {
                                has_nav = true;
                            }
                            manifest.push((id, href));
                        }
                    }
                    "itemref" => {
                        if let Some(idref) = attr("idref") {
                            spine.push(idref);
                        }
                    }
                    _ => {}
                }
            }
            Ok(Event::Eof) => break,
            Err(e) => {
                report
                    .issues
                    .push(Issue::error(format!("package.opf 解析失败: {e}")));
                break;
            }
            _ => {}
        }
        buf.clear();
    }
    (manifest, spine, has_nav)
}

fn check_well_formed(content: &str) -> Result<(), String> {
    let mut reader = Reader::from_str(content);
    reader.config_mut().check_end_names = true;
    let mut buf = Vec::new();
    loop {
        match reader.read_event_into(&mut buf) {
            Ok(Event::Eof) => break,
            Ok(_) => buf.clear(),
            Err(e) => return Err(e.to_string()),
        }
    }
    // quick-xml tolerates a bare `&`, but readers do not: an unescaped ampersand
    // in a chapter title is the classic way a converted EPUB fails to open.
    check_entities(content)
}

/// Every `&` must begin a well-formed entity or character reference.
fn check_entities(content: &str) -> Result<(), String> {
    const NAMED: [&str; 5] = ["amp;", "lt;", "gt;", "quot;", "apos;"];
    let bytes = content.as_bytes();
    for (i, _) in content.match_indices('&') {
        let rest = &content[i + 1..];
        if NAMED.iter().any(|n| rest.starts_with(n)) {
            continue;
        }
        let ok = if let Some(hex) = rest.strip_prefix("#x").or_else(|| rest.strip_prefix("#X")) {
            let digits: String = hex.chars().take_while(|c| c.is_ascii_hexdigit()).collect();
            !digits.is_empty() && hex[digits.len()..].starts_with(';')
        } else if let Some(dec) = rest.strip_prefix('#') {
            let digits: String = dec.chars().take_while(|c| c.is_ascii_digit()).collect();
            !digits.is_empty() && dec[digits.len()..].starts_with(';')
        } else {
            false
        };
        if !ok {
            let line = bytes[..i].iter().filter(|b| **b == b'\n').count() + 1;
            let context: String = content[i..].chars().take(24).collect();
            return Err(format!("第 {line} 行有未转义的 `&`：{context}"));
        }
    }
    Ok(())
}

/// Run the reference validator when it is available on `PATH`.
pub fn run_epubcheck(path: &Path) -> Option<String> {
    let output = Command::new("epubcheck").arg(path).output().ok()?;
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    let combined = format!("{stdout}{stderr}");
    Some(if output.status.success() {
        "epubcheck: 通过".to_string()
    } else {
        combined.lines().take(20).collect::<Vec<_>>().join("\n")
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_well_formed_xml() {
        assert!(check_well_formed("<a><b/></a>").is_ok());
    }

    #[test]
    fn rejects_mismatched_tags() {
        assert!(check_well_formed("<a><b></a>").is_err());
    }

    #[test]
    fn rejects_unescaped_ampersand() {
        assert!(check_well_formed("<a>x & y</a>").is_err());
        assert!(check_well_formed("<a>x &nbsp; y</a>").is_err());
    }

    #[test]
    fn accepts_valid_entities_and_charrefs() {
        assert!(check_well_formed("<a>x &amp; y &#160; z &#x4E00;</a>").is_ok());
    }

    #[test]
    fn parses_manifest_and_spine() {
        let opf = r#"<?xml version="1.0"?>
        <package xmlns="http://www.idpf.org/2007/opf">
          <manifest>
            <item id="nav" href="nav.xhtml" media-type="application/xhtml+xml" properties="nav"/>
            <item id="c1" href="text/a.xhtml" media-type="application/xhtml+xml"/>
          </manifest>
          <spine><itemref idref="c1"/></spine>
        </package>"#;
        let mut report = ValidationReport::default();
        let (manifest, spine, has_nav) = parse_opf(opf, &mut report);
        assert_eq!(manifest.len(), 2);
        assert_eq!(spine, vec!["c1"]);
        assert!(has_nav);
    }
}
