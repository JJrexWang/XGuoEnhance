//! 禁果短剧（jinguoduanju.app）原生 Provider。协议规格见 docs/specs/jinguoduanju.md，
//! 2026-12-01 已全链路实测（设备授权 → 导航/筛选分类 → 全量列表 → 详情 → 播放）。

use super::common::*;
use super::{SrcCard, SrcCategory, SrcDetail, SrcEpisode, SrcMedia, SrcPage};
use serde_json::{json, Value};
use std::collections::HashSet;
use std::sync::Mutex as StdMutex;
use tokio::sync::Mutex as TokioMutex;

const SITE_ORIGIN: &str = "https://jinguoduanju.app";
const UA: &str = "Mozilla/5.0 (iPhone; CPU iPhone OS 17_0 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/17.0 Mobile/15E148 Safari/604.1";
const STORE_KEY: &str = "jinguoduanju";
const BASES: [&str; 3] = [
    "https://jinguoduanju.app/api/v1",
    "https://jgdj.app/api/v1",
    "https://play.jinguoduanju.app/api/v1",
];
const PAGE_SIZE: usize = 24;

static TOKEN_LOCK: TokioMutex<()> = TokioMutex::const_new(());
static TOKEN_MEM: StdMutex<Option<String>> = StdMutex::new(None);
static LIST_CACHE: StdMutex<Option<std::collections::HashMap<String, (i64, Vec<SrcCard>)>>> =
    StdMutex::new(None);

fn origin() -> String {
    if let Some(v) = super::store_get(STORE_KEY, "api_base") {
        if let Some(b) = v.as_str() {
            if let Ok(u) = url::Url::parse(b) {
                if let Some(h) = u.host_str() {
                    return format!("{}://{}", u.scheme(), h);
                }
            }
        }
    }
    SITE_ORIGIN.to_string()
}

fn referer() -> String {
    format!("{}/", origin())
}

fn valid_token(t: &str) -> bool {
    !t.is_empty() && t.len() <= 8192 && t.bytes().all(|b| (0x21..=0x7e).contains(&b))
}

fn device_id() -> String {
    if let Some(v) = super::store_get(STORE_KEY, "device") {
        if let Some(s) = v.as_str() {
            if s.starts_with("h5:") && s.len() > 3 {
                return s.to_string();
            }
        }
    }
    let id = format!("h5:{}", uuid_v4());
    super::store_set(STORE_KEY, "device", json!(id));
    id
}

fn bases_order() -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    if let Some(v) = super::store_get(STORE_KEY, "api_base") {
        if let Some(s) = v.as_str() {
            if BASES.contains(&s) {
                out.push(s.to_string());
            }
        }
    }
    for b in BASES {
        if !out.iter().any(|x| x == b) {
            out.push(b.to_string());
        }
    }
    out
}

fn pin_base(b: &str) {
    super::store_set(STORE_KEY, "api_base", json!(b));
}

/// 在指定 base 上做设备授权，成功返回 token。
async fn auth_at(base: &str) -> Result<String, String> {
    let dev = device_id();
    let org = origin();
    let rfr = referer();
    let resp = request(
        "POST",
        &format!("{base}/auth/device"),
        UA,
        Some(&rfr),
        &[("Accept", "application/json, text/plain, */*"), ("Origin", &org)],
        Some(&json!({ "attributionToken": "", "channelCode": "", "deviceId": dev })),
    )
    .await?;
    if resp.status != 200 && resp.status != 201 {
        return Err(format!("HTTP {}", resp.status));
    }
    let v = resp.json()?;
    let token = v
        .get("token")
        .and_then(|x| x.as_str())
        .or_else(|| v.get("data").and_then(|d| d.get("token")).and_then(|x| x.as_str()))
        .unwrap_or_default()
        .to_string();
    if !valid_token(&token) {
        return Err("设备授权未返回有效 token".to_string());
    }
    Ok(token)
}

