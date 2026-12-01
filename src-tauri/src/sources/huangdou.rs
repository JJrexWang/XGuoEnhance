//! 黄豆（huangdou）原生 Provider：全站二进制加密通道。
//! 协议规格见 docs/specs/huangdou.md，2026-12-01 已全链路实测
//! （/drama/list、detail、play、rank 均解密成功；免费剧 play 带 hls_key，
//! 其 m3u8 自带 EXT-X-KEY 行；付费剧 play 只回试看、须拦截）。

use super::common::*;
use super::{SrcCard, SrcCategory, SrcDetail, SrcEpisode, SrcMedia, SrcPage};
use aes::cipher::{BlockDecrypt, BlockEncrypt, KeyInit};
use aes::Aes256;
use rand_core::{OsRng, RngCore};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};
use std::io::{Read, Write};
use std::sync::Mutex as StdMutex;

const UA: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/120 Safari/537.36";
const STORE_KEY: &str = "huangdou";
const SITES: [&str; 6] = [
    "https://ferncider.cc",
    "https://onyxripple.cc",
    "https://reeflumen.cc",
    "https://niniharbor.top",
    "https://halomeadow.top",
    "https://larksummit.icu",
];
const HMAC_KEY_ASCII: &[u8] = b"7961beb44246e3012ce228d6b5ced05a";
const PERMISSION_CODES: [&str; 4] = ["813004", "813005", "813006", "813103"];

static DETAIL_CACHE: StdMutex<Option<HashMap<String, (i64, Value)>>> = StdMutex::new(None);

/* ───────────────────────── 加密原语 ───────────────────────── */

fn sha256(data: &[u8]) -> [u8; 32] {
    let mut h = Sha256::new();
    h.update(data);
    h.finalize().into()
}

fn hmac_sha256(key: &[u8], msg: &[u8]) -> [u8; 32] {
    let mut k = [0u8; 64];
    if key.len() > 64 {
        let hashed = sha256(key);
        k[..32].copy_from_slice(&hashed);
    } else {
        k[..key.len()].copy_from_slice(key);
    }
    let ipad: Vec<u8> = k.iter().map(|b| b ^ 0x36).chain(msg.iter().copied()).collect();
    let inner = sha256(&ipad);
    let opad: Vec<u8> = k.iter().map(|b| b ^ 0x5c).chain(inner.iter().copied()).collect();
    sha256(&opad)
}

fn hex_encode(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

fn aes256_cbc_encrypt(key: &[u8], iv: &[u8], data: &[u8]) -> Vec<u8> {
    let cipher = Aes256::new_from_slice(key).expect("32B key");
    let mut prev = [0u8; 16];
    prev.copy_from_slice(iv);
    let mut out = Vec::with_capacity(data.len());
    for chunk in data.chunks(16) {
        let mut block = [0u8; 16];
        block.copy_from_slice(chunk);
        for i in 0..16 {
            block[i] ^= prev[i];
        }
        cipher.encrypt_block((&mut block).into());
        out.extend_from_slice(&block);
        prev = block;
    }
    out
}

fn aes256_cbc_decrypt(key: &[u8], iv: &[u8], data: &[u8]) -> Option<Vec<u8>> {
    if data.is_empty() || data.len() % 16 != 0 {
        return None;
    }
    let cipher = Aes256::new_from_slice(key).ok()?;
    let mut prev = [0u8; 16];
    prev.copy_from_slice(iv);
    let mut out = Vec::with_capacity(data.len());
    for chunk in data.chunks(16) {
        let mut ct = [0u8; 16];
        ct.copy_from_slice(chunk);
        let mut block = ct;
        cipher.decrypt_block((&mut block).into());
        for i in 0..16 {
            out.push(block[i] ^ prev[i]);
        }
        prev = ct;
    }
    Some(out)
}

fn pkcs7_pad(mut data: Vec<u8>) -> Vec<u8> {
    let pad = 16 - (data.len() % 16);
    data.extend(std::iter::repeat(pad as u8).take(pad));
    data
}

fn pkcs7_unpad(data: &[u8]) -> Option<Vec<u8>> {
    let pad = *data.last()? as usize;
    if pad == 0 || pad > 16 || data.len() < pad {
        return None;
    }
    if data[data.len() - pad..].iter().any(|b| *b as usize != pad) {
        return None;
    }
    Some(data[..data.len() - pad].to_vec())
}

fn gzip(data: &[u8]) -> Result<Vec<u8>, String> {
    let mut enc = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    enc.write_all(data).map_err(|e| e.to_string())?;
    enc.finish().map_err(|e| e.to_string())
}

fn gunzip(data: &[u8]) -> Result<Vec<u8>, String> {
    let mut dec = flate2::read::GzDecoder::new(data);
    let mut out = Vec::new();
    dec.read_to_end(&mut out).map_err(|e| e.to_string())?;
    Ok(out)
}

/// decodeJson 怪癖的等价变换：所有数字字面量变字符串（字段读取按双型兼容，
/// 这里再统一成字符串，与模块行为对齐）。
fn stringify_numbers(v: Value) -> Value {
    match v {
        Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                Value::String(i.to_string())
            } else if let Some(u) = n.as_u64() {
                Value::String(u.to_string())
            } else if let Some(f) = n.as_f64() {
                if f.fract() == 0.0 && f.abs() < 9.0e15 {
                    Value::String(format!("{}", f as i64))
                } else {
                    Value::String(n.to_string())
                }
            } else {
                Value::String(n.to_string())
            }
        }
        Value::Array(a) => Value::Array(a.into_iter().map(stringify_numbers).collect()),
        Value::Object(m) => Value::Object(
            m.into_iter().map(|(k, v)| (k, stringify_numbers(v))).collect(),
        ),
        other => other,
    }
}

