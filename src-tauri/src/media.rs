//! 媒体层：封面解密 + HLS 代理。
//!
//! 站点封面是 AES-128-CBC 密文，m3u8 内部分片/key 又可能被 WebView 的 CORS 拦住，
//! 所以图片与视频统一走本地自定义协议（Windows/Android 为 `http://hg.localhost`，
//! macOS 为 `hg://localhost`，见 [`LOCAL_ORIGIN`]）。

use crate::net::fetch_bytes;
use aes::cipher::{BlockDecrypt, KeyInit};
use aes::Aes128;
use once_cell::sync::Lazy;
use percent_encoding::{percent_decode_str, utf8_percent_encode, NON_ALPHANUMERIC};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use tauri::http::{Response, StatusCode};

/// 本平台自定义协议的完整基址。
///
/// Tauri 的自定义协议地址随平台不同：Windows / Android 是 `http://<scheme>.localhost`，
/// macOS / iOS / Linux 是 `<scheme>://localhost`。m3u8 里的分片与 key 地址按它改写。
/// 前端 `src/api.ts` 的 `LOCAL` 必须与此一致，否则封面与视频全部加载失败。
#[cfg(any(target_os = "windows", target_os = "android"))]
pub const LOCAL_ORIGIN: &str = "http://hg.localhost";
#[cfg(not(any(target_os = "windows", target_os = "android")))]
pub const LOCAL_ORIGIN: &str = "hg://localhost";

const IMG_KEY: &[u8] = b"f5d965df75336270";
const IMG_IV: &[u8] = b"97b60394abc2fbe1";

static IMG_CACHE: Lazy<Mutex<HashMap<String, Arc<Vec<u8>>>>> =
    Lazy::new(|| Mutex::new(HashMap::new()));
static PL_CACHE: Lazy<Mutex<HashMap<String, Arc<String>>>> =
    Lazy::new(|| Mutex::new(HashMap::new()));

const IMG_CACHE_MAX: usize = 240;
const PL_CACHE_MAX: usize = 60;

fn cache_put<V: Clone>(map: &Mutex<HashMap<String, V>>, key: String, val: V, max: usize) {
    let mut m = map.lock().unwrap();
    if m.len() >= max {
        if let Some(k) = m.keys().next().cloned() {
            m.remove(&k);
        }
    }
    m.insert(key, val);
}

/* ───────────────────────── AES ───────────────────────── */

fn aes_cbc_decrypt(data: &[u8]) -> Option<Vec<u8>> {
    if data.is_empty() || data.len() % 16 != 0 {
        return None;
    }
    let cipher = Aes128::new_from_slice(IMG_KEY).ok()?;
    let mut prev = [0u8; 16];
    prev.copy_from_slice(IMG_IV);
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

fn strip_padding(mut buf: Vec<u8>) -> Vec<u8> {
    let pad = *buf.last().unwrap_or(&0) as usize;
    if pad > 0 && pad <= 16 && buf.len() >= pad {
        if buf[buf.len() - pad..].iter().all(|b| *b as usize == pad) {
            buf.truncate(buf.len() - pad);
        }
    }
    buf
}

fn image_kind(buf: &[u8]) -> Option<&'static str> {
    if buf.len() < 12 {
        return None;
    }
    if buf[0] == 0xFF && buf[1] == 0xD8 {
        return Some("image/jpeg");
    }
    if buf.starts_with(&[0x89, 0x50, 0x4E, 0x47]) {
        return Some("image/png");
    }
    if buf.starts_with(b"GIF8") {
        return Some("image/gif");
    }
    if buf.starts_with(b"RIFF") && &buf[8..12] == b"WEBP" {
        return Some("image/webp");
    }
    None
}

/// 取封面：命中缓存直接返回，否则下载并按需解密。
/// 相对路径封面（/upload_01/...）的文件不在站点主域上（实测主域回 404，.12 补主域的做法无效），
/// 在官网同款图片 CDN 上。2026-12-17 实测（HGhub .16 同源故障）：站点图片 CDN 已迁到
/// pic.hfdqcn.cn（绝对地址封面均出自此域，相对路径拼此域无 auth_key 也可取）；旧池
/// pic/new/image.qnlycc.cn 全部超时、pic.aluxvl.cn 已 NXDOMAIN。池首放现行 CDN，
/// qnlycc 保留一位作轮换回退（死域名不再放，免得每个封面先吃一轮超时）。
const PIC_HOSTS: [&str; 2] = [
    "https://pic.hfdqcn.cn",
    "https://pic.qnlycc.cn",
];

