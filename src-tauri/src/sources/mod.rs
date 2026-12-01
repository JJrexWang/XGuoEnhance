//! 多源层：黄果之外的站点以原生 Provider 接入（路线 2，逐源移植）。
//!
//! 统一数据形状见各 Src* 结构；前端经 src_* 命令访问。黄果不走这里，
//! 保留 api.rs 的全套命令与页面。设计见 docs/XGUO-DESIGN.md，
//! 各源协议规格见 docs/specs/。

pub mod common;
pub mod heitao;
pub mod huangdou;
pub mod huangju;
pub mod jinguoduanju;
pub mod yeguo;

use once_cell::sync::Lazy;
use serde::Serialize;
use serde_json::Value;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Mutex, RwLock};

#[derive(Serialize, Clone)]
pub struct SrcMeta {
    pub id: String,
    pub name: String,
    pub adult: bool,
    pub has_search: bool,
    pub has_categories: bool,
}

#[derive(Serialize, Clone)]
pub struct SrcCategory {
    pub id: String,
    pub name: String,
}

#[derive(Serialize, Clone)]
pub struct SrcCard {
    pub source_id: String,
    pub title: String,
    pub cover: String,
    pub episodes: i64,
    pub status: String, // "finished" | "ongoing" | ""
    pub category_name: String,
    pub tags: Vec<String>,
    pub score: String,
    pub views: String,
    pub vip: Option<bool>,
}

#[derive(Serialize, Clone)]
pub struct SrcPage {
    pub items: Vec<SrcCard>,
    pub has_more: bool,
}

#[derive(Serialize, Clone)]
pub struct SrcEpisode {
    pub key: String, // 源内分集标识（剧果/禁果/野果=分集 id、黄豆=集序号、黑桃="sid:nid"）
    pub ep: i64,
    pub title: String,
    pub vip: bool,
}

#[derive(Serialize, Clone)]
pub struct SrcDetail {
    pub card: SrcCard,
    pub desc: String,
    pub episodes: Vec<SrcEpisode>,
}

#[derive(Serialize, Clone)]
pub struct SrcMedia {
    pub url: String,
    pub referer: String,
    pub user_agent: String,
    pub cookie: String,
    pub hls_key: Option<String>, // hex，固定密钥源（黄豆）用
    pub expires_ms: i64,
    /// 本地代理播放地址（命令层填充）：m3u8 走 /xpl、文件走 /xsg。
    pub play_url: String,
}

/* ───────────────────────── 源注册表 ───────────────────────── */

pub fn list() -> Vec<SrcMeta> {
    vec![
        SrcMeta { id: "huangju".into(), name: "剧果".into(), adult: true, has_search: true, has_categories: true },
        SrcMeta { id: "jinguoduanju".into(), name: "禁果".into(), adult: true, has_search: true, has_categories: true },
        SrcMeta { id: "yeguo".into(), name: "野果".into(), adult: true, has_search: true, has_categories: true },
        SrcMeta { id: "heitao".into(), name: "黑桃".into(), adult: true, has_search: true, has_categories: true },
        SrcMeta { id: "huangdou".into(), name: "黄豆".into(), adult: true, has_search: true, has_categories: false },
    ]
}

fn not_ready(name: &str) -> String {
    format!("{name}源正在移植中，敬请期待")
}

/* ───────────────────────── 持久小存储（sources.json） ─────────────────────────
   各源的设备 ID / 匿名 token 等小状态统一落这里：{ "<源>": { "<键>": 值 } }。 */

static STORE: Lazy<Mutex<HashMap<String, Value>>> = Lazy::new(|| Mutex::new(HashMap::new()));
static STORE_FILE: Lazy<RwLock<Option<PathBuf>>> = Lazy::new(|| RwLock::new(None));

pub fn bind(dir: &std::path::Path) {
    let path = dir.join("sources.json");
    if let Ok(text) = std::fs::read_to_string(&path) {
        if let Ok(Value::Object(m)) = serde_json::from_str::<Value>(&text) {
            let mut g = STORE.lock().unwrap();
            for (k, v) in m {
                g.insert(k, v);
            }
        }
    }
    if let Ok(mut f) = STORE_FILE.write() {
        *f = Some(path);
    }
}

pub fn store_get(source: &str, key: &str) -> Option<Value> {
    STORE.lock().ok()?.get(source)?.get(key).cloned()
}

