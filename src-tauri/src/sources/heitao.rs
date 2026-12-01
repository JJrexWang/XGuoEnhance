//! 黑桃（heitaodj.com）原生 Provider：苹果 CMS 式 SSR HTML 抓取，无 JSON API。
//! 协议规格见 docs/specs/heitao.md，2026-12-01 已全链路实测。
//! 最大未知项已解：player 页的 player_aaaa（encrypt=0）解出的就是可直接播放的
//! m3u8 地址（标准 EXT-X-KEY 相对 key 文件），宿主 prepareWebMedia 的等价物
//! 就是原样使用——与其它源一样走 /xpl 令牌管线即可。
//! HTML 处理为定制的轻量扫描器（依赖缓存里没有 scraper/ego-tree，按模板需求手写）。

use super::common::*;
use super::{SrcCard, SrcCategory, SrcDetail, SrcEpisode, SrcMedia, SrcPage};
use base64::Engine;
use serde_json::Value;
use std::collections::{BTreeMap, HashMap, HashSet};

const UA: &str = "Mozilla/5.0 (Linux; Android 13; Pixel 7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/126.0.0.0 Mobile Safari/537.36";
const SITE: &str = "https://heitaodj.com";
const AGE_COOKIE: &str = "heitao_age_confirmed=1";

/* ───────────────────────── 轻量 HTML 扫描 ───────────────────────── */

#[derive(Debug, Clone, Default)]
struct Tag {
    name: String,
    attrs: Vec<(String, String)>,
    /// 开标签结束位置（inner 起点）
    inner_start: usize,
    /// 闭标签起点（inner 终点）；自闭合/无闭合时等于 inner_start
    inner_end: usize,
}

impl Tag {
    fn attr(&self, name: &str) -> Option<&str> {
        self.attrs
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }
    fn has_class(&self, class: &str) -> bool {
        self.attr("class")
            .map(|c| c.split_whitespace().any(|x| x == class))
            .unwrap_or(false)
    }
}

/// 解析从 `<` 开始的一个开标签（attrs 引号感知）。返回 (tag, 标签结束后的下标)。
fn parse_open_tag(html: &str, lt: usize) -> Option<(Tag, usize)> {
    let bytes = html.as_bytes();
    let mut i = lt + 1;
    if i >= bytes.len() || !bytes[i].is_ascii_alphabetic() {
        return None;
    }
    let name_start = i;
    while i < bytes.len() && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'-') {
        i += 1;
    }
    let name = html[name_start..i].to_ascii_lowercase();
    let mut attrs: Vec<(String, String)> = Vec::new();
    while i < bytes.len() {
        while i < bytes.len() && (bytes[i] as char).is_whitespace() {
            i += 1;
        }
        if i >= bytes.len() {
            return None;
        }
        if bytes[i] == b'>' {
            let mut tag = Tag { name, attrs, inner_start: i + 1, inner_end: i + 1 };
            tag.inner_end = tag.inner_start;
            return Some((tag, i + 1));
        }
        if bytes[i] == b'/' {
            i += 1;
            continue;
        }
        let an_start = i;
        while i < bytes.len()
            && !(bytes[i] as char).is_whitespace()
            && bytes[i] != b'='
            && bytes[i] != b'>'
            && bytes[i] != b'/'
        {
            i += 1;
        }
        let aname = html[an_start..i].to_ascii_lowercase();
        while i < bytes.len() && (bytes[i] as char).is_whitespace() {
            i += 1;
        }
        let mut value = String::new();
        if i < bytes.len() && bytes[i] == b'=' {
            i += 1;
            while i < bytes.len() && (bytes[i] as char).is_whitespace() {
                i += 1;
            }
            if i < bytes.len() && (bytes[i] == b'"' || bytes[i] == b'\'') {
                let q = bytes[i];
                i += 1;
                let v_start = i;
                while i < bytes.len() && bytes[i] != q {
                    i += 1;
                }
                value = html[v_start..i].to_string();
                if i < bytes.len() {
                    i += 1;
                }
            } else {
                let v_start = i;
                while i < bytes.len() && !(bytes[i] as char).is_whitespace() && bytes[i] != b'>' {
                    i += 1;
                }
                value = html[v_start..i].to_string();
            }
        }
        if !aname.is_empty() {
            attrs.push((aname, html_unescape(&value)));
        }
    }
    None
}

