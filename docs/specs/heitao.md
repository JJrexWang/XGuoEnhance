# 黑桃（heitao）移植规格

来源：guoapp-modules/heitao main.js v1.0.1（21,856 字节）精读 + manifest（能力仅 search）。

## 站点
- baseUrl 写死 `https://heitaodj.com`，无域名轮换（manifest 另声明 www.heitaodj.com，代码未用）。
- UA 写死：`Mozilla/5.0 (Linux; Android 13; Pixel 7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/126.0.0.0 Mobile Safari/537.36`。
- 年龄确认 Cookie `heitao_age_confirmed=1` **只在 resolveMedia 拉播放页时带**，目录/详情不带。
- 站点为苹果 CMS 式 SSR HTML：全部 `/index.php/vod/...`，无 JSON API。频道名「黑桃」。

## 请求层
- 仅 host.fetchText({url, referer, userAgent, cookie?}) → {body, url（落地页 URL）}。fetchPage 固定 referer=站点根、无 cookie。
- 无签名/加密/token/登录态；参数明文拼 URL 路径。
- pathEscape：encodeURIComponent 后把 !'()* 补编码、反解 $ & + , : ; = @ 为字面。自写严格 percentDecode（非法 % 检测、UTF-8 拼装，query 解析时 + 当空格）。

## categories
- 动态抓首页 HTML：遍历全部 <a>，自研路由解析器 routeParameters 解析 href，只收 action=type。
- validCategory：空串（全部）或长度 ≤6 且匹配 `^[1-9][0-9]{0,17}$`；名称取链接文本非空 ≤48 字符；按 id 去重；上限 32 个；一个都没有抛错，不回退写死。

## catalog / search（HTML 抓取）
- 路径：第 1 页目录 `/index.php/vod/show.html`、分类 `/index.php/vod/show/id/<id>.html`，第 N 页加 `/page/<N>` 段（分类在 id 后）；搜索 `/index.php/vod/search/wd/<kw>.html`，第 N 页 `/index.php/vod/search/page/<N>/wd/<kw>.html`。
- 页面 >4MiB 抛错。经 host.parseHtml 建树。卡片=所有带 class `thumb` 的 <a>：
  - href 须被路由解析器解析为 action=detail 且带合法数字 id（路由规则：剥 /index.php 前缀与 .html 后缀，路径须 vod/<action>/<k>/<v>... 成对，action 只认 type/show/search/play/detail，须同源）；同 id 去重；单页上限 500。
  - 标题：卡片 title 属性 → 内部 img alt → 卡片纯文本，皆空丢弃，截 512。
  - 封面：内部 img 按 src→data-src→data-original 取首个可解析值，resolveUrl 以页面 URL 为基准绝对化、强制 http→https，须 http(s) 有 hostname 无 userInfo。明文无加密。
  - 集数：卡片内 class `label` 文本作 remark/badge（截 64）；恰匹配 `^(\d+)集$` 且 1–100000 时填 episodeCount/totalEpisode。
  - 播放量/评分/年份/演员未提取。categoryName 写死「短剧」。
- hasMore：扫描整页 <a> href 反推总页数（目录取同分类 show/type 链接最大 page；搜索用正则 `/\/vod\/search\/page\/(\d+)\/wd\//i` 取最大），hasMore=最大页码>当前页。

## detail
- `GET /index.php/vod/detail/id/<sourceId>.html`（数字 id）。
- 剧名：优先 <script ld+json> 中 @type=TVSeries（不分大小写）的 name；否则 class `title` 元素文本；再无抛错。封面：JSON-LD image（字符串/数组/对象 url→contentUrl→thumbnailUrl 递归取首个有效）→ 否则 class `albumDetailImg` 内 img src。简介：JSON-LD description 截 12000。分类名：遍历 <li> 找「分类：」前缀取后缀，无则「短剧」。标签：class `detail-tags` 内 <a> 文本，去重、每条 ≤48、上限 32。
- 分集：扫描全页 <a>，href 匹配 `/\/index\.php\/vod\/play\/id\/(\d+)\/sid\/(\d+)\/nid\/(\d+)\.html/i` 且 id=当前剧；按 sid 分组、sid:nid 去重；**只保留集数最多的一组线路（并列取 sid 小）**，其余丢弃。每集 currentEpisode=nid；标题取链接文本、空则「第 <nid> 集」截 128；chapter id=chapterId(sourceId,"<sid>:<nid>")；占位 videoUrl=`heitao-player://<sid>:<nid>`；pageUrl=`/index.php/vod/player/id/<id>/nid/<nid>/sid/<sid>.html`（注意 nid 在前、与 play 路由顺序相反）；按 nid 升序。一集没有抛错。
- **无完结/更新状态字段**，totalEpisode=实际抓到的分集数。

## resolveMedia
1. 反解 sourceId（数字）与 sid:nid（chapter 前缀剥离；失败回退到从 pageUrl 正则提 nid/sid；再失败抛错）。
2. playerUrl=`/index.php/vod/player/id/<id>/nid/<nid>/sid/<sid>.html`，playUrl（作 referer）=`/index.php/vod/play/id/<id>/sid/<sid>/nid/<nid>.html`。
3. fetchText(playerUrl, referer=playUrl, cookie=ageCookie)。
4. 在 HTML 中找 `player_aaaa`，从其后第一个 { 起手写括号配平扫描（感知字符串与转义）截出 JSON，parse 得配置。
5. 按 encrypt 解码 url：0=原样；1=严格 percent-decode；2=base64 解码→UTF-8→再 percent-decode；其他抛错「加密方式暂不支持」。url 空抛错。
6. 以 playerUrl 为基准 resolveUrl 归一、强制 https、合法性校验。
7. `return host.prepareWebMedia({url, referer: 站点根}, "黑桃")`——最终流由宿主二次提取，**模块内无答案（本源最大未知项）**。无 AES key 接口、无多清晰度、无额外 header。

## host 函数（11）
fetchText、parseHtml、parseUrl、resolveUrl、utf8Encode/Decode、base64Decode、dramaId、chapterId、source、prepareWebMedia。

## 难点
- 纯 HTML 抓取：Rust 需 HTML 解析（scraper/html5ever 类）+ 等价 DOM 工具（按 class 找元素/取文本/取属性）+ 自研路由解析器逐条对齐——模块近一半代码是这套工具。
- 与模板强耦合：thumb/label/albumDetailImg/detail-tags/title、「分类：」文案、「N集」文案、player_aaaa 变量名，改版即失效。
- 播放两段式：模块只给网页地址，prepareWebMedia 的等价实现须实测站点播放页后自行补齐（先实测再移植）。
- 多线路只取最大一组是明确产品行为，保留。
- 无账号/登录/收藏任何逻辑。