async fn fetch_image(url: &str) -> Result<Vec<u8>, String> {
    if let Some(path) = url.strip_prefix('/') {
        let path = format!("/{path}");
        let mut last_err = String::new();
        for host in PIC_HOSTS {
            match fetch_bytes(&format!("{host}{path}")).await {
                Ok((_, bytes)) => return Ok(bytes),
                Err(e) => last_err = e,
            }
        }
        // 兜底再试站点主域（个别相对图可能挂在主域）
        return fetch_bytes(&absolutize(&crate::net::base(), &path))
            .await
            .map(|(_, b)| b)
            .map_err(|_| last_err);
    }
    fetch_bytes(url).await.map(|(_, b)| b)
}

pub async fn load_image(url: &str) -> Result<(String, Arc<Vec<u8>>), String> {
    if let Some(hit) = IMG_CACHE.lock().unwrap().get(url).cloned() {
        let kind = image_kind(&hit).unwrap_or("image/jpeg");
        return Ok((kind.to_string(), hit));
    }
    let bytes = fetch_image(url).await?;
    let plain = if image_kind(&bytes).is_some() {
        bytes
    } else {
        let dec = aes_cbc_decrypt(&bytes).ok_or_else(|| "封面解密失败".to_string())?;
        strip_padding(dec)
    };
    let kind = image_kind(&plain).unwrap_or("image/jpeg").to_string();
    let arc = Arc::new(plain);
    cache_put(&IMG_CACHE, url.to_string(), arc.clone(), IMG_CACHE_MAX);
    Ok((kind, arc))
}

/* ───────────────────────── HLS ───────────────────────── */

fn enc(s: &str) -> String {
    utf8_percent_encode(s, NON_ALPHANUMERIC).to_string()
}

fn dec(s: &str) -> String {
    percent_decode_str(s).decode_utf8_lossy().to_string()
}

pub(crate) fn absolutize(base: &str, target: &str) -> String {
    if target.starts_with("http://") || target.starts_with("https://") {
        return target.to_string();
    }
    if let Ok(b) = url::Url::parse(base) {
        if let Ok(j) = b.join(target) {
            return j.to_string();
        }
    }
    target.to_string()
}

fn rewrite_uri_attr(line: &str, prefix: &str) -> String {
    // #EXT-X-KEY:...URI="xxx" / #EXT-X-MAP:URI="xxx"
    if let Some(start) = line.find("URI=\"") {
        let rest = &line[start + 5..];
        if let Some(end) = rest.find('"') {
            let uri = &rest[..end];
            let new = format!("{prefix}/seg?u={}", enc(uri));
            return format!("{}{}{}", &line[..start + 5], new, &rest[end..]);
        }
    }
    line.to_string()
}

/// 播放列表改写的公共实现：把分片/key 的 URI 逐行映射成代理地址。
/// map 收到的是绝对化后的上游地址，返回代理地址。
fn rewrite_playlist_text(text: &str, base_url: &str, map: &dyn Fn(&str) -> String) -> String {
    let mut out = String::with_capacity(text.len() + 512);
    for raw in text.lines() {
        let line = raw.trim_end();
        if line.is_empty() {
            out.push('\n');
            continue;
        }
        if line.starts_with('#') {
            if line.starts_with("#EXT-X-KEY") || line.starts_with("#EXT-X-MAP") {
                let absolute = absolutize_uri_in_attr(base_url, line);
                if let Some(start) = absolute.find("URI=\"") {
                    let rest = &absolute[start + 5..];
                    if let Some(end) = rest.find('"') {
                        let uri = &rest[..end];
                        out.push_str(&format!("{}{}{}", &absolute[..start + 5], map(uri), &rest[end..]));
                    } else {
                        out.push_str(&absolute);
                    }
                } else {
                    out.push_str(&absolute);
                }
            } else {
                out.push_str(line);
            }
        } else {
            let absolute = absolutize(base_url, line);
            out.push_str(&map(&absolute));
        }
        out.push('\n');
    }
    out
}