/* ───────────────────────── 加密通道 ───────────────────────── */

fn preferred_site() -> String {
    if let Some(v) = super::store_get(STORE_KEY, "site") {
        if let Some(s) = v.as_str() {
            if SITES.contains(&s) {
                return s.to_string();
            }
        }
    }
    SITES[0].to_string()
}

fn sites_order() -> Vec<String> {
    let start = preferred_site();
    let idx = SITES.iter().position(|s| *s == start).unwrap_or(0);
    (0..SITES.len()).map(|i| SITES[(idx + i) % SITES.len()].to_string()).collect()
}

enum CallErr {
    /// 权限类错误码：不轮换、立即上抛
    Fatal(String),
    /// 其他失败：轮换下一个域名
    Retry(String),
}

/// 对一个站点发一次加密调用，返回解码后的业务 payload（dataMap 之前）。
async fn call_at(site: &str, path: &str, params: Value) -> Result<Value, CallErr> {
    let mut rid_bytes = [0u8; 16];
    OsRng.fill_bytes(&mut rid_bytes);
    let rid_hex = hex_encode(&rid_bytes);
    let request_id = format!(
        "{}-{}-{}-{}-{}",
        &rid_hex[0..8], &rid_hex[8..12], &rid_hex[12..16], &rid_hex[16..20], &rid_hex[20..32]
    );
    let key = hmac_sha256(HMAC_KEY_ASCII, &rid_bytes);
    let mut sid_bytes = [0u8; 16];
    OsRng.fill_bytes(&mut sid_bytes);
    let session_id = hex_encode(&sid_bytes);

    // 明文 JSON：data/deviceId/token，对 <>& 与 U+2028/2029 做 \u 转义
    let plain = json!({ "data": params, "deviceId": session_id, "token": "" }).to_string();
    let plain = plain
        .replace('<', "\\u003c")
        .replace('>', "\\u003e")
        .replace('&', "\\u0026")
        .replace('\u{2028}', "\\u2028")
        .replace('\u{2029}', "\\u2029");
    let gz = gzip(plain.as_bytes()).map_err(CallErr::Retry)?;
    let padded = pkcs7_pad(gz);
    let mut iv = [0u8; 16];
    OsRng.fill_bytes(&mut iv);
    let ct = aes256_cbc_encrypt(&key, &iv, &padded);
    let mut body = iv.to_vec();
    body.extend_from_slice(&ct);

    let ts = (now_ms() / 1000).to_string();
    let sign_text = format!("Dart|{session_id}|{request_id}|{ts}|{path}");
    let sign = format!("{}-{}", hex_encode(&sha256(sign_text.as_bytes())), ts);
    let origin = site.to_string();
    let referer = format!("{site}/home");
    let headers: [(&str, &str); 9] = [
        ("Accept", "*/*"),
        ("Content-Type", "application/octet-stream"),
        ("Origin", &origin),
        ("version", "2.0.0"),
        ("deviceType", "web"),
        ("requestId", &request_id),
        ("sessionId", &session_id),
        ("time", &ts),
        ("sign", &sign),
    ];
    let resp = request_raw(
        "POST",
        &format!("{site}/api{path}"),
        UA,
        Some(&referer),
        &headers,
        Some(body),
        false,
    )
    .await
    .map_err(CallErr::Retry)?;
    if !(200..300).contains(&resp.status) {
        return Err(CallErr::Retry(format!(
            "HTTP {}: {}",
            resp.status,
            resp.text().chars().take(200).collect::<String>()
        )));
    }
    if resp.body.len() > 20 * 1024 * 1024 {
        return Err(CallErr::Retry("响应过大".to_string()));
    }
    // 解码：先试明文 JSON，否则按本次请求 key 解密
    let decoded: Value = match std::str::from_utf8(&resp.body).ok().and_then(|t| serde_json::from_str::<Value>(t).ok()) {
        Some(v) => v,
        None => {
            if resp.body.len() < 32 || (resp.body.len() - 16) % 16 != 0 {
                return Err(CallErr::Retry("响应解码失败".to_string()));
            }
            let (iv2, ct2) = resp.body.split_at(16);
            let plain2 = aes256_cbc_decrypt(&key, iv2, ct2)
                .and_then(|d| pkcs7_unpad(&d))
                .ok_or_else(|| CallErr::Retry("响应解密失败".to_string()))?;
            let plain3 = if plain2.starts_with(&[0x1f, 0x8b]) {
                gunzip(&plain2).map_err(CallErr::Retry)?
            } else {
                plain2
            };
            let text = String::from_utf8(plain3).map_err(|_| CallErr::Retry("响应解码失败".to_string()))?;
            serde_json::from_str::<Value>(&text).map_err(|e| CallErr::Retry(format!("响应解码失败: {e}")))?
        }
    };
    let decoded = stringify_numbers(decoded);
    // 业务校验：status 非空且 != "y"
    if let Some(st) = decoded.get("status").and_then(|x| x.as_str()) {
        if !st.is_empty() && st != "y" {
            let code = ["errorCode", "error_code", "code"]
                .iter()
                .find_map(|k| decoded.get(*k).and_then(|x| x.as_str()).map(|s| s.to_string()))
                .unwrap_or_default();
            let msg = ["msg", "message", "error"]
                .iter()
                .find_map(|k| decoded.get(*k).and_then(|x| x.as_str()).map(|s| s.to_string()))
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| "黄豆接口返回失败".to_string());
            if PERMISSION_CODES.contains(&code.as_str()) {
                return Err(CallErr::Fatal(msg));
            }
            return Err(CallErr::Retry(msg));
        }
    }
    Ok(decoded)
}