/// 找同名标签的闭合位置（深度计数），返回闭标签的起点下标。
fn find_close(html: &str, tag: &Tag) -> usize {
    let bytes = html.as_bytes();
    let mut depth = 1usize;
    let mut i = tag.inner_start;
    let open_pat = format!("<{}", tag.name);
    let close_pat = format!("</{}", tag.name);
    while i < bytes.len() {
        if bytes[i] == b'<' {
            if html[i..].starts_with(&close_pat) {
                let after = i + close_pat.len();
                if after >= bytes.len() || matches!(bytes[after], b'>' | b' ' | b'\t' | b'\n' | b'\r') {
                    depth -= 1;
                    if depth == 0 {
                        return i;
                    }
                    i = after;
                    continue;
                }
            } else if html[i..].starts_with(&open_pat) {
                let after = i + open_pat.len();
                if after < bytes.len()
                    && matches!(bytes[after], b'>' | b' ' | b'\t' | b'\n' | b'\r' | b'/')
                {
                    // 自闭合 <tag ... /> 不加深度
                    if let Some((_, end)) = parse_open_tag(html, i) {
                        let self_close = end >= 2 && bytes[end - 2] == b'/';
                        if !self_close {
                            depth += 1;
                        }
                        i = end;
                        continue;
                    }
                }
            }
        }
        i += 1;
    }
    html.len()
}

/// 扫描全部 <a>（含 inner HTML）。
fn scan_anchors(html: &str) -> Vec<(Tag, String)> {
    let mut out = Vec::new();
    let bytes = html.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'<'
            && i + 2 < bytes.len()
            && (bytes[i + 1] == b'a' || bytes[i + 1] == b'A')
            && matches!(bytes[i + 2], b' ' | b'\t' | b'\n' | b'\r' | b'>')
        {
            if let Some((mut tag, _)) = parse_open_tag(html, i) {
                let close = find_close(html, &tag);
                tag.inner_end = close;
                let inner = html[tag.inner_start..close].to_string();
                out.push((tag.clone(), inner));
                i = close.max(tag.inner_start);
                continue;
            }
        }
        i += 1;
    }
    out
}

/// 找第一个带指定 class 的元素，返回 (tag, inner HTML)。
fn find_by_class(html: &str, class: &str) -> Option<(Tag, String)> {
    let bytes = html.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'<' {
            if let Some((mut tag, end)) = parse_open_tag(html, i) {
                if tag.has_class(class) {
                    let close = find_close(html, &tag);
                    tag.inner_end = close;
                    let inner = html[tag.inner_start..close].to_string();
                    return Some((tag, inner));
                }
                i = end;
                continue;
            }
        }
        i += 1;
    }
    None
}

