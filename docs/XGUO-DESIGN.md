# X果Enhance 多源架构设计

基线：HGhub v1.2.0-enhanced.14（黄果单源全功能）。目标：在不影响 HGhub 原项目的前提下，
于本独立项目中以 Rust 原生 Provider 形式接入 5 个源：剧果 huangju、禁果 jinguoduanju、
野果 yeguo、黑桃 heitao、黄豆 huangdou。各源协议规格见 docs/specs/。

## 1. 源注册表与统一接口（Rust）

新增 `src-tauri/src/sources/` 模块：

```rust
pub struct SourceMeta { pub id: &'static str, pub name: &'static str, pub adult: bool }

#[async_trait]
pub trait Provider: Send + Sync {
    fn meta(&self) -> SourceMeta;
    async fn categories(&self, cx: &Cx) -> Result<Vec<Category>, String>;
    async fn catalog(&self, cx: &Cx, page: u32, category: &str) -> Result<Page, String>;
    async fn search(&self, cx: &Cx, page: u32, query: &str) -> Result<Page, String>;
    async fn detail(&self, cx: &Cx, source_id: &str) -> Result<Detail, String>;
    async fn play(&self, cx: &Cx, source_id: &str, ep_key: &str) -> Result<Media, String>;
}
```

统一数据形状（serde JSON，前端共用一套类型）：
- Category { id: String, name: String }
- Card { source_id: String, title, cover, episodes: i64, status: String, category_name, tags, score, views, heat, vip: Option<bool> }
- Page { items: Vec<Card>, has_more: bool }
- Episode { key: String, ep: i64, title: String, vip: bool }（key 为源内分集标识：剧果/禁果=分集 id、野果=分集 id、黄豆=集序号 seq、黑桃="sid:nid"）
- Detail { card: Card, desc: String, episodes: Vec<Episode> }
- Media { url: String, referer: String, user_agent: String, cookie: String, hls_key: Option<String /*hex*/>, expires_ms: i64 }
  —— Media 同时喂播放器（经本地媒体代理带头）与下载器（同头下载 + 可选固定 key 解密）。

黄果不套此 trait：保留现有 api.rs 全套命令与页面（首页板块、账号、收藏同步、.14 自动重登）。
新 5 源一律走通用命令：src_list / src_categories / src_catalog / src_search / src_detail / src_play。

## 2. 身份与数据命名空间

- 全局剧目标识 = `"<source>:<source_id>"`（收藏、历史、下载、Feed 路由统一用它）。
- 黄果沿用其数字 id 体系（内部等价 source="huangguo"），现有本地数据不迁移、不破坏。
- 新 5 源的本地收藏/历史/下载记录从一开始就按全局标识存（localStorage/Rust 本地存储各一份镜像，沿用现有 store 模式）。
- 下载任务扩展 source 字段：下载目录 `<下载目录>/<源名>/<作品名>/…`，避免跨源同名撞车；黄果保持原目录口径不变。

## 3. 前端

- 左侧栏/顶栏新增「站点」切换（黄果 + 5 源）。切到黄果 = 现有全部页面原样；切到其他源：
  - 首页 → 通用目录页：分类 chips（该源 categories）+ 宫格 + 分页加载；黄豆无分类（categories 返回 incomplete）→ 直接走榜单/默认流（见黄豆规格：以 rankings 五榜单作分类替代，UI 上呈现为榜单 chips）。
  - 搜索 → 当前源内搜索（黄豆无 search 能力 → 用 /drama/list 的 keywords 参数实现等价搜索）。
  - 详情/播放 → 复用现有 Feed 播放页与选集组件，数据源换成 src_detail/src_play。
  - 「我的」：收藏（本地）、历史、下载跨源统一展示，卡片带源名徽标；黄果收藏仍与网站同步，其余源纯本地。
- 登录入口仅黄果源显示（其余 5 源无账号体系；剧果/禁果的匿名 token 由 Rust 内部管理，不暴露 UI）。

## 4. 播放与下载管线复用

- 播放：src_play 返回 Media → Rust 媒体代理登记一个播放令牌（token → url+headers+key），
  前端拿 `${LOCAL}/play?t=<token>` 喂现有 VideoSurface（hls.js 不变）。分片请求由代理带
  Referer/UA/Cookie 转发；HLS 标准 AES-128 沿用现有解密钥路径；Media.hls_key 非空（黄豆）
  时代理/下载器用固定 key 解密（新增 override 分支）。
