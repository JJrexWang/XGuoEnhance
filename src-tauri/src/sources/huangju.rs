//! 剧果（huangju.net）原生 Provider。协议规格见 docs/specs/huangju.md，
//! 2026-12-01 已用真实接口全链路实测（访客 token → 分类 → 目录 → 详情 → 播放 Cookie 链）。

use super::common::*;
use super::{SrcCard, SrcCategory, SrcDetail, SrcEpisode, SrcMedia, SrcPage};
use serde_json::{json, Value};
use std::sync::Mutex as StdMutex;
use tokio::sync::Mutex as TokioMutex;

const SITE: &str = "https://huangju.net";
const API: &str = "https://api.huangju.net";
const UA: &str = "Mozilla/5.0 (Linux; Android 11; Pixel 5) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/90.0.4430.91 Mobile Safari/537.36";
const STORE_KEY: &str = "huangju";

static TOKEN_LOCK: TokioMutex<()> = TokioMutex::const_new(());
static TOKEN_MEM: StdMutex<Option<String>> = StdMutex::new(None);

fn valid_token(t: &str) -> bool {
    !t.is_empty() && t.len() <= 8192 && t.bytes().all(|b| (0x21..=0x7e).contains(&b))
}

fn device_id() -> String {
    if let Some(v) = super::store_get(STORE_KEY, "device") {
        if let Some(s) = v.as_str() {
            if !s.is_empty() {
                return s.to_string();
            }
        }
    }
    let id = uuid_v4();
    super::store_set(STORE_KEY, "device", json!(id));
    id
}

async fn fetch_token() -> Result<String, String> {
    let _guard = TOKEN_LOCK.lock().await;
    if let Some(t) = TOKEN_MEM.lock().unwrap().clone() {
        return Ok(t);
    }
    if let Some(v) = super::store_get(STORE_KEY, "token") {
        if let Some(s) = v.as_str() {
            if valid_token(s) {
                *TOKEN_MEM.lock().unwrap() = Some(s.to_string());
                return Ok(s.to_string());
            }
        }
    }
    let dev = device_id();
    let resp = request(
        "POST",
        &format!("{API}/auth/guest"),
        UA,
        Some("https://huangju.net/"),
        &[("Accept", "application/json, text/plain, */*"), ("Origin", SITE)],
        Some(&json!({ "deviceId": dev })),
    )
    .await?;
    if resp.status != 200 && resp.status != 201 {
        return Err(format!("剧果访客授权失败: HTTP {}", resp.status));
    }
    let v = resp.json()?;
    let token = v
        .get("token")
        .and_then(|x| x.as_str())
        .or_else(|| v.get("data").and_then(|d| d.get("token")).and_then(|x| x.as_str()))
        .unwrap_or_default()
        .to_string();
    if !valid_token(&token) {
        return Err("剧果访客授权未返回有效 token".to_string());
    }
    super::store_set(STORE_KEY, "token", json!(token));
    *TOKEN_MEM.lock().unwrap() = Some(token.clone());
    Ok(token)
}

fn drop_token(old: &str) {
    let mut mem = TOKEN_MEM.lock().unwrap();
    if mem.as_deref() == Some(old) {
        *mem = None;
        super::store_set(STORE_KEY, "token", Value::Null);
    }
}

/// 带访客 token 的 GET：401/403 时清 token、重授权、重试一次（模块 apiGet 口径）。
async fn api_get(path: &str) -> Result<HttpResp, String> {
    let mut last_err = String::new();
    for attempt in 0..2 {
        let token = fetch_token().await?;
        let auth = format!("Bearer {token}");
        let headers: [(&str, &str); 4] = [
            ("Accept", "application/json, text/plain, */*"),
            ("Accept-Language", "zh-CN,zh;q=0.9"),
            ("Origin", SITE),
            ("Authorization", &auth),
        ];
        let resp = request("GET", &format!("{API}{path}"), UA, Some("https://huangju.net/"), &headers, None).await?;
        if (resp.status == 401 || resp.status == 403) && attempt == 0 {
            drop_token(&token);
            last_err = format!("HTTP {}", resp.status);
            continue;
        }
        if !(200..300).contains(&resp.status) {
            return Err(format!(
                "剧果接口返回失败: HTTP {} {}",
                resp.status,
                resp.text().chars().take(120).collect::<String>()
            ));
        }
        return Ok(resp);
    }
    Err(format!("剧果访客授权已过期（{last_err}）"))
}

async fn api_json(path: &str) -> Result<Value, String> {
    let resp = api_get(path).await?;
    Ok(unwrap_payload(resp.json()?))
}

/* ───────────────────────── 字段映射 ───────────────────────── */

fn cover_of(row: &Value) -> String {
    fn pick(v: &Value) -> Option<String> {
        match v {
            Value::String(s) => resolve_url("https://huangju.net/", s),
            Value::Array(a) => a.iter().find_map(pick),
            Value::Object(_) => ["url", "contentUrl", "thumbnailUrl"]
                .iter()
                .find_map(|k| v.get(*k).and_then(pick)),
            _ => None,
        }
    }
    row.get("coverUrl").and_then(pick).unwrap_or_default()
}