/// 片段纯文本：剥标签、反转义、折叠空白。
fn text_of(fragment: &str) -> String {
    let mut out = String::new();
    let mut in_tag = false;
    for c in fragment.chars() {
        match c {
            '<' => in_tag = true,
            '>' => in_tag = false,
            _ if !in_tag => out.push(c),
            _ => {}
        }
    }
    let un = html_unescape(&out);
    un.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn first_img(inner: &str) -> Option<Tag> {
    let bytes = inner.as_bytes();
    let mut i = 0;
    while i + 4 < bytes.len() {
        if bytes[i] == b'<'
            && inner[i + 1..i + 4].eq_ignore_ascii_case("img")
            && matches!(bytes[i + 4], b' ' | b'\t' | b'\n' | b'\r' | b'>' | b'/')
        {
            if let Some((tag, _)) = parse_open_tag(inner, i) {
                return Some(tag);
            }
        }
        i += 1;
    }
    None
}

/* ───────────────────────── 路由解析（规格口径） ───────────────────────── */

struct Route {
    action: String,
    params: BTreeMap<String, String>,
}

/// 解析站内 href：剥 /index.php 与 .html，vod/<action>/<k>/<v>... 成对。
fn parse_route(page_url: &str, href: &str) -> Option<Route> {
    let abs = resolve_url(page_url, href)?;
    let u = url::Url::parse(&abs).ok()?;
    let site_u = url::Url::parse(SITE).ok()?;
    if u.host_str() != site_u.host_str() {
        return None;
    }
    let mut path = u.path().to_string();
    if let Some(rest) = path.strip_prefix("/index.php") {
        path = rest.to_string();
    }
    if let Some(rest) = path.strip_suffix(".html") {
        path = rest.to_string();
    }
    let segs: Vec<&str> = path.split('/').filter(|s| !s.is_empty()).collect();
    if segs.len() < 2 || segs[0] != "vod" {
        return None;
    }
    let action = segs[1].to_string();
    if !["type", "show", "search", "play", "detail"].contains(&action.as_str()) {
        return None;
    }
    let rest = &segs[2..];
    if rest.len() % 2 != 0 {
        return None;
    }
    let mut params = BTreeMap::new();
    for pair in rest.chunks(2) {
        params.insert(pair[0].to_string(), pair[1].to_string());
    }
    Some(Route { action, params })
}

fn numeric_id(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 18
        && s.bytes().all(|b| b.is_ascii_digit())
        && !s.starts_with('0')
}

/* ───────────────────────── 页面拉取 ───────────────────────── */

async fn fetch_page(url: &str) -> Result<(String, String), String> {
    let resp = request("GET", url, UA, Some(&format!("{SITE}/")), &[("Accept", "text/html,*/*")], None)
        .await?;
    if !(200..300).contains(&resp.status) {
        return Err(format!("黑桃页面返回失败: HTTP {}", resp.status));
    }
    if resp.body.len() > 4 * 1024 * 1024 {
        return Err("黑桃页面过大".to_string());
    }
    Ok((resp.final_url.clone(), resp.text()))
}

/* ───────────────────────── 分类（首页动态抓） ───────────────────────── */

pub async fn categories() -> Result<Vec<SrcCategory>, String> {
    let (final_url, html) = fetch_page(&format!("{SITE}/")).await?;
    let mut by_id: Vec<SrcCategory> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    for (tag, inner) in scan_anchors(&html) {
        let Some(href) = tag.attr("href") else { continue };
        let Some(route) = parse_route(&final_url, href) else { continue };
        if route.action != "type" {
            continue;
        }
        let Some(id) = route.params.get("id") else { continue };
        if !numeric_id(id) || id.len() > 6 {
            continue;
        }
        let name = text_of(&inner);
        if name.is_empty() || name.chars().count() > 48 {
            continue;
        }
        if seen.insert(id.clone()) {
            by_id.push(SrcCategory { id: id.clone(), name });
        } else if name != "更多" {
            // 同一分类有多个入口（导航名与「更多」）：优先保留真实分类名
            if let Some(slot) = by_id.iter_mut().find(|c| c.id == *id) {
                if slot.name == "更多" {
                    slot.name = name;
                }
            }
        }
        if by_id.len() >= 32 {
            break;
        }
    }
    if by_id.is_empty() {
        return Err("黑桃分类获取失败".to_string());
    }
    Ok(by_id)
}

/* ───────────────────────── 目录 / 搜索 ───────────────────────── */

fn card_from_anchor(tag: &Tag, inner: &str, page_url: &str) -> Option<SrcCard> {
    let href = tag.attr("href")?;
    let route = parse_route(page_url, href)?;
    if route.action != "detail" {
        return None;
    }
    let id = route.params.get("id")?;
    if !numeric_id(id) {
        return None;
    }
    let img = first_img(inner);
    let mut title = tag.attr("title").unwrap_or("").trim().to_string();
    if title.is_empty() {
        if let Some(im) = &img {
            title = im.attr("alt").unwrap_or("").trim().to_string();
        }
    }
    if title.is_empty() {
        title = text_of(inner);
    }
    if title.is_empty() {
        return None;
    }
    let cover = img
        .as_ref()
        .and_then(|im| {
            ["src", "data-src", "data-original"]
                .iter()
                .find_map(|k| im.attr(k).filter(|s| !s.trim().is_empty()))
        })
        .and_then(|s| resolve_url(page_url, s))
        .map(|u| {
            if let Some(rest) = u.strip_prefix("http://") {
                format!("https://{rest}")
            } else {
                u
            }
        })
        .filter(|u| {
            url::Url::parse(u)
                .map(|p| p.username() == "" && p.password().is_none() && p.host_str().is_some())
                .unwrap_or(false)
        })
        .unwrap_or_default();
    let mut episodes = 0i64;
    if let Some((_, label_inner)) = find_by_class(inner, "label") {
        let remark = text_of(&label_inner);
        if let Some(num) = remark.strip_suffix('集') {
            if let Ok(n) = num.trim().parse::<i64>() {
                if (1..=100000).contains(&n) {
                    episodes = n;
                }
            }
        }
    }
    Some(SrcCard {
        source_id: id.clone(),
        title: title.chars().take(512).collect(),
        cover,
        episodes,
        status: String::new(),
        category_name: "短剧".to_string(),
        tags: Vec::new(),
        score: String::new(),
        views: String::new(),
        vip: None,
    })
}

fn max_page_of(anchors: &[(Tag, String)], page_url: &str, category: &str, search: bool, kw: &str) -> u32 {
    let mut max = 1u32;
    for (tag, _) in anchors {
        let Some(href) = tag.attr("href") else { continue };
        if search {
            // /vod/search/page/<N>/wd/...
            if let Some(route) = parse_route(page_url, href) {
                if route.action == "search" {
                    if let Some(p) = route.params.get("page").and_then(|s| s.parse::<u32>().ok()) {
                        if route.params.get("wd").map(|w| w.as_str()) == Some(kw) || kw.is_empty() {
                            max = max.max(p);
                        }
                    }
                }
            }
        } else if let Some(route) = parse_route(page_url, href) {
            if (route.action == "show" || route.action == "type") && route.params.get("id").map(|s| s.as_str()) == Some(category)
                || (category.is_empty() && route.action == "show")
            {
                if let Some(p) = route.params.get("page").and_then(|s| s.parse::<u32>().ok()) {
                    max = max.max(p);
                }
            }
        }
    }
    max
}

pub async fn catalog(page: u32, category: &str) -> Result<SrcPage, String> {
    let mut url = format!("{SITE}/index.php/vod/show");
    if !category.is_empty() {
        if !numeric_id(category) {
            return Err("黑桃分类无效".to_string());
        }
        url += &format!("/id/{category}");
    }
    if page > 1 {
        url += &format!("/page/{page}");
    }
    url += ".html";
    let (final_url, html) = fetch_page(&url).await?;
    let anchors = scan_anchors(&html);
    let mut seen: HashSet<String> = HashSet::new();
    let mut items: Vec<SrcCard> = Vec::new();
    for (tag, inner) in &anchors {
        if !tag.has_class("thumb") {
            continue;
        }
        if let Some(c) = card_from_anchor(tag, inner, &final_url) {
            if seen.insert(c.source_id.clone()) {
                items.push(c);
            }
        }
        if items.len() >= 500 {
            break;
        }
    }
    let has_more = max_page_of(&anchors, &final_url, category, false, "") > page;
    Ok(SrcPage { items, has_more })
}

pub async fn search(page: u32, query: &str) -> Result<SrcPage, String> {
    let kw = path_escape(query);
    let url = if page > 1 {
        format!("{SITE}/index.php/vod/search/page/{page}/wd/{kw}.html")
    } else {
        format!("{SITE}/index.php/vod/search/wd/{kw}.html")
    };
    let (final_url, html) = fetch_page(&url).await?;
    let anchors = scan_anchors(&html);
    let mut seen: HashSet<String> = HashSet::new();
    let mut items: Vec<SrcCard> = Vec::new();
    for (tag, inner) in &anchors {
        if !tag.has_class("thumb") {
            continue;
        }
        if let Some(c) = card_from_anchor(tag, inner, &final_url) {
            if seen.insert(c.source_id.clone()) {
                items.push(c);
            }
        }
        if items.len() >= 500 {
            break;
        }
    }
    let has_more = max_page_of(&anchors, &final_url, "", true, query) > page;
    Ok(SrcPage { items, has_more })
}

/* ───────────────────────── 详情 ───────────────────────── */

fn ld_json_blocks(html: &str) -> Vec<Value> {
    static LD_RE: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    let re = LD_RE.get_or_init(|| {
        regex::Regex::new(r#"(?is)<script[^>]*type="application/ld\+json"[^>]*>(.*?)</script>"#).unwrap()
    });
    re.captures_iter(html)
        .filter_map(|c| serde_json::from_str::<Value>(&c[1]).ok())
        .collect()
}

fn ld_find_tvseries(blocks: &[Value]) -> Option<Value> {
    fn walk(v: &Value) -> Option<Value> {
        match v {
            Value::Object(_) => {
                if v.get("@type").and_then(|t| t.as_str()).map(|s| s.eq_ignore_ascii_case("TVSeries")).unwrap_or(false) {
                    return Some(v.clone());
                }
                v.as_object().unwrap().values().find_map(walk)
            }
            Value::Array(a) => a.iter().find_map(walk),
            _ => None,
        }
    }
    blocks.iter().find_map(walk)
}

fn ld_image(v: &Value) -> Option<String> {
    match v {
        Value::String(s) if !s.is_empty() => Some(s.clone()),
        Value::Array(a) => a.iter().find_map(ld_image),
        Value::Object(_) => ["url", "contentUrl", "thumbnailUrl"]
            .iter()
            .find_map(|k| v.get(*k).and_then(ld_image)),
        _ => None,
    }
}

pub async fn detail(source_id: &str) -> Result<SrcDetail, String> {
    if !numeric_id(source_id) {
        return Err("黑桃剧集 ID 无效".to_string());
    }
    let url = format!("{SITE}/index.php/vod/detail/id/{source_id}.html");
    let (final_url, html) = fetch_page(&url).await?;
    let blocks = ld_json_blocks(&html);
    let series = ld_find_tvseries(&blocks);

    let mut title = series
        .as_ref()
        .and_then(|s| s.get("name"))
        .and_then(|n| n.as_str())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_default();
    if title.is_empty() {
        if let Some((_, inner)) = find_by_class(&html, "title") {
            title = text_of(&inner);
        }
    }
    if title.is_empty() {
        return Err("黑桃详情解析失败".to_string());
    }
    let mut cover = series
        .as_ref()
        .and_then(|s| s.get("image"))
        .and_then(ld_image)
        .and_then(|s| resolve_url(&final_url, &s))
        .unwrap_or_default();
    if cover.is_empty() {
        if let Some((_, inner)) = find_by_class(&html, "albumDetailImg") {
            if let Some(img) = first_img(&inner) {
                if let Some(src) = img.attr("src") {
                    cover = resolve_url(&final_url, src).unwrap_or_default();
                }
            }
        }
    }
    if cover.starts_with("http://") {
        cover = format!("https://{}", &cover[7..]);
    }
    let desc = series
        .as_ref()
        .and_then(|s| s.get("description"))
        .and_then(|d| d.as_str())
        .unwrap_or("")
        .chars()
        .take(12000)
        .collect::<String>();

    // 分类名：<li> 中「分类：」前缀
    let mut category_name = "短剧".to_string();
    {
        let lower = html.to_lowercase();
        let mut idx = 0;
        while let Some(pos) = lower[idx..].find("<li") {
            let start = idx + pos;
            if let Some((tag, _)) = parse_open_tag(&html, start) {
                let close = find_close(&html, &tag);
                let text = text_of(&html[tag.inner_start..close]);
                if let Some(rest) = text.strip_prefix("分类：").or_else(|| text.strip_prefix("分类:")) {
                    let name = rest.trim().to_string();
                    if !name.is_empty() {
                        category_name = name;
                    }
                    break;
                }
                idx = close.max(start + 1);
            } else {
                idx = start + 3;
            }
        }
    }
    let mut tags: Vec<String> = Vec::new();
    if let Some((_, inner)) = find_by_class(&html, "detail-tags") {
        for (_, a_inner) in scan_anchors(&inner) {
            let t = text_of(&a_inner);
            if !t.is_empty() && t.chars().count() <= 48 && !tags.contains(&t) {
                tags.push(t);
            }
            if tags.len() >= 32 {
                break;
            }
        }
    }

    // 分集：全页 play 链接按 sid 分组，只留最大组（并列取 sid 小）
    let anchors = scan_anchors(&html);
    let mut groups: HashMap<i64, Vec<(i64, String)>> = HashMap::new();
    for (tag, inner) in &anchors {
        let Some(href) = tag.attr("href") else { continue };
        let Some(route) = parse_route(&final_url, href) else { continue };
        if route.action != "play" {
            continue;
        }
        if route.params.get("id").map(|s| s.as_str()) != Some(source_id) {
            continue;
        }
        let (Some(sid), Some(nid)) = (
            route.params.get("sid").and_then(|s| s.parse::<i64>().ok()),
            route.params.get("nid").and_then(|s| s.parse::<i64>().ok()),
        ) else {
            continue;
        };
        let entry = groups.entry(sid).or_default();
        if !entry.iter().any(|(n, _)| *n == nid) {
            entry.push((nid, text_of(inner)));
        }
    }
    let mut best: Option<(i64, Vec<(i64, String)>)> = None;
    for (sid, eps) in groups {
        let better = match &best {
            None => true,
            Some((bsid, beps)) => eps.len() > beps.len() || (eps.len() == beps.len() && sid < *bsid),
        };
        if better {
            best = Some((sid, eps));
        }
    }
    let (sid, mut eps) = best.ok_or("黑桃详情未找到分集")?;
    eps.sort_by_key(|(nid, _)| *nid);
    let episodes: Vec<SrcEpisode> = eps
        .iter()
        .map(|(nid, text)| SrcEpisode {
            key: format!("{sid}:{nid}"),
            ep: *nid,
            title: if text.is_empty() || text == "立即播放" {
                format!("第 {nid} 集")
            } else {
                text.chars().take(128).collect()
            },
            vip: false,
        })
        .collect();

    Ok(SrcDetail {
        card: SrcCard {
            source_id: source_id.to_string(),
            title: title.chars().take(512).collect(),
            cover,
            episodes: episodes.len() as i64,
            status: String::new(),
            category_name,
            tags,
            score: String::new(),
            views: String::new(),
            vip: None,
        },
        desc,
        episodes,
    })
}

/* ───────────────────────── 播放 ───────────────────────── */

/// 严格 percent-decode（% 后必须跟两位 hex；+ 保持字面，与 decodeURIComponent 一致）。
fn strict_percent_decode(s: &str) -> Result<String, String> {
    let bytes = s.as_bytes();
    let mut out: Vec<u8> = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            if i + 2 >= bytes.len() {
                return Err("地址解码失败".to_string());
            }
            let h = std::str::from_utf8(&bytes[i + 1..i + 3]).map_err(|_| "地址解码失败".to_string())?;
            let b = u8::from_str_radix(h, 16).map_err(|_| "地址解码失败".to_string())?;
            out.push(b);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).map_err(|_| "地址解码失败".to_string())
}

/// 从 player_aaaa 后第一个 { 起做括号配平截取（感知字符串与转义）。
fn extract_player_config(html: &str) -> Result<Value, String> {
    let pos = html.find("player_aaaa").ok_or("黑桃播放页解析失败")?;
    let rest = &html[pos..];
    let start = rest.find('{').ok_or("黑桃播放页解析失败")?;
    let bytes = rest.as_bytes();
    let mut depth = 0i32;
    let mut in_str = false;
    let mut esc = false;
    let mut i = start;
    while i < bytes.len() {
        let c = bytes[i] as char;
        if in_str {
            if esc {
                esc = false;
            } else if c == '\\' {
                esc = true;
            } else if c == '"' {
                in_str = false;
            }
        } else {
            match c {
                '"' => in_str = true,
                '{' => depth += 1,
                '}' => {
                    depth -= 1;
                    if depth == 0 {
                        let text = &rest[start..=i];
                        return serde_json::from_str::<Value>(text)
                            .map_err(|_| "黑桃播放页解析失败".to_string());
                    }
                }
                _ => {}
            }
        }
        i += 1;
    }
    Err("黑桃播放页解析失败".to_string())
}

pub async fn play(source_id: &str, ep_key: &str) -> Result<SrcMedia, String> {
    if !numeric_id(source_id) {
        return Err("黑桃剧集 ID 无效".to_string());
    }
    let (sid_s, nid_s) = ep_key.split_once(':').ok_or("黑桃分集参数无效")?;
    let (Ok(_sid), Ok(_nid)) = (sid_s.parse::<i64>(), nid_s.parse::<i64>()) else {
        return Err("黑桃分集参数无效".to_string());
    };
    let player_url = format!("{SITE}/index.php/vod/player/id/{source_id}/nid/{nid_s}/sid/{sid_s}.html");
    let play_url = format!("{SITE}/index.php/vod/play/id/{source_id}/sid/{sid_s}/nid/{nid_s}.html");
    let resp = request(
        "GET",
        &player_url,
        UA,
        Some(&play_url),
        &[("Accept", "text/html,*/*"), ("Cookie", AGE_COOKIE)],
        None,
    )
    .await?;
    if !(200..300).contains(&resp.status) {
        return Err(format!("黑桃播放页返回失败: HTTP {}", resp.status));
    }
    let html = resp.text();
    let cfg = extract_player_config(&html)?;
    let raw_url = cfg.get("url").and_then(|u| u.as_str()).unwrap_or("").to_string();
    if raw_url.is_empty() {
        return Err("黑桃该集暂无可用播放地址".to_string());
    }
    let encrypt = cfg.get("encrypt").and_then(|e| e.as_i64()).unwrap_or(0);
    let decoded = match encrypt {
        0 => raw_url,
        1 => strict_percent_decode(&raw_url)?,
        2 => {
            let bytes = base64::engine::general_purpose::STANDARD
                .decode(raw_url.trim())
                .map_err(|_| "黑桃播放地址解码失败".to_string())?;
            let s = String::from_utf8(bytes).map_err(|_| "黑桃播放地址解码失败".to_string())?;
            strict_percent_decode(&s)?
        }
        _ => return Err("黑桃播放地址加密方式暂不支持".to_string()),
    };
    let mut url = resolve_url(&player_url, &decoded).ok_or("黑桃播放地址无效")?;
    if url.starts_with("http://") {
        url = format!("https://{}", &url[7..]);
    }
    let parsed = url::Url::parse(&url).map_err(|_| "黑桃播放地址无效".to_string())?;
    if parsed.host_str().is_none() || parsed.username() != "" || parsed.password().is_some() {
        return Err("黑桃播放地址无效".to_string());
    }
    Ok(SrcMedia {
        url,
        referer: format!("{SITE}/"),
        user_agent: UA.to_string(),
        cookie: String::new(),
        hls_key: None,
        expires_ms: 0,
        play_url: String::new(),
    })
}