/// 跨域名调用：成功钉住域名，权限错误立即上抛，其余轮换（最多一圈）。
async fn call(path: &str, params: Value) -> Result<Value, String> {
    let mut last = String::new();
    for site in sites_order() {
        match call_at(&site, path, params.clone()).await {
            Ok(v) => {
                super::store_set(STORE_KEY, "site", json!(site));
                return Ok(v);
            }
            Err(CallErr::Fatal(m)) => return Err(m),
            Err(CallErr::Retry(m)) => last = m,
        }
    }
    Err(format!("黄豆线路暂不可用（{last}）"))
}

fn data_map(v: &Value) -> Value {
    if let Some(d) = v.get("data") {
        if d.is_object() {
            return d.clone();
        }
    }
    v.clone()
}

fn list_of(v: &Value) -> Vec<Value> {
    if let Some(a) = v.as_array() {
        return a.clone();
    }
    for k in ["list", "items", "data"] {
        if let Some(a) = v.get(k).and_then(|x| x.as_array()) {
            return a.clone();
        }
    }
    Vec::new()
}

/* ───────────────────────── 字段映射 ───────────────────────── */

fn strip_rp(id: &str) -> String {
    id.strip_prefix("rp_").unwrap_or(id).to_string()
}

fn valid_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 100 && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