/// 取 m3u8 并把 key / 分片地址改写到本地协议。
pub async fn load_playlist(url: &str, prefix: &str) -> Result<Arc<String>, String> {
    if let Some(hit) = PL_CACHE.lock().unwrap().get(url).cloned() {
        return Ok(hit);
    }
    let (_, bytes) = fetch_bytes(url).await?;
    let text = String::from_utf8_lossy(&bytes).to_string();
    let out = rewrite_playlist_text(&text, url, &|abs| format!("{prefix}/seg?u={}", enc(abs)));

    let arc = Arc::new(out);
    cache_put(&PL_CACHE, url.to_string(), arc.clone(), PL_CACHE_MAX);
    Ok(arc)
}

fn absolutize_uri_in_attr(base: &str, line: &str) -> String {
    if let Some(start) = line.find("URI=\"") {
        let rest = &line[start + 5..];
        if let Some(end) = rest.find('"') {
            let uri = &rest[..end];
            let abs = absolutize(base, uri);
            return format!("{}{}{}", &line[..start + 5], abs, &rest[end..]);
        }
    }
    line.to_string()
}

/// 清空封面 / 播放列表内存缓存
pub fn clear_caches() {
    if let Ok(mut g) = IMG_CACHE.lock() { g.clear(); }
    if let Ok(mut g) = PL_CACHE.lock() { g.clear(); }
}

/* ─────────────────── 多源播放登记（/xpl /xsg /xkey） ───────────────────
   其他站源的播放地址要带各自的 Referer/UA/Cookie（剧果的 CloudFront Cookie、
   黄豆的固定 HLS key 等），黄果的 /hls、/seg 带不了这些头，所以源播放先把
   Media 登记成令牌，前端拿 /xpl?t=<令牌> 播，/xsg 按令牌的头转发分片。 */

#[derive(Clone)]
pub struct PlayEntry {
    pub url: String,
    pub referer: String,
    pub ua: String,
    pub cookie: String,
    pub hls_key: Option<Vec<u8>>,
}

static PLAY_REG: Lazy<Mutex<HashMap<String, Arc<PlayEntry>>>> =
    Lazy::new(|| Mutex::new(HashMap::new()));
const PLAY_REG_MAX: usize = 64;

pub fn register_play(entry: PlayEntry) -> String {
    use rand_core::{OsRng, RngCore};
    let mut b = [0u8; 12];
    OsRng.fill_bytes(&mut b);
    let token: String = b.iter().map(|x| format!("{x:02x}")).collect();
    let mut m = PLAY_REG.lock().unwrap();
    if m.len() >= PLAY_REG_MAX {
        if let Some(k) = m.keys().next().cloned() {
            m.remove(&k);
        }
    }
    m.insert(token.clone(), Arc::new(entry));
    token
}

fn get_play(token: &str) -> Option<Arc<PlayEntry>> {
    PLAY_REG.lock().unwrap().get(token).cloned()
}

/// 按登记的头拉字节（分片/key/文件共用）；range 非空时透传 Range 并回传 Content-Range。
async fn fetch_entry(
    entry: &PlayEntry,
    url: &str,
    range: Option<&str>,
) -> Result<(u16, Option<String>, Option<String>, Vec<u8>), String> {
    let client = crate::net::client();
    let mut req = client
        .get(url)
        .header("User-Agent", &entry.ua)
        .header("Referer", &entry.referer);
    if !entry.cookie.is_empty() {
        req = req.header("Cookie", &entry.cookie);
    }
    if let Some(r) = range {
        if !r.is_empty() {
            req = req.header("Range", r);
        }
    }
    let resp = req.send().await.map_err(|e| crate::net::err_text(&e))?;
    let status = resp.status().as_u16();
    let ctype = resp
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .map(|s| s.to_string());
    let crange = resp
        .headers()
        .get(reqwest::header::CONTENT_RANGE)
        .and_then(|v| v.to_str().ok())
        .map(|s| s.to_string());
    let bytes = resp.bytes().await.map_err(|e| crate::net::err_text(&e))?.to_vec();
    Ok((status, ctype, crange, bytes))
}

fn query_param(query: &str, name: &str) -> Option<String> {
    query
        .split('&')
        .find_map(|kv| kv.strip_prefix(&format!("{name}=")))
        .map(dec)
        .filter(|s| !s.is_empty())
}

