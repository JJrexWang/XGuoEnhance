//! 野果（yeguo）原生 Provider：配置靠抓站点 Nuxt 前端 JS 动态发现（基址+加密三件套），
//! 信封验签 md5(hex(sha256(拼接‖signKey)))、data 走 AES-CBC 解密。
//! 协议规格见 docs/specs/yeguo.md，2026-12-01 已全链路实测（发现→验签→解密→目录/详情/播放）。
//! 注意实测漂移：主站已跳转到新后缀域名（.qpvqrlnn.cc，不在模块的后缀表内），
//! 故落点以首页响应最终 URL 为准（与规格「实际落点以响应 url 为准」一致）。

use super::common::*;
use super::{SrcCard, SrcCategory, SrcDetail, SrcEpisode, SrcMedia, SrcPage};
use aes::cipher::{BlockDecrypt, KeyInit};
use aes::{Aes128, Aes192, Aes256};
use base64::Engine;
use rand_core::{OsRng, RngCore};
use regex::Regex;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, HashSet};
use std::sync::Mutex as StdMutex;
use tokio::sync::Mutex as TokioMutex;

const UA: &str = "Mozilla/5.0 (iPhone; CPU iPhone OS 18_7 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/26.6 Mobile/15E148 Safari/604.1";
const STORE_KEY: &str = "yeguo";
const BASE_URL: &str = "https://attract.vgbyziuz.cc";
const TRANSIT_URL: &str = "https://ygdj15.com";
const BACKUPS: [&str; 3] = [
    "https://as.vgbyziuz.cc",
    "https://anyway.vgbyziuz.cc",
    "https://analyze.buxefaex.cc",
];
const ALIASES: [&str; 10] = [
    "yeguo", "ygdj7.com", "www.ygdj7.com", "ygdj15.com", "www.ygdj15.com",
    "analyze.buxefaex.cc", "attract.vgbyziuz.cc", "delta.ygrwdsgt.cc", "yeguodj.com", "www.yeguodj.com",
];
const SUFFIXES: [&str; 4] = [".buxefaex.cc", ".fzchosdi.cc", ".lwblvxvy.cc", ".vgbyziuz.cc"];
const DIMS: [&str; 5] = ["theme", "setting", "background", "time", "recommend"];

/* ───────────────────────── MD5（RFC 1321，已过官方测试向量） ───────────────────────── */

const MD5_S: [u32; 64] = [
    7, 12, 17, 22, 7, 12, 17, 22, 7, 12, 17, 22, 7, 12, 17, 22,
    5, 9, 14, 20, 5, 9, 14, 20, 5, 9, 14, 20, 5, 9, 14, 20,
    4, 11, 16, 23, 4, 11, 16, 23, 4, 11, 16, 23, 4, 11, 16, 23,
    6, 10, 15, 21, 6, 10, 15, 21, 6, 10, 15, 21, 6, 10, 15, 21,
];
const MD5_K: [u32; 64] = [
    0xd76aa478, 0xe8c7b756, 0x242070db, 0xc1bdceee, 0xf57c0faf, 0x4787c62a, 0xa8304613, 0xfd469501,
    0x698098d8, 0x8b44f7af, 0xffff5bb1, 0x895cd7be, 0x6b901122, 0xfd987193, 0xa679438e, 0x49b40821,
    0xf61e2562, 0xc040b340, 0x265e5a51, 0xe9b6c7aa, 0xd62f105d, 0x02441453, 0xd8a1e681, 0xe7d3fbc8,
    0x21e1cde6, 0xc33707d6, 0xf4d50d87, 0x455a14ed, 0xa9e3e905, 0xfcefa3f8, 0x676f02d9, 0x8d2a4c8a,
    0xfffa3942, 0x8771f681, 0x6d9d6122, 0xfde5380c, 0xa4beea44, 0x4bdecfa9, 0xf6bb4b60, 0xbebfbc70,
    0x289b7ec6, 0xeaa127fa, 0xd4ef3085, 0x04881d05, 0xd9d4d039, 0xe6db99e5, 0x1fa27cf8, 0xc4ac5665,
    0xf4292244, 0x432aff97, 0xab9423a7, 0xfc93a039, 0x655b59c3, 0x8f0ccc92, 0xffeff47d, 0x85845dd1,
    0x6fa87e4f, 0xfe2ce6e0, 0xa3014314, 0x4e0811a1, 0xf7537e82, 0xbd3af235, 0x2ad7d2bb, 0xeb86d391,
];

fn md5(data: &[u8]) -> [u8; 16] {
    let (mut a0, mut b0, mut c0, mut d0): (u32, u32, u32, u32) =
        (0x67452301, 0xefcdab89, 0x98badcfe, 0x10325476);
    let mut msg = data.to_vec();
    let bit_len = (data.len() as u64).wrapping_mul(8);
    msg.push(0x80);
    while msg.len() % 64 != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&bit_len.to_le_bytes());
    for chunk in msg.chunks_exact(64) {
        let mut m = [0u32; 16];
        for i in 0..16 {
            m[i] = u32::from_le_bytes([chunk[i * 4], chunk[i * 4 + 1], chunk[i * 4 + 2], chunk[i * 4 + 3]]);
        }
        let (mut a, mut b, mut c, mut d) = (a0, b0, c0, d0);
        for i in 0..64 {
            let (f, g) = match i / 16 {
                0 => ((b & c) | (!b & d), i),
                1 => ((d & b) | (!d & c), (5 * i + 1) % 16),
                2 => (b ^ c ^ d, (3 * i + 5) % 16),
                _ => (c ^ (b | !d), (7 * i) % 16),
            };
            let tmp = f.wrapping_add(a).wrapping_add(MD5_K[i]).wrapping_add(m[g]);
            a = d;
            d = c;
            c = b;
            b = b.wrapping_add(tmp.rotate_left(MD5_S[i]));
        }
        a0 = a0.wrapping_add(a);
        b0 = b0.wrapping_add(b);
        c0 = c0.wrapping_add(c);
        d0 = d0.wrapping_add(d);
    }
    let mut out = [0u8; 16];
    out[0..4].copy_from_slice(&a0.to_le_bytes());
    out[4..8].copy_from_slice(&b0.to_le_bytes());
    out[8..12].copy_from_slice(&c0.to_le_bytes());
    out[12..16].copy_from_slice(&d0.to_le_bytes());
    out
}