fn status_from_remark(remark: &str, total: i64) -> String {
    if remark.contains("未完结") || remark.contains("更新至") || remark.contains("连载") {
        return "ongoing".to_string();
    }
    if remark.contains("已完结") || remark.contains("大结局") || remark.contains("完结") {
        return "finished".to_string();
    }
    if total > 0 && (remark.contains(&format!("全{total}集")) || remark.contains(&format!("{total}集全"))) {
        return "finished".to_string();
    }
    String::new()
}

fn tags_of(row: &Value) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    match row.get("tags") {
        Some(Value::String(s)) => {
            for part in s.split([',', '/', '，', '、']) {
                let t = part.trim().to_string();
                if !t.is_empty() && !out.contains(&t) {
                    out.push(t);
                }
            }
        }
        Some(Value::Array(a)) => {
            for t in a {
                let s = match t {
                    Value::String(s) => s.trim().to_string(),
                    Value::Object(_) => ["name", "title", "label", "tag"]
                        .iter()
                        .find_map(|k| t.get(*k).and_then(|x| x.as_str()).map(|s| s.trim().to_string()))
                        .unwrap_or_default(),
                    _ => String::new(),
                };
                if !s.is_empty() && !out.contains(&s) {
                    out.push(s);
                }
            }
        }
        _ => {}
    }
    out
}

fn card_of(row: &Value) -> Option<SrcCard> {
    let raw_id = id_str(row.get("id")?).or_else(|| id_str(row.get("drama_id")?))?;
    let source_id = strip_rp(&raw_id);
    if !valid_id(&source_id) {
        return None;
    }
    let mut title = as_str(row.get("name").unwrap_or(&Value::Null));
    if title.trim().is_empty() {
        title = as_str(row.get("title").unwrap_or(&Value::Null));
    }
    if title.trim().is_empty() {
        title = as_str(row.get("t").unwrap_or(&Value::Null));
    }
    if title.trim().is_empty() {
        title = source_id.clone();
    }
    let cover = ["img_y", "img_x", "img", "cover", "pic"]
        .iter()
        .find_map(|k| row.get(*k).and_then(|x| x.as_str()).filter(|s| !s.is_empty()).map(|s| s.to_string()))
        .unwrap_or_default();
    let episodes = as_i64(row.get("episode_count").unwrap_or(&Value::Null)).clamp(0, 100000);
    let mut remark = as_str(row.get("update_label").unwrap_or(&Value::Null));
    if remark.is_empty() {
        remark = as_str(row.get("corner").unwrap_or(&Value::Null));
    }
    if remark.is_empty() && episodes > 0 {
        remark = format!("全{episodes}集");
    }
    let category_name = ["category", "category_name", "categoryName"]
        .iter()
        .find_map(|k| row.get(*k).and_then(|x| x.as_str()).filter(|s| !s.trim().is_empty()).map(|s| s.trim().to_string()))
        .unwrap_or_else(|| "未分类".to_string());
    // 播放量：click 优先（带「次播放」口径），缺失用 hot_rate
    let click = as_str(row.get("click").unwrap_or(&Value::Null));
    let views = if !click.is_empty() {
        if click.contains("次播放") {
            click
        } else if click.contains('w') || click.contains('万') {
            format!("{click}次播放")
        } else if click.bytes().all(|b| b.is_ascii_digit() || b == b'.') {
            format!("{click}次播放")
        } else {
            click
        }
    } else {
        let heat = as_str(row.get("hot_rate").unwrap_or(&Value::Null));
        if heat.is_empty() { String::new() } else { format!("{heat} 热度") }
    };
    Some(SrcCard {
        source_id,
        title: title.trim().chars().take(512).collect(),
        cover,
        episodes,
        status: status_from_remark(&remark, episodes),
        category_name,
        tags: tags_of(row),
        score: String::new(),
        views,
        vip: row_vip_flag(row),
    })
}