- 剧果 CloudFront Cookie 有 expires_ms：令牌登记时记录过期，过期后前端重新调 src_play 刷新
  （播放中途过期由播放器报错后自动重取一次，与现有地址过期刷新逻辑同构）。
- 下载：enqueue 参数从 (video_id, ep) 扩为 (source, source_id, ep_key, 标题信息)；
  download.rs 的取址步骤改为按 source 分发：huangguo 走现有 playback，其余走 Provider::play。
  顺序队列、.part 续传、转 MP4 全部复用。

## 5. 各源实现要点（细节见 specs/）

| 源 | 形态 | 关键实现 | 难度 |
|---|---|---|---|
| 剧果 | JSON API + 访客 token | 设备 UUID 持久化、401/403 重授权一次；/play/ 响应 Set-Cookie 三件套逐行解析（勿用 reqwest 默认 cookie 合并）；自定义 path/query 转义 | 中低 |
| 禁果 | JSON API + 设备 token | 三线钉住故障转移；全量拉取 + 10 分钟整表缓存 + 本地分页 24；goUnquote 逐字复刻 | 低中 |
| 黑桃 | 苹果 CMS HTML 抓取 | 需 HTML 解析（scraper）+ DOM 工具 + 自研路由解析器；player_aaaa 括号配平提取 + encrypt 0/1/2 解码；**prepareWebMedia 等价物未知，须先实测播放页最终流形态再定实现** | 中高 |
| 黄豆 | 二进制加密 API | HMAC-SHA256 派生请求 key（key=ASCII 字面量、msg=UUID hex 解码）、gzip+pad+AES-256-CBC、sign 头、响应先试明文再解密、**数字全转字符串的 decodeJson 等价变换**、6 域名轮换与权限错误码不轮换、试看拦截、hls_key 固定密钥 | 中高 |
| 野果 | Nuxt 配置发现 + 加密响应 | 中转站域名发现（含 Base64 与词表+后缀组合）、__NUXT_DATA__ 下标式解析、/_nuxt/ chunk 正则抠 baseURL 与 key/iv/sign_key、验签 md5(hex(sha256(字段串+signKey)))、AES-CBC 解密、access 缓存 1 小时 + 失败重发现重试一次 | 高 |

五源共同点：id 全程字符串（18 位大整数禁走 f64）；校验风格普遍「宁可报错不降级」，
移植时默认保留，个别明显会因站点数据噪声整源不可用的（如禁果分集重复整单报错）保留原样，
先实测再决定是否放宽并记录。

## 6. 移植与验收顺序

1. 框架先行：sources/ trait + 注册表 + 通用命令 + 前端切源与通用目录/搜索页 + 播放令牌 + 下载分发（以黄果回归验证不破坏现有功能）。
2. 剧果（JSON 形态最规整）→ 实测：分类/目录/搜索/详情/播放（含 Cookie 链路）/下载一集。
3. 禁果 → 实测同上（重点：全量缓存分页、goUnquote 地址、allowance 拦截）。
4. 黄豆 → 实测：加密通道四接口、榜单作分类、hls_key 解密播放、试看拦截。
5. 野果 → 实测：冷启动配置发现全链路（域名发现→chunk 抠配置→验签解密）、目录/详情/播放。
6. 黑桃 → 先探播放页最终流形态（prepareWebMedia 等价物），再实现抓取全链。
每源实测在沙盒进行（五源均无 IP 绑定型鉴权：剧果/禁果为匿名 token、黄豆/野果无 token、黑桃无鉴权；若个别源实测出现 IP 相关异常再转 InstaBox 复核）。

## 7. 独立发布线

- 版本线：1.0.0 起，tag 形如 v1.0.0-xg.1（与 HGhub 的 enhanced.N 区分）。
- Android 签名：本项目专用新 keystore（与 HGhub 分开保管），首版起固定。
- GitHub 仓库：待用户确认仓库名（建议 JJrexWang/XGuoEnhance）后新建并推送；在此之前仅本地 git。
- 与 HGhub 的关系：单向基线导入（.14），此后互不合并；HGhub 继续其 .15+ 迭代不受影响。