fn hex_encode(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

fn sha256_hex(data: &[u8]) -> String {
    let mut h = Sha256::new();
    h.update(data);
    hex_encode(&h.finalize())
}

fn aes_cbc_decrypt(key: &[u8], iv: &[u8], data: &[u8]) -> Option<Vec<u8>> {
    if data.is_empty() || data.len() % 16 != 0 || iv.len() != 16 {
        return None;
    }
    fn run(dec: &dyn Fn(&mut [u8; 16]), iv: &[u8], data: &[u8]) -> Vec<u8> {
        let mut prev = [0u8; 16];
        prev.copy_from_slice(iv);
        let mut out = Vec::with_capacity(data.len());
        for chunk in data.chunks(16) {
            let mut ct = [0u8; 16];
            ct.copy_from_slice(chunk);
            let mut block = ct;
            dec(&mut block);
            for i in 0..16 {
                out.push(block[i] ^ prev[i]);
            }
            prev = ct;
        }
        out
    }
    match key.len() {
        16 => {
            let c = Aes128::new_from_slice(key).ok()?;
            Some(run(&|b| c.decrypt_block(b.into()), iv, data))
        }
        24 => {
            let c = Aes192::new_from_slice(key).ok()?;
            Some(run(&|b| c.decrypt_block(b.into()), iv, data))
        }
        32 => {
            let c = Aes256::new_from_slice(key).ok()?;
            Some(run(&|b| c.decrypt_block(b.into()), iv, data))
        }
        _ => None,
    }
}

fn pkcs7_unpad_strict(data: &[u8]) -> Option<Vec<u8>> {
    let pad = *data.last()? as usize;
    if pad == 0 || pad > 16 || data.len() < pad {
        return None;
    }
    if data[data.len() - pad..].iter().any(|b| *b as usize != pad) {
        return None;
    }
    Some(data[..data.len() - pad].to_vec())
}

/* ───────────────────────── 配置发现 ───────────────────────── */

#[derive(Clone)]
struct Access {
    base: String,
    key: Vec<u8>,
    iv: Vec<u8>,
    sign_key: Vec<u8>,
    site: String,
    identifier: String,
    at_ms: i64,
}

static ACCESS_LOCK: TokioMutex<()> = TokioMutex::const_new(());
static ACCESS_MEM: StdMutex<Option<Access>> = StdMutex::new(None);

fn origin_of(url: &str) -> Option<String> {
    let u = url::Url::parse(url).ok()?;
    let host = u.host_str()?;
    Some(format!("{}://{}", u.scheme(), host))
}

fn valid_site(url: &str) -> Option<String> {
    let u = url::Url::parse(url).ok()?;
    if u.scheme() != "http" && u.scheme() != "https" {
        return None;
    }
    if u.username() != "" || u.password().is_some() || u.query().is_some() || u.fragment().is_some() {
        return None;
    }
    let host = u.host_str()?.to_ascii_lowercase();
    if ALIASES.contains(&host.as_str()) || SUFFIXES.iter().any(|s| host.ends_with(s)) {
        Some(format!("{}://{}", u.scheme(), host))
    } else {
        None
    }
}

fn active_site(origin: &str) -> bool {
    let host = origin.rsplit("://").next().unwrap_or("");
    host == "analyze.buxefaex.cc" || SUFFIXES.iter().any(|s| host.ends_with(s))
}

fn valid_api_base(raw: &str) -> Option<String> {
    let u = url::Url::parse(raw.trim()).ok()?;
    if u.scheme() != "http" && u.scheme() != "https" {
        return None;
    }
    if u.username() != "" || u.password().is_some() || u.query().is_some() || u.fragment().is_some() {
        return None;
    }
    u.host_str()?;
    Some(raw.trim().trim_end_matches('/').to_string())
}

/// 字段字节解码：含 _ 按十进制字节串切分，否则取 UTF-8 字节。
fn decode_field_bytes(s: &str) -> Option<Vec<u8>> {
    if s.contains('_') {
        let mut out = Vec::new();
        for part in s.split('_') {
            out.push(part.parse::<u8>().ok()?);
        }
        Some(out)
    } else {
        Some(s.as_bytes().to_vec())
    }
}

fn extract_fields(text: &str, acc: &mut BTreeMap<String, String>) {
    static FIELD_RE: std::sync::OnceLock<Regex> = std::sync::OnceLock::new();
    let re = FIELD_RE.get_or_init(|| {
        Regex::new(r#"\b(version|mode|padding|key|iv|sign_key)\s*:\s*(?:[A-Za-z_$][\w$]*\(\s*)?["'`]([^"'`]{1,512})["'`]"#).unwrap()
    });
    for cap in re.captures_iter(text) {
        let name = cap[1].to_string();
        acc.entry(name).or_insert_with(|| cap[2].to_string());
    }
}

/// 方法 B：从一个 chunk 里找 API 基址。
fn extract_base_b(text: &str, site: &str) -> Option<String> {
    static SAME_ORIGIN_RE: std::sync::OnceLock<Regex> = std::sync::OnceLock::new();
    let so = SAME_ORIGIN_RE
        .get_or_init(|| Regex::new(r"\$\{\s*[A-Za-z_$][\w$]*\s*\}/api\.php").unwrap());
    if text.contains("window.location") && so.is_match(text) {
        return valid_api_base(&format!("{site}/api.php"));
    }
    static LITERAL_RE: std::sync::OnceLock<Regex> = std::sync::OnceLock::new();
    let lit = LITERAL_RE.get_or_init(|| {
        Regex::new(r#"=\s*\(\s*\)\s*=>\s*["'`](https?://[^"'`]+/api\.php)["'`]"#).unwrap()
    });
    if let Some(cap) = lit.captures(text) {
        if let Some(b) = valid_api_base(&cap[1]) {
            return Some(b);
        }
    }
    static BARE_RE: std::sync::OnceLock<Regex> = std::sync::OnceLock::new();
    let bare = BARE_RE
        .get_or_init(|| Regex::new(r"(https?://[A-Za-z0-9.-]+/api\.php)").unwrap());
    if let Some(cap) = bare.captures(text) {
        if let Some(b) = valid_api_base(&cap[1]) {
            return Some(b);
        }
    }
    None
}

/// 方法 A：__NUXT_DATA__ 里含 apiBaseURL 键的对象 → 下标 → 字符串。
fn extract_base_a(html: &str) -> Option<String> {
    static NUXT_RE: std::sync::OnceLock<Regex> = std::sync::OnceLock::new();
    let re = NUXT_RE.get_or_init(|| {
        Regex::new(r#"(?s)<script[^>]*id="__NUXT_DATA__"[^>]*>(.*?)</script>"#).unwrap()
    });
    let cap = re.captures(html)?;
    let arr = serde_json::from_str::<Value>(&cap[1]).ok()?;
    let items = arr.as_array()?;
    if items.len() > 100000 {
        return None;
    }
    for el in items {
        if let Some(idx) = el.get("apiBaseURL") {
            if let Some(i) = idx.as_u64() {
                if let Some(s) = items.get(i as usize).and_then(|x| x.as_str()) {
                    if let Some(b) = valid_api_base(s) {
                        return Some(b);
                    }
                }
            }
        }
    }
    None
}

async fn fetch_text(url: &str, referer: &str) -> Result<(String, String), String> {
    let resp = request(
        "GET",
        url,
        UA,
        Some(referer),
        &[("Accept", "text/html,application/xhtml+xml,*/*")],
        None,
    )
    .await?;
    if !(200..300).contains(&resp.status) {
        return Err(format!("HTTP {}", resp.status));
    }
    Ok((resp.final_url.clone(), resp.text()))
}

/// 在某个候选站点上完成发现（落点以响应最终 URL 为准）。
async fn discover_at(candidate: &str) -> Result<Access, String> {
    let (final_url, html) = fetch_text(&format!("{candidate}/"), &format!("{candidate}/")).await?;
    if html.len() > 4 * 1024 * 1024 {
        return Err("野果首页过大".to_string());
    }
    let site = origin_of(&final_url).ok_or("野果首页落点异常")?;

    let mut base = extract_base_a(&html);

    // 入口脚本：第一个同源 /_nuxt/*.js（优先 type="module"）
    static SCRIPT_RE: std::sync::OnceLock<Regex> = std::sync::OnceLock::new();
    let script_re = SCRIPT_RE
        .get_or_init(|| Regex::new(r#"<script[^>]*src="([^"]+)"[^>]*>"#).unwrap());
    let mut entry: Option<String> = None;
    for cap in script_re.captures_iter(&html) {
        let tag = &cap[0];
        let src = &cap[1];
        if src.contains("/_nuxt/") && src.ends_with(".js") {
            let abs = resolve_url(&format!("{site}/"), src);
            if let Some(a) = abs {
                if tag.contains("module") {
                    entry = Some(a);
                    break;
                }
                entry = entry.or(Some(a));
            }
        }
    }
    let entry = entry.ok_or("野果页面未提供有效的接口入口")?;

    // 收集 chunk：入口 + 其 import（同源 /_nuxt/*.js，去重，上限 20 个文件）
    static IMPORT_RE: std::sync::OnceLock<Regex> = std::sync::OnceLock::new();
    let import_re = IMPORT_RE
        .get_or_init(|| Regex::new(r#"(?:from\s*|import\s*)["'](\.[^"']+\.js)["']"#).unwrap());
    let mut files: Vec<String> = vec![entry.clone()];
    let (_, entry_text) = fetch_text(&entry, &format!("{site}/")).await?;
    let mut texts: Vec<String> = vec![entry_text.clone()];
    for cap in import_re.captures_iter(&entry_text) {
        if files.len() >= 20 {
            break;
        }
        if let Some(abs) = resolve_url(&entry, &cap[1]) {
            let u = url::Url::parse(&abs).ok();
            let ok = u.as_ref().map(|x| {
                origin_of(&abs).as_deref() == Some(site.as_str())
                    && x.path().starts_with("/_nuxt/")
            }).unwrap_or(false);
            if ok && !files.contains(&abs) {
                files.push(abs);
            }
        }
    }
    for f in files.iter().skip(1) {
        if let Ok((_, t)) = fetch_text(f, &format!("{site}/")).await {
            texts.push(t);
        }
    }

    let mut fields: BTreeMap<String, String> = BTreeMap::new();
    for t in &texts {
        if base.is_none() {
            base = extract_base_b(t, &site);
        }
        extract_fields(t, &mut fields);
        if base.is_some()
            && fields.get("version").map(|s| s.as_str()) == Some("v0")
            && fields.contains_key("key")
        {
            // 继续扫完已下载的文本即可，不必提前退出（字段取首次出现）
        }
    }
    let base = base.ok_or("野果页面未提供有效的接口入口")?;
    let qualified = fields.get("version").map(|s| s == "v0").unwrap_or(false)
        && fields.get("mode").map(|s| s == "CBC").unwrap_or(false)
        && fields.get("padding").map(|s| s == "Pkcs7").unwrap_or(false);
    if !qualified {
        return Err("野果接口配置已变化，暂时无法解码".to_string());
    }
    let key = fields.get("key").and_then(|s| decode_field_bytes(s)).filter(|b| [16, 24, 32].contains(&b.len()))
        .ok_or("野果接口配置已变化，暂时无法解码")?;
    let iv = fields.get("iv").and_then(|s| decode_field_bytes(s)).filter(|b| b.len() == 16)
        .ok_or("野果接口配置已变化，暂时无法解码")?;
    let sign_key = fields.get("sign_key").and_then(|s| decode_field_bytes(s)).filter(|b| !b.is_empty() && b.len() <= 128)
        .ok_or("野果接口配置已变化，暂时无法解码")?;

    let mut rid = [0u8; 16];
    OsRng.fill_bytes(&mut rid);
    Ok(Access {
        base,
        key,
        iv,
        sign_key,
        site,
        identifier: hex_encode(&rid),
        at_ms: now_ms(),
    })
}

/// 中转站发现新域名（三路合并，见规格）。
async fn transit_discover() -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let Ok((_, text)) = fetch_text(&format!("{TRANSIT_URL}/"), &format!("{TRANSIT_URL}/")).await else {
        return out;
    };
    // Base64 长串先解码拼入扫描文本
    static B64_RE: std::sync::OnceLock<Regex> = std::sync::OnceLock::new();
    let b64re = B64_RE
        .get_or_init(|| Regex::new(r#"Base64\.decode\(\s*["']([A-Za-z0-9+/=]{128,})["']\s*\)"#).unwrap());
    let mut scan = text.clone();
    for cap in b64re.captures_iter(&text).take(4) {
        if let Ok(bytes) = base64::engine::general_purpose::STANDARD.decode(&cap[1]) {
            scan.push('\n');
            scan.push_str(&String::from_utf8_lossy(&bytes));
        }
    }
    static URL_RE: std::sync::OnceLock<Regex> = std::sync::OnceLock::new();
    let urlre = URL_RE
        .get_or_init(|| Regex::new(r"https?://[A-Za-z0-9.-]+/?").unwrap());
    for cap in urlre.find_iter(&scan) {
        if let Some(s) = valid_site(cap.as_str()) {
            if !out.contains(&s) {
                out.push(s);
            }
        }
    }
    // 种子词 + 后缀拼接
    static WORDS_RE: std::sync::OnceLock<Regex> = std::sync::OnceLock::new();
    let wre = WORDS_RE
        .get_or_init(|| Regex::new(r#"words\s*=\s*["']([^"']+)["']\s*\.split\(\s*["'],["']\s*\)"#).unwrap());
    let words: Vec<String> = wre
        .captures(&text)
        .map(|c| c[1].split(',').map(|w| w.trim().to_string()).filter(|w| !w.is_empty()).collect())
        .unwrap_or_default();
    static SUFFIX_RE: std::sync::OnceLock<Regex> = std::sync::OnceLock::new();
    let sre = SUFFIX_RE.get_or_init(|| {
        Regex::new(r#"(?i)\+\s*["']\.([a-z0-9-]+(?:\.[a-z0-9-]+)+)["']"#).unwrap()
    });
    let mut suffixes: Vec<String> = Vec::new();
    for cap in sre.captures_iter(&text) {
        let s = format!(".{}", cap[1].to_ascii_lowercase());
        if !suffixes.contains(&s) {
            suffixes.push(s);
        }
    }
    let mut seeds: Vec<String> = Vec::new();
    for w in ["analyze", "ability", "abandon"] {
        if words.is_empty() || words.iter().any(|x| x == w) {
            seeds.push(w.to_string());
        }
    }
    for w in &words {
        if seeds.len() >= 4 {
            break;
        }
        if !seeds.contains(w) {
            seeds.push(w.clone());
        }
    }
    static WORD_OK: std::sync::OnceLock<Regex> = std::sync::OnceLock::new();
    let wok = WORD_OK.get_or_init(|| Regex::new(r"^[a-z0-9][a-z0-9-]{0,62}$").unwrap());
    for seed in seeds.iter().take(4) {
        if !wok.is_match(seed) {
            continue;
        }
        for suf in &suffixes {
            let cand = format!("https://{seed}{suf}");
            if let Some(s) = valid_site(&cand) {
                if !out.contains(&s) {
                    out.push(s);
                }
            }
        }
    }
    out
}

async fn discover() -> Result<Access, String> {
    let mut candidates: Vec<String> = vec![BASE_URL.to_string()];
    for b in BACKUPS {
        if let Some(s) = valid_site(b) {
            if active_site(&s) && !candidates.contains(&s) {
                candidates.push(s);
            }
        }
    }
    let mut transit: Option<Vec<String>> = None;
    let mut i = 0;
    while i < candidates.len() {
        let cand = candidates[i].clone();
        match discover_at(&cand).await {
            Ok(a) => return Ok(a),
            Err(_) => {
                if transit.is_none() {
                    transit = Some(transit_discover().await);
                    for t in transit.as_ref().unwrap() {
                        if !candidates.contains(t) {
                            candidates.push(t.clone());
                        }
                    }
                }
            }
        }
        i += 1;
    }
    Err("野果线路暂不可用".to_string())
}

fn save_access(a: &Access) {
    *ACCESS_MEM.lock().unwrap() = Some(a.clone());
    super::store_set(
        STORE_KEY,
        "access",
        json!({
            "base": a.base, "key": hex_encode(&a.key), "iv": hex_encode(&a.iv),
            "sign": hex_encode(&a.sign_key), "site": a.site, "identifier": a.identifier,
            "at": a.at_ms,
        }),
    );
}

fn load_access() -> Option<Access> {
    if let Some(a) = ACCESS_MEM.lock().unwrap().clone() {
        if now_ms() - a.at_ms < 60 * 60 * 1000 {
            return Some(a);
        }
    }
    let v = super::store_get(STORE_KEY, "access")?;
    let at = v.get("at").and_then(|x| x.as_i64()).unwrap_or(0);
    if now_ms() - at >= 60 * 60 * 1000 {
        return None;
    }
    fn unhex(s: &str) -> Option<Vec<u8>> {
        if s.len() % 2 != 0 {
            return None;
        }
        (0..s.len()).step_by(2).map(|i| u8::from_str_radix(&s[i..i + 2], 16).ok()).collect()
    }
    let a = Access {
        base: v.get("base")?.as_str()?.to_string(),
        key: unhex(v.get("key")?.as_str()?)?,
        iv: unhex(v.get("iv")?.as_str()?)?,
        sign_key: unhex(v.get("sign")?.as_str()?)?,
        site: v.get("site")?.as_str()?.to_string(),
        identifier: v.get("identifier")?.as_str()?.to_string(),
        at_ms: at,
    };
    *ACCESS_MEM.lock().unwrap() = Some(a.clone());
    Some(a)
}

async fn get_access() -> Result<Access, String> {
    if let Some(a) = load_access() {
        return Ok(a);
    }
    let _guard = ACCESS_LOCK.lock().await;
    if let Some(a) = load_access() {
        return Ok(a);
    }
    let a = discover().await?;
    save_access(&a);
    Ok(a)
}

fn clear_access(used: &Access) {
    let mut mem = ACCESS_MEM.lock().unwrap();
    if mem.as_ref().map(|a| a.site == used.site && a.at_ms == used.at_ms).unwrap_or(false) {
        *mem = None;
        super::store_set(STORE_KEY, "access", Value::Null);
    }
}

/* ───────────────────────── API 调用（验签 + 解密） ───────────────────────── */

enum CallFail {
    /// 验签/解密失败：清缓存重新发现后重试一次
    Decode,
    /// 业务或其他错误：直接上抛
    Err(String),
}

async fn call_once(access: &Access, path: &str, biz: &[(&str, String)], get: bool) -> Result<Value, CallFail> {
    let mut params: BTreeMap<String, String> = BTreeMap::new();
    params.insert("bundleId".into(), "com.pwa.mater".into());
    params.insert("version".into(), "1.3.2".into());
    params.insert("oauth_type".into(), "web".into());
    params.insert("language".into(), "zh".into());
    params.insert("via".into(), "pwa".into());
    params.insert("oauth_id".into(), access.identifier.clone());
    params.insert("trace_id".into(), access.identifier.clone());
    params.insert("token".into(), String::new());
    for (k, v) in biz {
        params.insert(k.to_string(), v.clone());
    }
    let pairs: Vec<(&str, String)> = params.iter().map(|(k, v)| (k.as_str(), v.clone())).collect();
    let encoded = build_query(&pairs);
    let referer = format!("{}/", access.site);
    let resp = if get {
        request(
            "GET",
            &format!("{}{path}?{encoded}", access.base),
            UA,
            Some(&referer),
            &[("Accept", "application/json, text/plain, */*"), ("Origin", &access.site)],
            None,
        )
        .await
        .map_err(CallFail::Err)?
    } else {
        request_raw(
            "POST",
            &format!("{}{path}", access.base),
            UA,
            Some(&referer),
            &[
                ("Accept", "application/json, text/plain, */*"),
                ("Origin", &access.site),
                ("Content-Type", "application/x-www-form-urlencoded"),
            ],
            Some(encoded.into_bytes()),
            false,
        )
        .await
        .map_err(CallFail::Err)?
    };
    if !(200..300).contains(&resp.status) {
        return Err(CallFail::Err(format!("野果接口返回失败: HTTP {}", resp.status)));
    }
    let envelope = resp.json().map_err(|_| CallFail::Decode)?;
    if !envelope.is_object() {
        return Err(CallFail::Decode);
    }
    // 验签
    if let Some(sign) = envelope.get("sign").and_then(|x| x.as_str()) {
        if !sign.is_empty() {
            let obj = envelope.as_object().unwrap();
            let mut keys: Vec<&String> = obj
                .keys()
                .filter(|k| *k != "sign" && *k != "_ver" && !obj[*k].is_null())
                .collect();
            keys.sort();
            let mut parts: Vec<String> = Vec::new();
            for k in keys {
                let v = &obj[k];
                let s = match v {
                    Value::String(s) => {
                        if k == "data" {
                            s.replace(' ', "+")
                        } else {
                            s.clone()
                        }
                    }
                    Value::Number(n) => n.to_string(),
                    Value::Bool(b) => b.to_string(),
                    _ => return Err(CallFail::Decode),
                };
                parts.push(format!("{k}={s}"));
            }
            let mut bytes = parts.join("&").into_bytes();
            bytes.extend_from_slice(&access.sign_key);
            let calc = hex_encode(&md5(sha256_hex(&bytes).as_bytes()));
            if calc != sign.to_ascii_lowercase() {
                return Err(CallFail::Decode);
            }
        }
    }
    // 解密 data
    let payload = match envelope.get("data") {
        Some(Value::String(s)) => {
            let raw = base64::engine::general_purpose::STANDARD
                .decode(s.replace(' ', "+"))
                .map_err(|_| CallFail::Decode)?;
            if raw.is_empty() || raw.len() % 16 != 0 {
                return Err(CallFail::Decode);
            }
            let plain = aes_cbc_decrypt(&access.key, &access.iv, &raw)
                .and_then(|d| pkcs7_unpad_strict(&d))
                .ok_or(CallFail::Decode)?;
            let text = String::from_utf8(plain).map_err(|_| CallFail::Decode)?;
            serde_json::from_str::<Value>(&text).map_err(|_| CallFail::Decode)?
        }
        _ => envelope.clone(),
    };
    // 业务校验
    let status = payload
        .get("status")
        .map(|v| id_str(v).unwrap_or_else(|| as_str(v)))
        .unwrap_or_default();
    if status == "-1" {
        return Err(CallFail::Err("野果当前内容需要站源授权".to_string()));
    }
    if status != "1" {
        let msg = as_str(payload.get("msg").unwrap_or(&Value::Null))
            .replace('\n', " ")
            .chars()
            .take(180)
            .collect::<String>();
        return Err(CallFail::Err(if msg.is_empty() {
            "野果接口返回失败".to_string()
        } else {
            format!("野果接口返回失败：{msg}")
        }));
    }
    let data = payload.get("data").cloned().unwrap_or(Value::Null);
    if !data.is_object() {
        return Err(CallFail::Err("野果接口返回格式异常".to_string()));
    }
    Ok(data)
}

async fn call(path: &str, biz: &[(&str, String)], get: bool) -> Result<Value, String> {
    let access = get_access().await?;
    match call_once(&access, path, biz, get).await {
        Ok(v) => Ok(v),
        Err(CallFail::Err(m)) => Err(m),
        Err(CallFail::Decode) => {
            clear_access(&access);
            let _guard = ACCESS_LOCK.lock().await;
            let fresh = discover().await?;
            save_access(&fresh);
            match call_once(&fresh, path, biz, get).await {
                Ok(v) => Ok(v),
                Err(CallFail::Err(m)) => Err(m),
                Err(CallFail::Decode) => Err("野果接口响应校验或解码失败".to_string()),
            }
        }
    }
}

/* ───────────────────────── 字段映射 ───────────────────────── */

fn positive_id(v: &Value) -> Option<String> {
    let s = id_str(v)?;
    if s.is_empty() || s.len() > 18 || !s.bytes().all(|b| b.is_ascii_digit()) || s.starts_with('0') {
        return None;
    }
    Some(s)
}

fn cover_of(row: &Value, site: &str) -> String {
    fn pick(v: &Value, site: &str) -> Option<String> {
        match v {
            Value::String(s) => {
                let u = resolve_url(&format!("{site}/"), s)?;
                let parsed = url::Url::parse(&u).ok()?;
                if parsed.username() == "" && parsed.password().is_none() {
                    Some(u)
                } else {
                    None
                }
            }
            Value::Array(a) => a.iter().find_map(|x| pick(x, site)),
            Value::Object(_) => ["url", "contentUrl", "thumbnailUrl"]
                .iter()
                .find_map(|k| v.get(*k).and_then(|x| pick(x, site))),
            _ => None,
        }
    }
    row.get("cover").and_then(|c| pick(c, site)).unwrap_or_default()
}

fn normalize_views(row: &Value) -> String {
    let text = as_str(row.get("play_count_text").unwrap_or(&Value::Null));
    let raw = if !text.is_empty() {
        text
    } else {
        id_str(row.get("play_count").unwrap_or(&Value::Null)).unwrap_or_default()
    };
    if raw.is_empty() {
        return String::new();
    }
    if raw.contains("次播放") {
        raw
    } else if raw.contains('w') || raw.contains('万') {
        format!("{raw}次播放")
    } else if raw.bytes().all(|b| b.is_ascii_digit()) && raw != "0" {
        format!("{raw}次播放")
    } else {
        raw
    }
}

fn card_of(row: &Value, site: &str) -> Result<SrcCard, String> {
    let source_id = positive_id(row.get("video_id").unwrap_or(&Value::Null))
        .or_else(|| positive_id(row.get("id").unwrap_or(&Value::Null)))
        .ok_or("野果列表数据异常")?;
    let title = as_str(row.get("title").unwrap_or(&Value::Null)).trim().to_string();
    if title.is_empty() {
        return Err("野果列表数据异常".to_string());
    }
    let episodes = [
        as_i64(row.get("episode_count").unwrap_or(&Value::Null)),
        as_i64(row.get("episodes").unwrap_or(&Value::Null)),
        as_i64(row.get("total_serial").unwrap_or(&Value::Null)),
    ]
    .into_iter()
    .max()
    .unwrap_or(0)
    .clamp(0, 100000);
    let status = match row.get("serialize_status").map(|v| id_str(v).unwrap_or_else(|| as_str(v))).as_deref() {
        Some("1") => "ongoing".to_string(),
        Some("2") => "finished".to_string(),
        _ => String::new(),
    };
    let vip = row.get("is_vip").and_then(|v| match v {
        Value::Bool(b) => Some(*b),
        Value::String(s) => match s.trim().to_ascii_lowercase().as_str() {
            "1" | "true" | "y" => Some(true),
            "0" | "false" | "n" => Some(false),
            _ => None,
        },
        Value::Number(n) => n.as_i64().map(|i| i != 0),
        _ => None,
    });
    let mut tags: Vec<String> = Vec::new();
    if let Some(Value::Array(a)) = row.get("tags") {
        for t in a {
            if let Value::String(s) = t {
                let s = s.trim().to_string();
                if !s.is_empty() && s.chars().count() <= 48 && !tags.contains(&s) {
                    tags.push(s);
                }
            }
            if tags.len() >= 32 {
                break;
            }
        }
    }
    Ok(SrcCard {
        source_id,
        title: title.chars().take(512).collect(),
        cover: cover_of(row, site),
        episodes,
        status,
        category_name: "短剧".to_string(),
        tags,
        score: as_str(row.get("score").unwrap_or(&Value::Null)),
        views: normalize_views(row),
        vip,
    })
}

async fn site_now() -> String {
    load_access().map(|a| a.site).unwrap_or_else(|| BASE_URL.to_string())
}

/* ───────────────────────── 分类（五维筛选代分类） ───────────────────────── */

pub async fn categories() -> Result<Vec<SrcCategory>, String> {
    let data = call("/api/home/contentOptions", &[], true).await?;
    let vf = data.get("video_filter").ok_or("野果分类数据异常")?;
    let mut out: Vec<SrcCategory> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    for dim in DIMS {
        let dim_obj = vf.get(dim).ok_or("野果分类数据异常")?;
        let list = dim_obj.get("list").and_then(|x| x.as_array()).ok_or("野果分类数据异常")?;
        if list.len() > 300 {
            return Err("野果分类数据异常".to_string());
        }
        for item in list {
            let value = id_str(item.get("value").unwrap_or(&Value::Null)).unwrap_or_default();
            if value == "0" {
                continue;
            }
            if value.is_empty()
                || value.len() > 18
                || !value.bytes().all(|b| b.is_ascii_digit())
                || value.starts_with('0')
            {
                return Err("野果分类数据异常".to_string());
            }
            let name = as_str(item.get("name").unwrap_or(&Value::Null)).trim().to_string();
            if name.is_empty() || name.chars().count() > 48 {
                return Err("野果分类数据异常".to_string());
            }
            let id = format!("{dim}:{value}");
            if !seen.insert(id.clone()) {
                return Err("野果分类数据异常".to_string());
            }
            out.push(SrcCategory { id, name });
        }
    }
    if out.is_empty() {
        return Err("野果分类数据异常".to_string());
    }
    Ok(out)
}

/* ───────────────────────── 目录 / 搜索 ───────────────────────── */

async fn fetch_page(path: &str, page: u32, biz: &[(&str, String)]) -> Result<SrcPage, String> {
    let data = call(path, biz, false).await?;
    let rows = data.get("list").and_then(|x| x.as_array()).ok_or("野果列表数据异常")?;
    if rows.len() > 500 {
        return Err("野果列表数据异常".to_string());
    }
    // 页码一致性（任一页码键存在且合法时必须等于请求页）
    for k in ["page", "page_num", "pageNum", "current_page", "currentPage"] {
        if let Some(v) = data.get(k) {
            if let Some(n) = id_str(v).and_then(|s| s.parse::<u32>().ok()) {
                if n != page {
                    return Err("野果列表分页数据异常".to_string());
                }
            }
        }
    }
    let limit = ["limit", "page_size", "pageSize", "per_page", "perPage"]
        .iter()
        .find_map(|k| data.get(*k).and_then(|v| id_str(v)).and_then(|s| s.parse::<i64>().ok()))
        .filter(|n| *n > 0)
        .unwrap_or(20)
        .max(rows.len() as i64);
    let site = site_now().await;
    let mut seen: HashSet<String> = HashSet::new();
    let mut items: Vec<SrcCard> = Vec::new();
    for r in rows {
        let c = card_of(r, &site)?;
        if !seen.insert(c.source_id.clone()) {
            return Err("野果列表数据异常".to_string());
        }
        items.push(c);
    }
    let has_more = if let Some(v) = data.get("has_more") {
        match v {
            Value::Bool(b) => *b,
            Value::String(s) => match s.trim().to_ascii_lowercase().as_str() {
                "1" | "true" => true,
                "0" | "false" => false,
                _ => return Err("野果列表分页数据异常".to_string()),
            },
            Value::Number(n) => n.as_i64().map(|i| i != 0).unwrap_or(false),
            _ => return Err("野果列表分页数据异常".to_string()),
        }
    } else if let Some(total) = ["total", "total_count", "totalCount"]
        .iter()
        .find_map(|k| data.get(*k).and_then(|v| id_str(v)).and_then(|s| s.parse::<i64>().ok()))
        .filter(|n| *n >= 0)
    {
        (page as i64) < (total + limit - 1) / limit.max(1)
    } else {
        rows.len() as i64 >= limit
    };
    if has_more && rows.is_empty() {
        return Err("野果列表分页数据异常".to_string());
    }
    Ok(SrcPage { items, has_more })
}

pub async fn catalog(page: u32, category: &str) -> Result<SrcPage, String> {
    let mut biz: Vec<(&str, String)> = vec![
        ("page", page.to_string()),
        ("limit", "20".to_string()),
    ];
    if !category.is_empty() {
        let (dim, value) = category.split_once(':').ok_or("野果分类无效")?;
        if !DIMS.contains(&dim)
            || value.is_empty()
            || !value.bytes().all(|b| b.is_ascii_digit())
            || value.starts_with('0')
        {
            return Err("野果分类无效".to_string());
        }
        // dim 是固定五值之一，泄漏为 'static 以满足借用
        let dim_static: &'static str = DIMS.iter().find(|d| **d == dim).unwrap();
        biz.push((dim_static, value.to_string()));
    }
    fetch_page("/api/theater/exploreList", page, &biz).await
}

pub async fn search(page: u32, query: &str) -> Result<SrcPage, String> {
    if query.len() > 1024 {
        return Err("搜索关键词过长".to_string());
    }
    let biz: Vec<(&str, String)> = vec![
        ("page", page.to_string()),
        ("limit", "20".to_string()),
        ("keyword", query.to_string()),
        ("tab", "video".to_string()),
    ];
    fetch_page("/api/search/result", page, &biz).await
}

/* ───────────────────────── 详情 ───────────────────────── */

fn truthy(v: &Value) -> bool {
    match v {
        Value::Bool(b) => *b,
        Value::String(s) => matches!(s.trim().to_ascii_lowercase().as_str(), "1" | "true" | "y"),
        Value::Number(n) => n.as_i64().map(|i| i != 0).unwrap_or(false),
        _ => false,
    }
}

pub async fn detail(source_id: &str) -> Result<SrcDetail, String> {
    if positive_id(&Value::String(source_id.to_string())).is_none() {
        return Err("野果剧集 ID 无效".to_string());
    }
    let biz: Vec<(&str, String)> = vec![
        ("video_id", source_id.to_string()),
        ("id", source_id.to_string()),
        ("episode_id", "0".to_string()),
        ("related_limit", "0".to_string()),
    ];
    let data = call("/api/playlet/detail", &biz, false).await?;
    let site = site_now().await;
    let card = card_of(&data, &site)?;
    if card.source_id != source_id {
        return Err("野果详情与请求剧集不符".to_string());
    }
    let desc = as_str(data.get("description").unwrap_or(&Value::Null))
        .chars()
        .take(12000)
        .collect();
    let eps_v = data.get("episodes").and_then(|x| x.as_array()).ok_or("野果详情缺少分集")?;
    if eps_v.len() > 10000 {
        return Err("野果分集数据异常".to_string());
    }
    let mut seen_id: HashSet<String> = HashSet::new();
    let mut seen_ep: HashSet<i64> = HashSet::new();
    let mut episodes: Vec<SrcEpisode> = Vec::new();
    for e in eps_v {
        if truthy(e.get("is_adv").unwrap_or(&Value::Null)) {
            continue;
        }
        let Some(eid) = e.get("id").and_then(positive_id) else {
            return Err("野果分集数据异常".to_string());
        };
        let sort = as_i64(e.get("sort").unwrap_or(&Value::Null));
        if sort < 1 || !seen_id.insert(eid.clone()) || !seen_ep.insert(sort) {
            return Err("野果分集数据异常".to_string());
        }
        let t = as_str(e.get("title").unwrap_or(&Value::Null)).trim().to_string();
        episodes.push(SrcEpisode {
            key: eid,
            ep: sort,
            title: if t.is_empty() { format!("第 {sort} 集") } else { t.chars().take(256).collect() },
            vip: false,
        });
    }
    episodes.sort_by_key(|e| e.ep);
    Ok(SrcDetail { card, desc, episodes })
}

/* ───────────────────────── 播放 ───────────────────────── */

pub async fn play(source_id: &str, ep_key: &str) -> Result<SrcMedia, String> {
    if positive_id(&Value::String(source_id.to_string())).is_none()
        || positive_id(&Value::String(ep_key.to_string())).is_none()
    {
        return Err("野果分集 ID 无效".to_string());
    }
    let biz: Vec<(&str, String)> = vec![
        ("playlet_id", source_id.to_string()),
        ("video_id", source_id.to_string()),
        ("episode_id", ep_key.to_string()),
    ];
    let data = call("/api/playlet/play", &biz, false).await?;
    if let Some(pid) = data.get("playlet_id").and_then(|v| id_str(v)) {
        if pid != source_id {
            return Err("野果播放与请求剧集不符".to_string());
        }
    }
    if let Some(eid) = data.get("id").and_then(|v| id_str(v)) {
        if eid != ep_key {
            return Err("野果播放与请求分集不符".to_string());
        }
    }
    if truthy(data.get("is_adv").unwrap_or(&Value::Null)) {
        return Err("野果未返回该集正片".to_string());
    }
    let sort = as_i64(data.get("episode_sort").unwrap_or(&Value::Null));
    if sort < 1 {
        return Err("野果播放数据异常".to_string());
    }
    let access = get_access().await?;
    let page_url = format!(
        "{}/drama/video/{}/{}",
        access.site,
        source_id,
        if sort > 1 { format!("ep-{sort}/") } else { String::new() }
    );
    let mut candidates: Vec<String> = Vec::new();
    for k in ["video_url", "video_url_h265"] {
        let raw = as_str(data.get(k).unwrap_or(&Value::Null));
        if raw.is_empty() {
            continue;
        }
        if let Some(mut u) = resolve_url(&page_url, &raw.replace("\\/", "/")) {
            if u.starts_with("http://") {
                u = format!("https://{}", &u[7..]);
            }
            if !candidates.contains(&u) {
                candidates.push(u);
            }
        }
    }
    let url = candidates.into_iter().next().ok_or("野果该集暂无可用播放地址")?;
    Ok(SrcMedia {
        url,
        referer: page_url,
        user_agent: UA.to_string(),
        cookie: String::new(),
        hls_key: None,
        expires_ms: 0,
        play_url: String::new(),
    })
}