/// 行级 VIP 判定（规格判定链）。
fn row_vip_flag(row: &Value) -> Option<bool> {
    fn tri(v: &Value) -> Option<bool> {
        match v {
            Value::Bool(b) => Some(*b),
            Value::String(s) => match s.trim().to_ascii_lowercase().as_str() {
                "true" | "1" | "y" => Some(true),
                "false" | "0" | "n" => Some(false),
                _ => None,
            },
            Value::Number(n) => n.as_i64().map(|i| i != 0),
            _ => None,
        }
    }
    if let Some(v) = row.get("is_vip").and_then(tri) {
        return Some(v);
    }
    if let Some(v) = row.get("isVip").and_then(tri) {
        return Some(v);
    }
    let pay = as_str(row.get("pay_type").unwrap_or(&Value::Null)).to_ascii_lowercase();
    if pay == "vip" {
        return Some(true);
    }
    if pay == "free" {
        return Some(false);
    }
    if let Some(Value::Array(a)) = row.get("vip_episodes") {
        if !a.is_empty() {
            return Some(true);
        }
    }
    if let Some(Value::Array(eps)) = row.get("episodes") {
        if eps.iter().any(|e| as_str(e.get("type").unwrap_or(&Value::Null)).eq_ignore_ascii_case("vip")) {
            return Some(true);
        }
    }
    None
}

/* ───────────────────────── 分类（榜单代分类） ───────────────────────── */

pub fn categories_sync() -> Vec<SrcCategory> {
    vec![
        SrcCategory { id: "list".into(), name: "最新".into() },
        SrcCategory { id: "rank:all".into(), name: "全部榜".into() },
        SrcCategory { id: "rank:mogai".into(), name: "魔改榜".into() },
        SrcCategory { id: "rank:search".into(), name: "搜索榜".into() },
        SrcCategory { id: "rank:favorite".into(), name: "收藏榜".into() },
        SrcCategory { id: "rank:finish".into(), name: "完结榜".into() },
    ]
}

pub async fn catalog(page: u32, category: &str) -> Result<SrcPage, String> {
    if let Some(tab) = category.strip_prefix("rank:") {
        let v = call("/drama/rank", json!({ "tab": tab, "page": page.to_string() })).await?;
        let rows = list_of(&data_map(&v));
        if rows.len() > 20 {
            return Err("黄豆榜单数据异常".to_string());
        }
        let mut seen: HashSet<String> = HashSet::new();
        let mut items: Vec<SrcCard> = Vec::new();
        for r in &rows {
            let c = card_of(r).ok_or("黄豆榜单数据异常")?;
            if !seen.insert(c.source_id.clone()) {
                return Err("黄豆榜单数据异常".to_string());
            }
            items.push(c);
        }
        let has_more = rows.len() == 20;
        return Ok(SrcPage { items, has_more });
    }
    let v = call(
        "/drama/list",
        json!({ "page": page.to_string(), "page_size": "30" }),
    )
    .await?;
    let rows = list_of(&data_map(&v));
    let items: Vec<SrcCard> = rows.iter().filter_map(card_of).collect();
    Ok(SrcPage { items, has_more: rows.len() >= 30 })
}

pub async fn search(page: u32, query: &str) -> Result<SrcPage, String> {
    let v = call(
        "/drama/list",
        json!({ "keywords": query, "page": page.to_string(), "page_size": "30" }),
    )
    .await?;
    let rows = list_of(&data_map(&v));
    let items: Vec<SrcCard> = rows.iter().filter_map(card_of).collect();
    Ok(SrcPage { items, has_more: rows.len() >= 30 })
}

/* ───────────────────────── 详情 ───────────────────────── */

async fn detail_row(source_id: &str) -> Result<Value, String> {
    {
        let g = DETAIL_CACHE.lock().unwrap();
        if let Some(map) = g.as_ref() {
            if let Some((at, row)) = map.get(source_id) {
                if now_ms() - *at < 5 * 60 * 1000 {
                    return Ok(row.clone());
                }
            }
        }
    }
    let v = call("/drama/detail", json!({ "id": source_id })).await?;
    let row = data_map(&v);
    let rid = strip_rp(&id_str(row.get("id").unwrap_or(&Value::Null)).unwrap_or_default());
    if rid != source_id {
        return Err("黄豆详情与请求剧集不符".to_string());
    }
    {
        let mut g = DETAIL_CACHE.lock().unwrap();
        let map = g.get_or_insert_with(Default::default);
        if map.len() >= 128 {
            map.clear();
        }
        map.insert(source_id.to_string(), (now_ms(), row.clone()));
    }
    Ok(row)
}

