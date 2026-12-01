//! 多源 Provider 的公共工具：带自定义头的 HTTP、URL 转义、JSON 取值。
//!
//! 各源的 UA / Referer / Cookie 都不一样，黄果的 net::edge/fetch_bytes 绑死了
//! 黄果的头，所以源实现统一走这里（底层仍共用 net::client() 的代理与连接池）。

use crate::net;
use serde_json::Value;

/// 一次原始 HTTP 响应（不按状态码报错，401/403 等语义由各源自己判定）。
pub struct HttpResp {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
    /// 跟随重定向后的最终 URL（野果的落点站点发现要用）。
    pub final_url: String,
}

impl HttpResp {
    pub fn text(&self) -> String {
        String::from_utf8_lossy(&self.body).to_string()
    }
    pub fn json(&self) -> Result<Value, String> {
        serde_json::from_slice(&self.body)
            .map_err(|e| format!("响应不是合法 JSON: {e}（前 120 字: {}）", self.text().chars().take(120).collect::<String>()))
    }
    /// 取某个响应头的全部值（不分大小写）。Set-Cookie 必须逐行取，不能合并。
    pub fn headers_all(&self, name: &str) -> Vec<String> {
        self.headers
            .iter()
            .filter(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.clone())
            .collect()
    }
}

/// 发一次请求。extra 传 (name, value) 对；body 非空时以 JSON 发送。
pub async fn request(
    method: &str,
    url: &str,
    ua: &str,
    referer: Option<&str>,
    extra: &[(&str, &str)],
    body: Option<&Value>,
) -> Result<HttpResp, String> {
    request_raw(method, url, ua, referer, extra, body.map(|b| b.to_string().into_bytes()), body.is_some())
        .await
}

/// 发一次带原始字节 body 的请求（黄豆的二进制加密通道用）。
/// json_body=true 时附 Content-Type: application/json（request 的 JSON 路径）。
pub async fn request_raw(
    method: &str,
    url: &str,
    ua: &str,
    referer: Option<&str>,
    extra: &[(&str, &str)],
    body: Option<Vec<u8>>,
    json_body: bool,
) -> Result<HttpResp, String> {
    let client = net::client();
    let m = reqwest::Method::from_bytes(method.as_bytes())
        .map_err(|_| format!("不支持的请求方法: {method}"))?;
    let mut req = client.request(m, url).header("User-Agent", ua);
    if let Some(r) = referer {
        req = req.header("Referer", r);
    }
    for (k, v) in extra {
        req = req.header(*k, *v);
    }
    if let Some(b) = body {
        if json_body {
            req = req.header("Content-Type", "application/json");
        }
        req = req.body(b);
    }
    let resp = req.send().await.map_err(|e| net::err_text(&e))?;
    let status = resp.status().as_u16();
    let final_url = resp.url().to_string();
    let headers = resp
        .headers()
        .iter()
        .map(|(k, v)| (k.to_string(), v.to_str().unwrap_or_default().to_string()))
        .collect::<Vec<_>>();
    let body = resp.bytes().await.map_err(|e| net::err_text(&e))?.to_vec();
    Ok(HttpResp { status, headers, body, final_url })
}

/// encodeURIComponent 再补转义 !'()*、空格转 +（剧果/禁果两源的 query 口径）。
pub fn query_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len() * 2);
    for &b in s.as_bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => out.push(b as char),
            b' ' => out.push('+'),
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

/// 路径段转义：query_escape 的近亲，但 $ & + , : ; = @ 保持字面（两源 pathEscape 口径）。
pub fn path_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len() * 2);
    for &b in s.as_bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' | b'$' | b'&'
            | b'+' | b',' | b':' | b';' | b'=' | b'@' => out.push(b as char),
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

/// 参数名按字典序排序后拼 query 串（两源 encodeQuery 口径）。
pub fn build_query(params: &[(&str, String)]) -> String {
    let mut ps: Vec<(&str, &String)> = params.iter().map(|(k, v)| (*k, v)).collect();
    ps.sort_by(|a, b| a.0.cmp(b.0));
    ps.iter()
        .map(|(k, v)| format!("{}={}", query_escape(k), query_escape(v)))
        .collect::<Vec<_>>()
        .join("&")
}