fn card_of(row: &Value) -> Option<SrcCard> {
    let id = id_str(row.get("id")?)?;
    let title = as_str(row.get("title")?).trim().to_string();
    if title.is_empty() {
        return None;
    }
    let slug = as_str(row.get("slug").unwrap_or(&Value::Null));
    let source_id = if slug.is_empty() { id.clone() } else { format!("{slug}-{id}") };

    let mut cat_names: Vec<String> = Vec::new();
    match row.get("category") {
        Some(Value::String(s)) if !s.trim().is_empty() => cat_names.push(s.trim().to_string()),
        Some(Value::Object(o)) => {
            if let Some(n) = o.get("name").and_then(|x| x.as_str()) {
                if !n.trim().is_empty() {
                    cat_names.push(n.trim().to_string());
                }
            }
        }
        _ => {}
    }
    if let Some(Value::Array(a)) = row.get("categories") {
        for c in a {
            let n = match c {
                Value::String(s) => s.trim().to_string(),
                Value::Object(o) => o.get("name").and_then(|x| x.as_str()).unwrap_or_default().trim().to_string(),
                _ => String::new(),
            };
            if !n.is_empty() && !cat_names.contains(&n) {
                cat_names.push(n);
            }
            if cat_names.len() >= 24 {
                break;
            }
        }
    }
    let category_name = cat_names.first().cloned().unwrap_or_else(|| "短剧".to_string());
    let mut tags = cat_names.clone();
    if let Some(r) = row.get("region").and_then(|x| x.as_str()) {
        if !r.is_empty() && !tags.contains(&r.to_string()) {
            tags.push(r.to_string());
        }
    }
    if let Some(y) = row.get("year") {
        let yi = as_i64(y);
        if yi >= 1000 && !tags.contains(&format!("{yi}年")) {
            tags.push(format!("{yi}年"));
        }
    }

    Some(SrcCard {
        source_id,
        title: title.chars().take(256).collect(),
        cover: cover_of(row),
        episodes: as_i64(row.get("totalEpisodes").unwrap_or(&Value::Null)).clamp(0, 100000),
        status: match as_str(row.get("status").unwrap_or(&Value::Null)).as_str() {
            "completed" => "finished".to_string(),
            "ongoing" => "ongoing".to_string(),
            _ => String::new(),
        },
        category_name,
        tags,
        score: as_str(row.get("score").unwrap_or(&Value::Null)),
        views: String::new(),
        vip: None,
    })
}

/* ───────────────────────── Provider 接口 ───────────────────────── */

pub async fn categories() -> Result<Vec<SrcCategory>, String> {
    let v = api_json("/categories").await?;
    let arr = v.as_array().ok_or("剧果分类返回格式异常")?;
    let mut out = vec![SrcCategory { id: "@new".into(), name: "最新".into() }];
    let mut seen = std::collections::HashSet::new();
    for c in arr {
        let slug = as_str(c.get("slug").unwrap_or(&Value::Null));
        let name = as_str(c.get("name").unwrap_or(&Value::Null)).trim().to_string();
        if slug.is_empty() || slug == "hot" || name.is_empty() || name.chars().count() > 48 {
            continue;
        }
        if seen.insert(slug.clone()) {
            out.push(SrcCategory { id: slug, name });
        }
    }
    Ok(out)
}

async fn fetch_page(page: u32, category: &str, query: &str) -> Result<SrcPage, String> {
    let mut params: Vec<(&str, String)> = vec![("page", page.to_string())];
    if !query.is_empty() {
        params.push(("q", query.to_string()));
    } else if category == "@new" {
        params.push(("sort", "new".into()));
    } else if category.is_empty() {
        params.push(("sort", "hot".into()));
    } else {
        params.push(("category", category.to_string()));
    }
    let v = api_json(&format!("/dramas?{}", build_query(&params))).await?;
    let items_v = v.get("items").and_then(|x| x.as_array()).ok_or("剧果列表返回格式异常")?;
    let page_size = v.get("pageSize").map(as_i64).unwrap_or(20).clamp(1, 500);
    let items: Vec<SrcCard> = items_v.iter().filter_map(card_of).collect();
    let has_more = match v.get("total") {
        Some(t) => {
            let total = as_i64(t);
            total > 0 && (page as i64) < (total + page_size - 1) / page_size
        }
        None => (items_v.len() as i64) >= page_size,
    };
    Ok(SrcPage { items, has_more })
}

pub async fn catalog(page: u32, category: &str) -> Result<SrcPage, String> {
    fetch_page(page, category, "").await
}

pub async fn search(page: u32, query: &str) -> Result<SrcPage, String> {
    fetch_page(page, "", query).await
}