pub fn store_set(source: &str, key: &str, val: Value) {
    {
        let mut g = match STORE.lock() {
            Ok(g) => g,
            Err(_) => return,
        };
        let entry = g.entry(source.to_string()).or_insert_with(|| Value::Object(Default::default()));
        if let Value::Object(m) = entry {
            if val.is_null() {
                m.remove(key);
            } else {
                m.insert(key.to_string(), val);
            }
        }
    }
    if let Some(path) = STORE_FILE.read().ok().and_then(|f| f.clone()) {
        if let Ok(g) = STORE.lock() {
            let obj: serde_json::Map<String, Value> =
                g.iter().map(|(k, v)| (k.clone(), v.clone())).collect();
            let _ = std::fs::write(&path, Value::Object(obj).to_string());
        }
    }
}

/* ───────────────────────── Tauri 命令 ───────────────────────── */

#[tauri::command]
pub fn src_list() -> Vec<SrcMeta> {
    list()
}

#[tauri::command]
pub async fn src_categories(source: String) -> Result<Vec<SrcCategory>, String> {
    match source.as_str() {
        "huangju" => huangju::categories().await,
        "jinguoduanju" => jinguoduanju::categories().await,
        "yeguo" => yeguo::categories().await,
        "heitao" => heitao::categories().await,
        "huangdou" => Ok(huangdou::categories_sync()), // 黄豆无分类：以榜单作分类呈现
        _ => Err("未知站点".to_string()),
    }
}

#[tauri::command]
pub async fn src_catalog(source: String, page: u32, category: String) -> Result<SrcPage, String> {
    match source.as_str() {
        "huangju" => huangju::catalog(page, &category).await,
        "jinguoduanju" => jinguoduanju::catalog(page, &category).await,
        "yeguo" => yeguo::catalog(page, &category).await,
        "heitao" => heitao::catalog(page, &category).await,
        "huangdou" => huangdou::catalog(page, &category).await,
        _ => Err("未知站点".to_string()),
    }
}

#[tauri::command]
pub async fn src_search(source: String, page: u32, query: String) -> Result<SrcPage, String> {
    match source.as_str() {
        "huangju" => huangju::search(page, &query).await,
        "jinguoduanju" => jinguoduanju::search(page, &query).await,
        "yeguo" => yeguo::search(page, &query).await,
        "heitao" => heitao::search(page, &query).await,
        "huangdou" => huangdou::search(page, &query).await,
        _ => Err("未知站点".to_string()),
    }
}

#[tauri::command]
pub async fn src_detail(source: String, source_id: String) -> Result<SrcDetail, String> {
    match source.as_str() {
        "huangju" => huangju::detail(&source_id).await,
        "jinguoduanju" => jinguoduanju::detail(&source_id).await,
        "yeguo" => yeguo::detail(&source_id).await,
        "heitao" => heitao::detail(&source_id).await,
        "huangdou" => huangdou::detail(&source_id).await,
        _ => Err("未知站点".to_string()),
    }
}

#[tauri::command]
pub async fn src_play(source: String, source_id: String, ep_key: String) -> Result<SrcMedia, String> {
    let mut media = match source.as_str() {
        "huangju" => huangju::play(&source_id, &ep_key).await?,
        "jinguoduanju" => jinguoduanju::play(&source_id, &ep_key).await?,
        "yeguo" => yeguo::play(&source_id, &ep_key).await?,
        "heitao" => heitao::play(&source_id, &ep_key).await?,
        "huangdou" => huangdou::play(&source_id, &ep_key).await?,
        _ => return Err("未知站点".to_string()),
    };
    // 登记到媒体代理：播放地址带上该源的 Referer/UA/Cookie（与固定 key）走本地协议
    if media.url.starts_with("http") {
        let key_bytes = media.hls_key.as_ref().and_then(|h| hex_decode(h));
        let token = crate::media::register_play(crate::media::PlayEntry {
            url: media.url.clone(),
            referer: media.referer.clone(),
            ua: media.user_agent.clone(),
            cookie: media.cookie.clone(),
            hls_key: key_bytes,
        });
        media.play_url = if media.url.to_ascii_lowercase().contains(".m3u8") {
            format!("{}/xpl?t={token}", crate::media::LOCAL_ORIGIN)
        } else {
            format!(
                "{}/xsg?t={token}&u={}",
                crate::media::LOCAL_ORIGIN,
                percent_encoding::utf8_percent_encode(&media.url, percent_encoding::NON_ALPHANUMERIC)
            )
        };
    }
    Ok(media)
}

pub fn hex_decode(s: &str) -> Option<Vec<u8>> {
    if s.len() % 2 != 0 {
        return None;
    }
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&s[i..i + 2], 16).ok())
        .collect()
}