async fn fetch_token(base: &str) -> Result<String, String> {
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
    let token = auth_at(base).await?;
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

enum CallErr {
    /// 401：清 token 重授权后整请求重试一次
    AuthExpired,
    /// 带站点消息的业务错误：不换线、直接上抛
    Business(String),
    /// 网络/线路错误：换下一条 base
    Network(String),
}

async fn get_once(base: &str, path: &str) -> Result<Value, CallErr> {
    let token = fetch_token(base).await.map_err(CallErr::Network)?;
    let auth = format!("Bearer {token}");
    let org = origin();
    let rfr = referer();
    let headers: [(&str, &str); 3] = [
        ("Accept", "application/json, text/plain, */*"),
        ("Origin", &org),
        ("Authorization", &auth),
    ];
    let resp = request("GET", &format!("{base}{path}"), UA, Some(&rfr), &headers, None)
        .await
        .map_err(CallErr::Network)?;
    if resp.status == 401 {
        drop_token(&token);
        return Err(CallErr::AuthExpired);
    }
    if !(200..300).contains(&resp.status) {
        // 业务错误：取站点 message（≤180 字、无换行才用）
        let msg = resp
            .json()
            .ok()
            .and_then(|v| {
                ["message", "msg", "tip"]
                    .iter()
                    .find_map(|k| v.get(*k).and_then(|x| x.as_str()).map(|s| s.to_string()))
            })
            .filter(|s| !s.is_empty() && s.chars().count() <= 180 && !s.contains('\n'));
        return Err(CallErr::Business(match msg {
            Some(m) => format!("禁果短剧接口返回失败：{m}"),
            None => format!("禁果短剧接口返回失败: HTTP {}", resp.status),
        }));
    }
    resp.json().map_err(|e| CallErr::Business(e))
}

/// 跨线路 GET：钉住优先；网络错误换线，业务错误直抛，401 重授权重试一次。
async fn api_get(path: &str) -> Result<Value, String> {
    let mut last = String::new();
    for base in bases_order() {
        for attempt in 0..2 {
            match get_once(&base, path).await {
                Ok(v) => {
                    pin_base(&base);
                    return Ok(v);
                }
                Err(CallErr::AuthExpired) if attempt == 0 => continue,
                Err(CallErr::AuthExpired) => {
                    return Err("禁果短剧设备授权已过期".to_string());
                }
                Err(CallErr::Business(m)) => return Err(m),
                Err(CallErr::Network(e)) => {
                    last = e;
                    break;
                }
            }
        }
    }
    Err(format!("禁果短剧线路暂不可用（{last}）"))
}

/* ───────────────────────── 字段映射 ───────────────────────── */

fn cover_of(row: &Value) -> String {
    fn pick(v: &Value) -> Option<String> {
        match v {
            Value::String(s) => resolve_url(&referer(), s),
            Value::Array(a) => a.iter().find_map(pick),
            Value::Object(_) => ["url", "src", "cover", "image", "pic", "contentUrl", "thumbnailUrl"]
                .iter()
                .find_map(|k| v.get(*k).and_then(pick)),
            _ => None,
        }
    }
    row.get("coverUrl")
        .and_then(pick)
        .or_else(|| row.get("cover").and_then(pick))
        .unwrap_or_default()
}

fn card_of(row: &Value) -> Option<SrcCard> {
    let id = id_str(row.get("id")?)?;
    if !id.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let title = as_str(row.get("title")?).trim().to_string();
    if title.is_empty() {
        return None;
    }
    let mut tags: Vec<String> = Vec::new();
    if let Some(Value::Array(a)) = row.get("tags") {
        for t in a {
            let s = as_str(t).trim().to_string();
            if !s.is_empty() && s.chars().count() <= 24 && !tags.contains(&s) {
                tags.push(s);
            }
            if tags.len() >= 32 {
                break;
            }
        }
    }
    let heat = as_i64(row.get("heat").unwrap_or(&Value::Null));
    let vip = match row.get("filmType") {
        Some(v) => {
            let s = as_str(v);
            if s.is_empty() {
                None
            } else if s.to_ascii_uppercase() == "FREE" {
                Some(false)
            } else {
                Some(true)
            }
        }
        None => None,
    };
    Some(SrcCard {
        source_id: id,
        title: title.chars().take(512).collect(),
        cover: cover_of(row),
        episodes: as_i64(row.get("episodeCount").unwrap_or(&Value::Null)).clamp(0, 100000),
        status: String::new(),
        category_name: tags.first().cloned().unwrap_or_else(|| "短剧".to_string()),
        tags,
        score: String::new(),
        views: if heat > 0 { format!("{heat} 热度") } else { String::new() },
        vip,
    })
}

/* ───────────────────────── 分类 ───────────────────────── */

pub async fn categories() -> Result<Vec<SrcCategory>, String> {
    let mut out: Vec<SrcCategory> = vec![
        SrcCategory { id: "home".into(), name: "推荐".into() },
        SrcCategory { id: "heat".into(), name: "热度".into() },
    ];
    let mut seen_ids: HashSet<String> = out.iter().map(|c| c.id.clone()).collect();
    let mut seen_names: HashSet<String> = out.iter().map(|c| c.name.clone()).collect();
    seen_names.insert("全部".to_string());

    let nav = api_get("/top-navigation").await?;
    if let Some(arr) = nav.as_array() {
        for n in arr.iter().take(200) {
            if n.get("active").and_then(|x| x.as_bool()) == Some(false) {
                continue;
            }
            if n.get("valid").and_then(|x| x.as_bool()) == Some(false) {
                continue;
            }
            if as_str(n.get("targetType").unwrap_or(&Value::Null)).eq_ignore_ascii_case("SYSTEM") {
                continue;
            }
            let Some(id) = id_str(n.get("id").unwrap_or(&Value::Null)) else { continue };
            if !id.bytes().all(|b| b.is_ascii_digit()) {
                continue;
            }
            let name = as_str(n.get("frontendName").unwrap_or(&Value::Null)).trim().to_string();
            let cid = format!("nav:{id}");
            if name.is_empty() || name.chars().count() > 24 || seen_ids.contains(&cid) || seen_names.contains(&name) {
                continue;
            }
            seen_ids.insert(cid.clone());
            seen_names.insert(name.clone());
            out.push(SrcCategory { id: cid, name });
            if out.len() >= 64 {
                return Ok(out);
            }
        }
    }

    // filter-config 失败可容忍
    if let Ok(fc) = api_get("/filter-config").await {
        if let Some(groups) = fc.as_array() {
            'outer: for g in groups.iter().take(80) {
                if g.get("active").and_then(|x| x.as_bool()) == Some(false) {
                    continue;
                }
                if g.get("frontendVisible").and_then(|x| x.as_bool()) == Some(false) {
                    continue;
                }
                if let Some(Value::Array(tags)) = g.get("tags") {
                    for t in tags.iter().take(300) {
                        if t.get("active").and_then(|x| x.as_bool()) == Some(false) {
                            continue;
                        }
                        if t.get("frontendVisible").and_then(|x| x.as_bool()) == Some(false) {
                            continue;
                        }
                        let Some(id) = id_str(t.get("id").unwrap_or(&Value::Null)) else { continue };
                        if !id.bytes().all(|b| b.is_ascii_digit()) {
                            continue;
                        }
                        let name = as_str(t.get("name").unwrap_or(&Value::Null)).trim().to_string();
                        let cid = format!("tag:{id}");
                        if name.is_empty() || name.chars().count() > 24 || seen_ids.contains(&cid) || seen_names.contains(&name) {
                            continue;
                        }
                        seen_ids.insert(cid.clone());
                        seen_names.insert(name.clone());
                        out.push(SrcCategory { id: cid, name });
                        if out.len() >= 64 {
                            break 'outer;
                        }
                    }
                }
            }
        }
    }
    Ok(out)
}