## 8. 实施状态（2026-12-01）
- 框架已落地：sources/（common/huangju/mod）+ 媒体代理 /xpl、/xsg、/xkey（令牌登记带头转发、固定 key 注入）+ 前端站点切换（分类 tab 顶部）与通用目录页 SrcBrowse、通用观看页 SrcWatch。
- 剧果 Provider 已实现并通过协议级实测（沙盒 Python 同构验证：访客 token 201、分类、目录 total=4882、详情分集、/play/ 返回 master.m3u8 且 Set-Cookie 三件套齐全、无 Cookie 拉主列表 403、带 Cookie 200 且变体列表可拉）。封面为开放直链（无 Referer 亦 200），走现有 /img 管线。
- 待真机/桌面端运行验证：App 内实际播放（hls.js 经 /xpl 拉流）、封面显示。
- 其余四源在注册表中占位（命令返回「正在移植中」），按第 6 节顺序逐个接入。
- 禁果 Provider 已实现并实测（2026-12-01，InstaBox 出口跑全链——沙盒出口代理会截断其 225KB 全量列表响应）：设备授权 200、导航/筛选分类、HOME_FEED 全量 584 条与 heat 1337 条、详情 {drama, description, episodes} 结构与规格一致、播放 allowance.allowed=true 且 m3u8 为标准 VOD 列表（无 key、带不带 Referer 均 200）。goUnquote 已逐字复刻（本次样本地址干净未触发）。
- 黄豆 Provider 已实现并实测（2026-12-01）：加密通道在沙盒同构验证全通——HMAC-SHA256(ASCII 字面量 key) 派生请求 key、gzip+pad+AES-256-CBC 请求体、Dart| 签名头；/drama/list 30 条（响应为密文、解密后 status=y）、detail（episodes/vip_episodes/pay_type 结构与规格一致）、rank 20 条。播放实测：付费剧（pay_type=money）只回 is_preview+preview.mp4 线路，试看拦截正确触发；免费剧回带签名的 m3u8 + hls_key（32 位 hex），且其播放列表自带 EXT-X-KEY 行（IV=0），hls.js 经 /xsg 取 key 即可直解，hls_key 仅作列表无 key 行时的注入兜底。分类以五榜单+最新代呈现。
- 野果 Provider 已实现并实测（2026-12-01）：发现链在真实站点跑通——主站 attract.vgbyziuz.cc 已跳转新后缀域名 attract.qpvqrlnn.cc（不在模块后缀表内，落点按响应最终 URL 为准）；__NUXT_DATA__ 无 apiBaseURL（方法 A 落空），方法 B 在 chunk CnB5APlu.js 命中同源形式 `${origin}/api.php`；加密配置在 chunk BIgYouz_.js（version v0/mode CBC/padding Pkcs7、key/iv/sign_key 均为无下划线串走 UTF-8 字节，key 16B 即 AES-128；该 chunk 另含 media_key/media_iv，与黄果封面密钥相同，属同运营方基础设施）。验签 md5(hex(sha256(拼接‖signKey))) 与 data 解密在 contentOptions/exploreList/detail/play 四接口全部通过（Python 同构验证），play 返回带 auth_key 的 m3u8。MD5 为手写实现（已过 RFC 1321 全部测试向量）。分类为五维筛选（主题/设定/背景/时间/推荐）扁平呈现。
- 黑桃 Provider 已实现并实测（2026-12-01）：纯 HTML 抓取（定制轻量扫描器，未引 scraper——依赖缓存无此 crate）。首页 type 分类、show/search 的 thumb 卡片与分页链接、详情 JSON-LD/分类：/detail-tags、多线路只取最大 sid 组均按规格落地。最大未知项已实测解开：/vod/player/ 页（须带年龄确认 Cookie）含 player_aaaa（encrypt=0），解出地址即标准 m3u8（自带相对 key.key 的 EXT-X-KEY 行），prepareWebMedia 等价物就是原样使用、走既有 /xpl 管线。注意：详情页 JSON-LD 首块是 BreadcrumbList，TVSeries 块不保证存在，标题走 class=title 兜底。
- 至此五源 Provider 全部完成（剧果/禁果/黄豆/野果/黑桃），均通过协议级实测与 cargo check。剩余：新源本地收藏/历史/下载分发未做；独立发布线（GitHub 仓库名待用户确认、独立 Android 签名未生成、图标未换）。