/// JSON 里的 id 一律转字符串（18 位大整数不许走 f64）。
pub fn id_str(v: &Value) -> Option<String> {
    match v {
        Value::String(s) if !s.is_empty() => Some(s.clone()),
        Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                Some(i.to_string())
            } else if let Some(u) = n.as_u64() {
                Some(u.to_string())
            } else {
                n.as_f64().filter(|f| f.fract() == 0.0 && f.abs() < 9.0e15).map(|f| format!("{}", f as i64))
            }
        }
        _ => None,
    }
}

/// 宽容取整数：数字或数字字符串都认，非法为 0。
pub fn as_i64(v: &Value) -> i64 {
    match v {
        Value::Number(n) => n.as_i64().or_else(|| n.as_f64().map(|f| f as i64)).unwrap_or(0),
        Value::String(s) => s.trim().parse::<i64>().unwrap_or(0),
        Value::Bool(b) => *b as i64,
        _ => 0,
    }
}

/// 取字符串字段（字符串原样；数字转字符串；其余空串）。
pub fn as_str(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Number(n) => n.to_string(),
        _ => String::new(),
    }
}

/// 剧果/禁果共用的解包约定：顶层有 data、且顶层没有 id/items/url 任一字段时取 data。
pub fn unwrap_payload(v: Value) -> Value {
    if let Value::Object(ref m) = v {
        if m.contains_key("data")
            && !m.contains_key("id")
            && !m.contains_key("items")
            && !m.contains_key("url")
        {
            return m.get("data").cloned().unwrap_or(Value::Null);
        }
    }
    v
}

/// 相对地址以 base 为基准解析为绝对地址（封面/媒体地址归一）。
pub fn resolve_url(base: &str, target: &str) -> Option<String> {
    let t = target.trim();
    if t.is_empty() {
        return None;
    }
    let parsed = url::Url::parse(t).ok().filter(|u| matches!(u.scheme(), "http" | "https") && u.host_str().is_some());
    if let Some(u) = parsed {
        return Some(u.to_string());
    }
    let b = url::Url::parse(base).ok()?;
    b.join(t).ok().map(|u| u.to_string())
}

/// 生成 UUID v4（设备 ID 用）。
pub fn uuid_v4() -> String {
    use rand_core::{OsRng, RngCore};
    let mut b = [0u8; 16];
    OsRng.fill_bytes(&mut b);
    b[6] = (b[6] & 0x0f) | 0x40;
    b[8] = (b[8] & 0x3f) | 0x80;
    format!(
        "{:02x}{:02x}{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
        b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7], b[8], b[9], b[10], b[11], b[12], b[13], b[14], b[15]
    )
}

/// 当前 Unix 毫秒。
pub fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

/// 基础 HTML 实体反转义（&amp; &lt; &gt; &quot; &#39; &apos; 与数字实体）。
/// 禁果的地址清洗、黑桃的页面文本都会用到。
pub fn html_unescape(s: &str) -> String {
    if !s.contains('&') {
        return s.to_string();
    }
    let mut out = String::with_capacity(s.len());
    let bytes: Vec<char> = s.chars().collect();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == '&' {
            if let Some(end) = (i + 1..bytes.len().min(i + 12)).find(|&j| bytes[j] == ';') {
                let ent: String = bytes[i + 1..end].iter().collect();
                let rep: Option<String> = match ent.as_str() {
                    "amp" => Some("&".into()),
                    "lt" => Some("<".into()),
                    "gt" => Some(">".into()),
                    "quot" => Some("\"".into()),
                    "apos" => Some("'".into()),
                    _ => {
                        if let Some(hex) = ent.strip_prefix("#x").or_else(|| ent.strip_prefix("#X")) {
                            u32::from_str_radix(hex, 16).ok().and_then(char::from_u32).map(|c| c.to_string())
                        } else if let Some(dec) = ent.strip_prefix('#') {
                            dec.parse::<u32>().ok().and_then(char::from_u32).map(|c| c.to_string())
                        } else {
                            None
                        }
                    }
                };
                if let Some(r) = rep {
                    out.push_str(&r);
                    i = end + 1;
                    continue;
                }
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    out
}