/* ───────────────────────── 目录 / 搜索（全量拉取 + 本地分页） ───────────────────────── */

async fn listing(category: &str, query: &str) -> Result<Vec<SrcCard>, String> {
    let key = format!("{category}\0{query}");
    {
        let g = LIST_CACHE.lock().unwrap();
        if let Some(map) = g.as_ref() {
            if let Some((at, items)) = map.get(&key) {
                if now_ms() - *at < 10 * 60 * 1000 {
                    return Ok(items.clone());
                }
            }
        }
    }
    let mut params: Vec<(&str, String)> = Vec::new();
    if !query.is_empty() {
        params.push(("sort", "latest".into()));
        params.push(("q", query.to_string()));
    } else {
        match category {
            "heat" => params.push(("sort", "heat".into())),
            _ if category.starts_with("nav:") => {
                params.push(("navigationId", category[4..].to_string()));
            }
            _ if category.starts_with("tag:") => {
                params.push(("tags", category[4..].to_string()));
            }
            _ => {
                params.push(("displayArea", "HOME_FEED".into()));
                params.push(("sort", "latest".into()));
            }
        }
    }
    let v = api_get(&format!("/dramas?{}", build_query(&params))).await?;
    let rows: Vec<Value> = if let Some(a) = v.as_array() {
        a.clone()
    } else {
        ["dramas", "list", "items", "records"]
            .iter()
            .find_map(|k| v.get(*k).and_then(|x| x.as_array()).cloned())
            .ok_or("禁果短剧列表返回格式异常")?
    };
    if rows.len() > 20000 {
        return Err("禁果短剧列表数据异常".to_string());
    }
    let mut seen: HashSet<String> = HashSet::new();
    let items: Vec<SrcCard> = rows
        .iter()
        .filter_map(card_of)
        .filter(|c| seen.insert(c.source_id.clone()))
        .collect();
    {
        let mut g = LIST_CACHE.lock().unwrap();
        let map = g.get_or_insert_with(Default::default);
        if map.len() >= 8 {
            map.clear();
        }
        map.insert(key, (now_ms(), items.clone()));
    }
    Ok(items)
}