pub async fn detail(source_id: &str) -> Result<SrcDetail, String> {
    let v = api_json(&format!("/dramas/{}", path_escape(source_id))).await?;
    let card = card_of(&v).ok_or("剧果详情返回格式异常")?;
    if let Some(rid) = id_str(v.get("id").unwrap_or(&Value::Null)) {
        if !source_id.ends_with(&format!("-{rid}")) && source_id != rid {
            return Err("剧果详情与请求剧集不符".to_string());
        }
    }
    let eps_v = v.get("episodes").and_then(|x| x.as_array()).cloned().unwrap_or_default();
    let mut episodes: Vec<SrcEpisode> = Vec::new();
    for (idx, e) in eps_v.iter().enumerate() {
        if e.get("playable").and_then(|x| x.as_bool()) == Some(false) {
            continue;
        }
        let Some(eid) = e.get("id").and_then(id_str) else { continue };
        let ep_no = as_i64(e.get("epNo").unwrap_or(&Value::Null));
        let ep = if ep_no > 0 { ep_no } else { idx as i64 + 1 };
        episodes.push(SrcEpisode { key: eid, ep, title: format!("第 {ep} 集"), vip: false });
    }
    episodes.sort_by_key(|e| e.ep);
    episodes.dedup_by(|a, b| a.ep == b.ep);
    let desc: String = as_str(v.get("description").unwrap_or(&Value::Null)).chars().take(12000).collect();
    Ok(SrcDetail { card, desc, episodes })
}

/* ───────────────────────── 播放（含 CloudFront Cookie 链） ───────────────────────── */

/// 从 Set-Cookie 头里提取 CloudFront 三件套。
/// 两路：逐行取首个 name=value；再在每行内扫描出现处（应对合并行）。
/// 返回 (cookie, expires_ms)：cookie 为 None=完全没有，Some("")=有但不全。
fn extract_cf_cookies(resp: &HttpResp) -> (Option<String>, Option<i64>) {
    let mut found: std::collections::HashMap<String, String> = std::collections::HashMap::new();
    let mut expires_ms: Option<i64> = None;
    for line in resp.headers_all("set-cookie") {
        if let Some(first) = line.split(';').next() {
            if let Some((k, val)) = first.split_once('=') {
                let k = k.trim();
                if k.starts_with("CloudFront-") && !val.trim().is_empty() {
                    found.entry(k.to_string()).or_insert_with(|| val.trim().to_string());
                }
            }
        }
        for name in ["CloudFront-Policy", "CloudFront-Signature", "CloudFront-Key-Pair-Id"] {
            if found.contains_key(name) {
                continue;
            }
            if let Some(pos) = line.find(&format!("{name}=")) {
                let rest = &line[pos + name.len() + 1..];
                let val: String = rest
                    .chars()
                    .take_while(|c| !matches!(c, ';' | ',' | '"' | '\'' | ' ' | '\t'))
                    .collect();
                if !val.is_empty() {
                    found.insert(name.to_string(), val);
                }
            }
        }
        let lower = line.to_ascii_lowercase();
        if let Some(pos) = lower.find("max-age=") {
            let num: String = lower[pos + 8..]
                .chars()
                .take_while(|c| c.is_ascii_digit() || *c == '-')
                .collect();
            if let Ok(sec) = num.parse::<i64>() {
                let exp = now_ms() + sec.min(365 * 24 * 3600) * 1000;
                expires_ms = Some(expires_ms.map_or(exp, |e: i64| e.min(exp)));
            }
        }
    }
    let parts: Vec<String> = ["CloudFront-Policy", "CloudFront-Signature", "CloudFront-Key-Pair-Id"]
        .iter()
        .filter_map(|n| found.get(*n).map(|v| format!("{n}={v}")))
        .collect();
    if parts.len() == 3 {
        (Some(parts.join("; ")), expires_ms)
    } else if parts.is_empty() {
        (None, expires_ms)
    } else {
        (Some(String::new()), expires_ms)
    }
}

pub async fn play(_source_id: &str, ep_key: &str) -> Result<SrcMedia, String> {
    let resp = api_get(&format!("/play/{}", path_escape(ep_key))).await?;
    let (cookie, cookie_exp) = extract_cf_cookies(&resp);
    if cookie.as_deref() == Some("") {
        return Err("剧果未返回完整的媒体凭证".to_string());
    }
    let v = unwrap_payload(resp.json()?);
    let url = as_str(v.get("url").unwrap_or(&Value::Null));
    if url.is_empty() {
        return Err("剧果该集暂无可用播放地址".to_string());
    }
    let mut expires_ms = cookie_exp.unwrap_or(0);
    if let Some(e) = v.get("expiresAt") {
        let n = as_i64(e);
        if n > 0 {
            let ms = if n > 10_000_000_000 { n } else { n * 1000 };
            expires_ms = if expires_ms > 0 { expires_ms.min(ms) } else { ms };
        }
    }
    Ok(SrcMedia {
        url,
        referer: "https://huangju.net/".to_string(),
        user_agent: UA.to_string(),
        cookie: cookie.unwrap_or_default(),
        hls_key: None,
        expires_ms,
        play_url: String::new(),
    })
}