pub async fn detail(source_id: &str) -> Result<SrcDetail, String> {
    if !valid_id(source_id) {
        return Err("黄豆剧集 ID 无效".to_string());
    }
    let row = detail_row(source_id).await?;
    let card = card_of(&row).ok_or("黄豆详情返回格式异常")?;
    let desc_raw = as_str(row.get("description").unwrap_or(&Value::Null));
    let desc = if desc_raw.is_empty() {
        as_str(row.get("summary").unwrap_or(&Value::Null))
    } else {
        desc_raw
    };

    let eps_list = row.get("episodes").map(list_of).unwrap_or_default();
    let total = {
        let ec = as_i64(row.get("episode_count").unwrap_or(&Value::Null));
        let fe = as_i64(row.get("free_episodes").unwrap_or(&Value::Null));
        let n = if ec > 0 { ec } else if fe > 0 { fe } else { eps_list.len() as i64 };
        n.clamp(0, 10000)
    };
    let free_eps = as_i64(row.get("free_episodes").unwrap_or(&Value::Null));
    let vip_eps: HashSet<i64> = match row.get("vip_episodes") {
        Some(Value::Array(a)) => a.iter().map(as_i64).collect(),
        _ => HashSet::new(),
    };
    let pay_vip = as_str(row.get("pay_type").unwrap_or(&Value::Null)).eq_ignore_ascii_case("vip");

    let mut episodes: Vec<SrcEpisode> = Vec::new();
    if eps_list.is_empty() {
        for seq in 1..=total {
            episodes.push(SrcEpisode {
                key: seq.to_string(),
                ep: seq,
                title: format!("第{seq}集"),
                vip: ep_vip(&Value::Null, seq, &vip_eps, free_eps, pay_vip),
            });
        }
    } else {
        for (idx, e) in eps_list.iter().enumerate() {
            let seq = {
                let s = as_i64(e.get("seq").unwrap_or(&Value::Null));
                let s = if s > 0 { s } else { as_i64(e.get("episode").unwrap_or(&Value::Null)) };
                let s = if s > 0 { s } else { as_i64(e.get("ep").unwrap_or(&Value::Null)) };
                if s > 0 { s } else { idx as i64 + 1 }
            };
            let mut t = as_str(e.get("name").unwrap_or(&Value::Null));
            if t.trim().is_empty() {
                t = as_str(e.get("title").unwrap_or(&Value::Null));
            }
            episodes.push(SrcEpisode {
                key: seq.to_string(),
                ep: seq,
                title: if t.trim().is_empty() { format!("第{seq}集") } else { t.trim().chars().take(256).collect() },
                vip: ep_vip(e, seq, &vip_eps, free_eps, pay_vip),
            });
        }
        episodes.sort_by_key(|e| e.ep);
        episodes.dedup_by(|a, b| a.ep == b.ep);
    }
    Ok(SrcDetail { card, desc: desc.chars().take(12000).collect(), episodes })
}

/// 分集级 VIP 判定（规格判定链）。
fn ep_vip(e: &Value, seq: i64, vip_eps: &HashSet<i64>, free_eps: i64, pay_vip: bool) -> bool {
    let t = as_str(e.get("type").unwrap_or(&Value::Null)).to_ascii_lowercase();
    if t == "vip" {
        return true;
    }
    if t == "free" {
        return false;
    }
    if vip_eps.contains(&seq) {
        return true;
    }
    if let Some(f) = row_vip_flag(e) {
        return f;
    }
    if pay_vip && free_eps > 0 && seq > free_eps {
        return true;
    }
    false
}

/* ───────────────────────── 播放 ───────────────────────── */

fn truthy(v: &Value) -> bool {
    match v {
        Value::Bool(b) => *b,
        Value::String(s) => matches!(s.trim().to_ascii_lowercase().as_str(), "true" | "1" | "y"),
        Value::Number(n) => n.as_i64().map(|i| i != 0).unwrap_or(false),
        _ => false,
    }
}