fn paginate(all: &[SrcCard], page: u32) -> SrcPage {
    let start = ((page.max(1) - 1) as usize) * PAGE_SIZE;
    if start >= all.len() {
        return SrcPage { items: Vec::new(), has_more: false };
    }
    let end = (start + PAGE_SIZE).min(all.len());
    SrcPage { items: all[start..end].to_vec(), has_more: end < all.len() }
}

pub async fn catalog(page: u32, category: &str) -> Result<SrcPage, String> {
    let all = listing(category, "").await?;
    Ok(paginate(&all, page))
}

pub async fn search(page: u32, query: &str) -> Result<SrcPage, String> {
    let all = listing("", query).await?;
    Ok(paginate(&all, page))
}

/* ───────────────────────── 详情 ───────────────────────── */

pub async fn detail(source_id: &str) -> Result<SrcDetail, String> {
    if !source_id.bytes().all(|b| b.is_ascii_digit()) || source_id.is_empty() {
        return Err("禁果短剧剧集 ID 无效".to_string());
    }
    let v = api_get(&format!("/dramas/{}", path_escape(source_id))).await?;
    let drama = v.get("drama").cloned().unwrap_or_else(|| v.clone());
    let card = card_of(&drama).ok_or("禁果短剧详情返回格式异常")?;
    if card.source_id != source_id {
        return Err("禁果短剧详情与请求剧集不符".to_string());
    }
    let mut desc: String = as_str(drama.get("description").unwrap_or(&Value::Null));
    if desc.is_empty() {
        desc = as_str(v.get("description").unwrap_or(&Value::Null));
    }
    if desc.is_empty() {
        desc = as_str(drama.get("subtitle").unwrap_or(&Value::Null));
    }
    desc = desc.chars().take(12000).collect();

    let eps_v = v
        .get("episodes")
        .and_then(|x| x.as_array())
        .ok_or("禁果短剧详情缺少分集")?;
    if eps_v.len() > 10000 {
        return Err("禁果短剧分集数据异常".to_string());
    }
    let mut seen_id: HashSet<String> = HashSet::new();
    let mut seen_ep: HashSet<i64> = HashSet::new();
    let mut episodes: Vec<SrcEpisode> = Vec::new();
    for e in eps_v {
        let Some(eid) = e.get("id").and_then(id_str) else {
            return Err("禁果短剧分集缺少 ID".to_string());
        };
        let num = as_i64(e.get("number").unwrap_or(&Value::Null));
        if num < 1 || num > 100000 || !seen_id.insert(eid.clone()) || !seen_ep.insert(num) {
            return Err("禁果短剧分集数据重复或异常".to_string());
        }
        let t = as_str(e.get("title").unwrap_or(&Value::Null)).trim().to_string();
        episodes.push(SrcEpisode {
            key: eid,
            ep: num,
            title: if t.is_empty() { format!("第{num}集") } else { t.chars().take(256).collect() },
            vip: e.get("locked").and_then(|x| x.as_bool()) == Some(true),
        });
    }
    let mut card = card;
    if (episodes.len() as i64) > card.episodes {
        card.episodes = episodes.len() as i64;
    }
    Ok(SrcDetail { card, desc, episodes })
}

/* ───────────────────────── 播放 ───────────────────────── */