/// /xpl?t= ：拉登记的播放列表并改写成分片走 /xsg；登记了固定 key 且列表里
/// 没有 EXT-X-KEY 时注入一条指向 /xkey 的 key 行（黄豆口径）。
async fn handle_xpl(token: &str, origin: &str) -> Response<Vec<u8>> {
    let Some(entry) = get_play(token) else {
        return respond(404, "text/plain", b"play token not found".to_vec(), "no-store");
    };
    match fetch_entry(&entry, &entry.url, None).await {
        Ok((status, ctype, _, bytes)) => {
            let text = String::from_utf8_lossy(&bytes).to_string();
            if !text.trim_start().starts_with("#EXTM3U") {
                // 不是播放列表（直链文件误入）：原样回传
                return respond(
                    status,
                    ctype.as_deref().unwrap_or("application/octet-stream"),
                    bytes,
                    "no-store",
                );
            }
            let mut out = rewrite_playlist_text(&text, &entry.url, &|abs| {
                format!("{origin}/xsg?t={token}&u={}", enc(abs))
            });
            if entry.hls_key.is_some() && !out.contains("#EXT-X-KEY") {
                let key_line = format!("#EXT-X-KEY:METHOD=AES-128,URI=\"{origin}/xkey?t={token}\"\n");
                if let Some(pos) = out.find('\n') {
                    out.insert_str(pos + 1, &key_line);
                }
            }
            respond(200, "application/vnd.apple.mpegurl", out.into_bytes(), "no-store")
        }
        Err(e) => respond(502, "text/plain", e.into_bytes(), "no-store"),
    }
}

/// /xsg?t=&u= ：按登记的头转发分片/key/文件（Range 透传，query 里的 r 参数）。
async fn handle_xsg(token: &str, query: &str) -> Response<Vec<u8>> {
    let Some(entry) = get_play(token) else {
        return respond(404, "text/plain", b"play token not found".to_vec(), "no-store");
    };
    let Some(target) = query_param(query, "u") else {
        return respond(400, "text/plain", b"missing u".to_vec(), "no-store");
    };
    let range = query_param(query, "r");
    match fetch_entry(&entry, &target, range.as_deref()).await {
        Ok((status, ctype, crange, bytes)) => {
            let mut b = Response::builder()
                .status(StatusCode::from_u16(status).unwrap_or(StatusCode::OK))
                .header("Content-Type", ctype.as_deref().unwrap_or("application/octet-stream"))
                .header("Access-Control-Allow-Origin", "*")
                .header("Accept-Ranges", "bytes")
                .header("Cache-Control", "public, max-age=3600");
            if let Some(cr) = crange {
                b = b.header("Content-Range", cr);
            }
            b.body(bytes).unwrap_or_else(|_| Response::new(Vec::new()))
        }
        Err(e) => respond(502, "text/plain", e.into_bytes(), "no-store"),
    }
}

/* ───────────────────────── 协议响应 ───────────────────────── */

fn respond(
    status: u16,
    ctype: &str,
    body: Vec<u8>,
    cache: &str,
) -> Response<Vec<u8>> {
    Response::builder()
        .status(StatusCode::from_u16(status).unwrap_or(StatusCode::OK))
        .header("Content-Type", ctype)
        .header("Access-Control-Allow-Origin", "*")
        .header("Cache-Control", cache)
        .body(body)
        .unwrap_or_else(|_| Response::new(Vec::new()))
}