fn normalize_play_url(raw: &str, site: &str) -> Option<String> {
    let mut s = html_unescape(raw).replace("\\/", "/");
    s = s.trim().to_string();
    if let Some(rest) = s.strip_prefix("//") {
        s = format!("https://{rest}");
    }
    let mut url = resolve_url(&format!("{site}/"), &s)?;
    if url.starts_with("http://") {
        url = format!("https://{}", &url[7..]);
    }
    let parsed = url::Url::parse(&url).ok()?;
    if parsed.username() != "" || parsed.password().is_some() {
        return None;
    }
    Some(url)
}

fn is_preview_url(url: &str) -> bool {
    let path = url::Url::parse(url).map(|u| u.path().to_ascii_lowercase()).unwrap_or_default();
    path.ends_with("/preview.mp4") || path.ends_with("/preview.m3u8")
}

pub async fn play(source_id: &str, ep_key: &str) -> Result<SrcMedia, String> {
    if !valid_id(source_id) {
        return Err("黄豆剧集 ID 无效".to_string());
    }
    let seq: i64 = ep_key.parse().map_err(|_| "黄豆分集序号无效".to_string())?;
    if seq < 1 {
        return Err("黄豆分集序号无效".to_string());
    }
    let v = call("/drama/play", json!({ "id": source_id, "seq": seq.to_string() })).await?;
    let site = preferred_site(); // call 成功后可能已钉住新域名
    let data = data_map(&v);

    let main_raw = ["m3u8", "url", "play_url", "playUrl"]
        .iter()
        .find_map(|k| data.get(*k).and_then(|x| x.as_str()).filter(|s| !s.is_empty()).map(|s| s.to_string()))
        .unwrap_or_default();
    let preview_raw = ["preview_m3u8", "preview_url"]
        .iter()
        .find_map(|k| data.get(*k).and_then(|x| x.as_str()).filter(|s| !s.is_empty()).map(|s| s.to_string()))
        .unwrap_or_default();

    // 试看拦截（规格三条）
    if truthy(data.get("is_preview").unwrap_or(&Value::Null)) || truthy(data.get("isPreview").unwrap_or(&Value::Null)) {
        return Err("该集只有试看，完整版需要开通会员".to_string());
    }
    let main_url = if main_raw.is_empty() { None } else { normalize_play_url(&main_raw, &site) };
    if !preview_raw.is_empty() {
        if main_url.is_none() {
            return Err("该集只有试看，完整版需要开通会员".to_string());
        }
        if let Some(p) = normalize_play_url(&preview_raw, &site) {
            if Some(&p) == main_url.as_ref() {
                return Err("该集只有试看，完整版需要开通会员".to_string());
            }
        }
    }

    let url = match main_url {
        Some(u) => {
            if is_preview_url(&u) {
                return Err("该集只有试看，完整版需要开通会员".to_string());
            }
            u
        }
        None => {
            // 备用 HLS：拼地址后明文 GET 验证 #EXTM3U
            let enc_id = {
                let e = percent_encoding::utf8_percent_encode(source_id, percent_encoding::NON_ALPHANUMERIC).to_string();
                e.replace("%2B", "+").replace("%3A", ":").replace("%40", "@")
            };
            let candidate = format!("{site}/api/drama/hls/{enc_id}/{seq}/play.m3u8?line=free");
            let resp = request("GET", &candidate, UA, Some(&format!("{site}/home")), &[("Accept", "*/*")], None)
                .await
                .map_err(|e| format!("黄豆播放地址验证失败: {e}"))?;
            let text = resp.text();
            if resp.status != 200 || !text.trim_start().starts_with("#EXTM3U") {
                return Err("黄豆该集暂无可用播放地址".to_string());
            }
            candidate
        }
    };

    let hls_key = data
        .get("hls_key")
        .and_then(|x| x.as_str())
        .filter(|s| s.len() == 32 && s.bytes().all(|b| b.is_ascii_hexdigit()))
        .map(|s| s.to_string());

    Ok(SrcMedia {
        url,
        referer: format!("{site}/home"),
        user_agent: UA.to_string(),
        cookie: String::new(),
        hls_key,
        expires_ms: 0,
        play_url: String::new(),
    })
}