/// Go strconv.Unquote 的双引号字符串版：先按模块口径把原文的 " 转义再包引号解析。
/// 解析失败返回 None（上层回退原串）。
fn go_unquote(raw: &str) -> Option<String> {
    let wrapped = format!("\"{}\"", raw.replace('"', "\\\""));
    let chars: Vec<char> = wrapped.chars().collect();
    if chars.len() < 2 || chars[0] != '"' {
        return None;
    }
    let mut out = String::new();
    let mut i = 1;
    while i < chars.len() {
        let c = chars[i];
        if c == '"' {
            return if i == chars.len() - 1 { Some(out) } else { None };
        }
        if c != '\\' {
            out.push(c);
            i += 1;
            continue;
        }
        i += 1;
        if i >= chars.len() {
            return None;
        }
        let e = chars[i];
        i += 1;
        match e {
            'a' => out.push('\u{7}'),
            'b' => out.push('\u{8}'),
            'f' => out.push('\u{c}'),
            'n' => out.push('\n'),
            'r' => out.push('\r'),
            't' => out.push('\t'),
            'v' => out.push('\u{b}'),
            '\\' => out.push('\\'),
            '\'' => out.push('\''),
            '"' => out.push('"'),
            'x' => {
                if i + 2 > chars.len() {
                    return None;
                }
                let h: String = chars[i..i + 2].iter().collect();
                let b = u8::from_str_radix(&h, 16).ok()?;
                out.push(b as char);
                i += 2;
            }
            'u' => {
                if i + 4 > chars.len() {
                    return None;
                }
                let h: String = chars[i..i + 4].iter().collect();
                let cp = u32::from_str_radix(&h, 16).ok()?;
                out.push(char::from_u32(cp)?);
                i += 4;
            }
            'U' => {
                if i + 8 > chars.len() {
                    return None;
                }
                let h: String = chars[i..i + 8].iter().collect();
                let cp = u32::from_str_radix(&h, 16).ok()?;
                out.push(char::from_u32(cp)?);
                i += 8;
            }
            '0'..='7' => {
                let mut val = e as u32 - '0' as u32;
                let mut n = 1;
                while n < 3 && i < chars.len() && ('0'..='7').contains(&chars[i]) {
                    val = val * 8 + (chars[i] as u32 - '0' as u32);
                    i += 1;
                    n += 1;
                }
                out.push(char::from_u32(val)?);
            }
            _ => return None,
        }
    }
    None
}

/// 地址清洗链（模块 normalizeMediaUrl 口径）。
fn normalize_media_url(raw: &str) -> Option<String> {
    let mut s = html_unescape(raw);
    s = s.trim().trim_matches(|c| c == '"' || c == '\'' || c == ' ' || c == '\t' || c == '\n' || c == '\r').to_string();
    if let Some(u) = go_unquote(&s) {
        s = u;
    }
    s = s.replace("\\/", "/");
    s = s.trim().to_string();
    let mut url = resolve_url(&referer(), &s)?;
    if url.starts_with("http://") {
        url = format!("https://{}", &url[7..]);
    }
    let lower = url.to_ascii_lowercase();
    if !lower.contains(".m3u8") && !lower.contains(".mp4") {
        return None;
    }
    let parsed = url::Url::parse(&url).ok()?;
    if parsed.username() != "" || parsed.password().is_some() {
        return None;
    }
    Some(url)
}

pub async fn play(source_id: &str, ep_key: &str) -> Result<SrcMedia, String> {
    if !ep_key.bytes().all(|b| b.is_ascii_digit()) || ep_key.is_empty() {
        return Err("禁果短剧分集 ID 无效".to_string());
    }
    let v = api_get(&format!("/episodes/{}/play", path_escape(ep_key))).await?;
    let data = unwrap_payload(v);
    if let Some(eid) = data.get("episodeId").and_then(id_str) {
        if eid != ep_key {
            return Err("禁果短剧播放与请求分集不符".to_string());
        }
    }
    if data.get("allowance").and_then(|a| a.get("allowed")).and_then(|x| x.as_bool()) == Some(false) {
        return Err("该集需要会员或解锁后才能播放".to_string());
    }
    let raw = as_str(data.get("videoUrl").unwrap_or(&Value::Null));
    let url = normalize_media_url(&raw).ok_or("禁果短剧该集暂无可用播放地址")?;
    let _ = source_id;
    Ok(SrcMedia {
        url,
        referer: referer(),
        user_agent: UA.to_string(),
        cookie: String::new(),
        hls_key: None,
        expires_ms: 0,
        play_url: String::new(),
    })
}