/// 统一入口：`<LOCAL_ORIGIN>/img?u=` / `hls?u=` / `seg?u=`
///
/// `origin` 是本平台自定义协议的完整基址，见 [`LOCAL_ORIGIN`]；用于改写 m3u8 里的
/// 分片与 key 地址。正常情况下调用方直接传 [`LOCAL_ORIGIN`]。
pub async fn handle(path: &str, query: &str, origin: &str) -> Response<Vec<u8>> {
    // 多源播放路由（凭令牌，不需要 u 参数）
    if path == "/xpl" || path == "/xkey" || path == "/xsg" {
        let Some(token) = query_param(query, "t") else {
            return respond(400, "text/plain", b"missing t".to_vec(), "no-store");
        };
        match path {
            "/xpl" => return handle_xpl(&token, origin).await,
            "/xsg" => return handle_xsg(&token, query).await,
            _ => {
                return match get_play(&token).and_then(|e| e.hls_key.clone()) {
                    Some(key) => respond(200, "application/octet-stream", key, "no-store"),
                    None => respond(404, "text/plain", b"no key".to_vec(), "no-store"),
                }
            }
        }
    }

    let target = query
        .split('&')
        .find_map(|kv| kv.strip_prefix("u="))
        .map(dec)
        .unwrap_or_default();

    if target.is_empty() {
        return respond(400, "text/plain", b"missing u".to_vec(), "no-store");
    }

    match path {
        "/img" => match load_image(&target).await {
            Ok((kind, bytes)) => respond(200, &kind, bytes.as_ref().clone(), "public, max-age=86400"),
            Err(e) => respond(502, "text/plain", e.into_bytes(), "no-store"),
        },
        "/hls" => match load_playlist(&target, origin).await {
            Ok(text) => respond(
                200,
                "application/vnd.apple.mpegurl",
                text.as_bytes().to_vec(),
                "no-store",
            ),
            Err(e) => respond(502, "text/plain", e.into_bytes(), "no-store"),
        },
        "/seg" => match fetch_bytes(&target).await {
            Ok((ctype, bytes)) => respond(
                200,
                ctype.as_deref().unwrap_or("application/octet-stream"),
                bytes,
                "public, max-age=3600",
            ),
            Err(e) => respond(502, "text/plain", e.into_bytes(), "no-store"),
        },
        _ => respond(404, "text/plain", b"not found".to_vec(), "no-store"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn live_play_chain() {
        use crate::net::edge;
        let play = edge("GET", "/api/videos/117/play?ep=3&page_texts=0", None, None).await
            .expect("play api");
        let url = play["video_url"].as_str().expect("video_url").to_string();
        println!("play url: {}", &url[..url.len().min(90)]);
        let (_, bytes) = fetch_bytes(&url).await.expect("fetch playlist");
        let text = String::from_utf8_lossy(&bytes);
        println!("raw playlist len={} head={}", text.len(), &text[..text.len().min(160)]);
        let q = format!("u={}", enc(&url));
        let resp = handle("/hls", &q, LOCAL_ORIGIN).await;
        let body = String::from_utf8_lossy(resp.body()).to_string();
        println!("proxied status={} len={}", resp.status(), body.len());
        assert!(body.contains("#EXTM3U"));
        // 取一个分片验证
        let seg_line = body.lines()
            .find(|l| !l.starts_with('#') && l.contains("/seg?u="))
            .expect("seg line").to_string();
        println!("seg line: {}", &seg_line[..seg_line.len().min(120)]);
        let seg_q = seg_line.split("?u=").nth(1).unwrap();
        let seg = handle("/seg", &format!("u={seg_q}"), LOCAL_ORIGIN).await;
        println!("segment status={} len={}", seg.status(), seg.body().len());
        assert_eq!(seg.status(), 200);
        assert!(seg.body().len() > 1000);
    }

    #[tokio::test]
    async fn playlist_rewrite_works() {
        let m3u8 = "https://yd-lphu-hls.hzjvlo.cn/videos5/247f3c9862e8e1537ade0b20c45ac962/247f3c9862e8e1537ade0b20c45ac962.m3u8?auth_key=1793700503-0-0-b9575bb11258cf40cd5499c052fc5820&v=3&time=0&via=hgdj&via_bm=dx";
        let q = format!("u={}", enc(m3u8));
        let resp = handle("/hls", &q, LOCAL_ORIGIN).await;
        let body = String::from_utf8_lossy(resp.body()).to_string();
        println!("status={} len={}", resp.status(), body.len());
        println!("--- head ---\n{}", &body[..body.len().min(600)]);
        assert!(body.contains("#EXTM3U"), "not a playlist: {body}");
        assert!(body.contains("hg.localhost/seg?u="), "segments not rewritten");
    }

    #[tokio::test]
    async fn cover_decrypt_works() {
        let url = "https://pic.drleao.cn/upload_01/upload/20261029/2026102918545028336.jpg?auth_key=1793707703-0-0-1cbd9389b0b69141dd741f16bb71397a";
        match load_image(url).await {
            Ok((kind, bytes)) => {
                println!("kind={kind} len={}", bytes.len());
                assert!(kind.starts_with("image/"));
            }
            Err(e) => panic!("image failed: {e}"),
        }
    }
}