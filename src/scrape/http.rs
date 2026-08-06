//! Minimal, deliberately polite HTTP client.
//!
//! Requests are serialised and spaced out globally, not per provider: a batch
//! run converting hundreds of books must not turn into a burst of traffic.

use std::sync::Mutex;
use std::time::Duration;
#[cfg(feature = "scrape")]
use std::time::Instant;

use anyhow::Result;
use once_cell::sync::Lazy;

/// A plain, honest desktop-browser User-Agent. Not an attempt to disguise the
/// client — some CDNs simply reject empty or exotic agents.
pub const USER_AGENT: &str = "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) \
     AppleWebKit/537.36 (KHTML, like Gecko) Chrome/126.0.0.0 Safari/537.36";

// Only the networking build has anything to throttle, but the knob stays
// available so callers do not need their own `cfg` branches.
#[cfg(feature = "scrape")]
static LAST_REQUEST: Lazy<Mutex<Option<Instant>>> = Lazy::new(|| Mutex::new(None));
static DELAY: Lazy<Mutex<Duration>> = Lazy::new(|| Mutex::new(Duration::from_millis(1500)));

/// Set the minimum interval between outgoing requests.
pub fn set_delay(d: Duration) {
    *DELAY.lock().expect("delay lock") = d;
}

#[cfg(feature = "scrape")]
fn throttle() {
    let wanted = *DELAY.lock().expect("delay lock");
    let mut last = LAST_REQUEST.lock().expect("request lock");
    if let Some(t) = *last {
        let elapsed = t.elapsed();
        if elapsed < wanted {
            std::thread::sleep(wanted - elapsed);
        }
    }
    *last = Some(Instant::now());
}

/// Percent-encode a query-string value. Written by hand to avoid pulling in a
/// URL crate for this one job.
pub fn encode(s: &str) -> String {
    let mut out = String::with_capacity(s.len() * 3);
    for b in s.as_bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(*b as char)
            }
            b' ' => out.push_str("%20"),
            b => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

#[cfg(feature = "scrape")]
pub fn get(url: &str) -> Result<String> {
    use anyhow::{bail, Context};

    throttle();

    let agent = ureq::AgentBuilder::new()
        .user_agent(USER_AGENT)
        .timeout_connect(Duration::from_secs(10))
        .timeout_read(Duration::from_secs(25))
        .build();

    let response = agent
        .get(url)
        .set(
            "Accept",
            "text/html,application/xhtml+xml,application/json;q=0.9,*/*;q=0.8",
        )
        .set("Accept-Language", "zh-CN,zh;q=0.9")
        .call()
        .with_context(|| format!("请求 {url} 失败"))?;

    let status = response.status();
    let body = response.into_string().context("读取响应内容失败")?;

    // A tiny body on an HTML endpoint is the signature of a bot challenge
    // rather than content. Report it plainly instead of trying to satisfy it.
    if body.len() < 1024
        && !body.trim_start().starts_with('{')
        && !body.trim_start().starts_with('[')
    {
        bail!(
            "{url} 返回了 {status} 且内容仅 {} 字节，站点可能启用了访问校验；\
             已放弃刮削并回退到本地推断",
            body.len()
        );
    }

    Ok(body)
}

#[cfg(feature = "scrape")]
pub fn get_bytes(url: &str) -> Result<Vec<u8>> {
    use anyhow::Context;
    use std::io::Read;

    throttle();

    let agent = ureq::AgentBuilder::new()
        .user_agent(USER_AGENT)
        .timeout_connect(Duration::from_secs(10))
        .timeout_read(Duration::from_secs(30))
        .build();

    let response = agent
        .get(url)
        .call()
        .with_context(|| format!("下载 {url} 失败"))?;

    let mut buf = Vec::new();
    response
        .into_reader()
        // 12 MB is far more than any cover needs and bounds a hostile response.
        .take(12 * 1024 * 1024)
        .read_to_end(&mut buf)
        .context("读取图片数据失败")?;
    Ok(buf)
}

#[cfg(not(feature = "scrape"))]
pub fn get(_url: &str) -> Result<String> {
    anyhow::bail!("此二进制未编译 `scrape` 特性，无法联网获取元数据")
}

#[cfg(not(feature = "scrape"))]
pub fn get_bytes(_url: &str) -> Result<Vec<u8>> {
    anyhow::bail!("此二进制未编译 `scrape` 特性，无法联网获取元数据")
}

/// Turn a protocol-relative URL (`//host/path`) into an absolute HTTPS one.
pub fn absolutise(url: &str) -> String {
    if let Some(rest) = url.strip_prefix("//") {
        format!("https://{rest}")
    } else {
        url.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encodes_chinese_for_query_strings() {
        assert_eq!(encode("斗破苍穹"), "%E6%96%97%E7%A0%B4%E8%8B%8D%E7%A9%B9");
        assert_eq!(encode("abc-1_2.3~"), "abc-1_2.3~");
        assert_eq!(encode("a b"), "a%20b");
    }

    #[test]
    fn absolutises_protocol_relative_urls() {
        assert_eq!(
            absolutise("//example.com/a.png"),
            "https://example.com/a.png"
        );
        assert_eq!(absolutise("https://example.com/a"), "https://example.com/a");
    }
}
