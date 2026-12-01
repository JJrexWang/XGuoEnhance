# 野果（yeguo）移植规格

来源：guoapp-modules/yeguo main.js v1.0.1（34,087 字节）精读。五源中配置发现最易碎。

## 站点与域名
- 主站 baseUrl `https://attract.vgbyziuz.cc`；中转站 transitUrl `https://ygdj15.com`（仅用于发现新域名）；备用站 backupSites：as.vgbyziuz.cc、anyway.vgbyziuz.cc、analyze.buxefaex.cc。
- aliases：yeguo、ygdj7.com、www.ygdj7.com、ygdj15.com、www.ygdj15.com、analyze.buxefaex.cc、attract.vgbyziuz.cc、delta.ygrwdsgt.cc、yeguodj.com、www.yeguodj.com。活跃后缀 activeSuffixes：.buxefaex.cc、.fzchosdi.cc、.lwblvxvy.cc、.vgbyziuz.cc。
- validSite：http/https、无 userinfo/query/fragment、路径为空（去尾 / 后）、hostname 在 aliases 内或以任一 activeSuffix 结尾 → 规范化 scheme://host。activeSite：hostname==analyze.buxefaex.cc 或以 activeSuffix 结尾。
- 发现顺序：baseUrl → backupSites（先 validSite+activeSite 过滤去重）逐个试；第一个失败后插入中转站发现结果再继续；全失败抛「野果线路暂不可用」。
- 中转站发现：GET https://ygdj15.com/（noCache），候选三路合并：①正文（含 Base64 解码文本）中字面 URL 正则 https?://host/ 且 hostname 以 activeSuffix 结尾；②正则 `+\s*["']\.([a-z0-9-]+(\.[a-z0-9-]+)+)["']`（不分大小写）提取后缀与种子词拼 https://<词>.<后缀>；③种子词=正文 `words = "...".split(",")` 词表（>20000 只用 analyze），优先 analyze/ability/abandon（在词表中或词表为空时加入），上限 4 个，每词须 `^[a-z0-9][a-z0-9-]{0,62}$`。Base64 补充：正文中 Base64.decode("...") 长串（≥128 字符、最多 4 处）解码拼入待扫描文本。
- UA 写死：`Mozilla/5.0 (iPhone; CPU iPhone OS 18_7 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/26.6 Mobile/15E148 Safari/604.1`。

## 接口配置发现（前置核心难点）
配置 access={base(API 基址), key, iv, signKey, site, identifier}，整体 JSON 缓存 cacheSet("access", TTL 60 分钟)，发现过程 exclusive 互斥。identifier=hex(randomBytes(16))，每次重新发现新生成。

在某站点 discoverConfigurationAt 三步：
1. 拉首页 fetchText(site+"/", referer 同)，正文 >4MiB 报错；parseHtml 解析；实际落点以响应 url 为准。
2. 找 API 基址（先 A 后 B）：
   - A. Nuxt 数据：找 id="__NUXT_DATA__" 的 script，文本 JSON.parse 须为数组（≤100000）；找含 apiBaseURL 键的对象，其值是数组下标（整数索引），下标处元素须为字符串 → 候选基址。
   - B. 脚本正则：找第一个 type="module" 且 src 同源 `/_nuxt/*.js` 的脚本为入口，下载正文；正则 `baseURL:([A-Za-z_$][\w$]*)\([…]*\)` 找调用点（≤16 处），再找该函数定义：字面量形式 `fn=()=> "https://…"`（无参箭头直返 URL 字面量 ≤512 字符）；同源形式 `fn(…)=>{ … origin:X … \`${X}/api.php\` }`（两捕获变量名须相同）→ 基址=站点 origin + /api.php。
   - validApiBase：http/https、无 userinfo/query/fragment、去尾 /。
3. 找加密配置：遍历入口脚本 ES import（正则 `import {…} from "…"`，≤64 条；先处理含逗号的行；只跟进同源 /_nuxt/*.js、≤20 个文件、去重；单 import 语句 >2400 字符跳过），逐 chunk 同时试 B 找基址与提公开字段。字段正则 `\b(version|mode|padding|key|iv|sign_key)\s*:\s*(?:fn\(\s*)?["'`](…)["'`]`（值 1–512 字符，≤32 处）。**合格条件：version==="v0"、mode==="CBC"、padding==="Pkcs7" 三者全对**；key/iv/sign_key 字节解码：字符串含 _ 时按 _ 切分为十进制字节串（每段 0–255），否则取 UTF-8 字节；key 长 ∈{16,24,32}，iv=16，signKey 1–128 字节。内部以 hex 保存。
   - 找不到加密配置抛「野果接口配置已变化，暂时无法解码」；基址找不到抛「野果页面未提供有效的接口入口」。

## API 调用
- 公共参数（每次都带，可被业务参数覆盖）：bundleId=com.pwa.mater、version=1.3.2、oauth_type=web、language=zh、via=pwa、oauth_id=<identifier>、trace_id=<identifier>、token=""（恒空）。
- 仅 /api/home/contentOptions 用 GET（参数拼 query）；其余全 POST，Content-Type: application/x-www-form-urlencoded，body 表单编码。
- encodeQuery：键字典序；encodeURIComponent 后把 !'()* 转 %XX、%20 换 +；键值同处理。
- 头：UA 写死值、Accept: application/json, text/plain, */*、Origin=<站点 origin>、Referer=<站点>/。host.fetch 选项 limit 8MiB、timeoutMs 30000、direct: true、followRedirects: true。
- 响应解码 decodeResponse：
  1. body 经 preserveIntegers 后 JSON.parse 须为对象（信封）。
  2. 信封含 sign 且非空 → 验签：取信封除 sign、_ver、值为 null 外所有字段，按字段名字典序拼 name=value（字符串原样、数字/布尔转字符串、其他类型判失败；**data 字段值先把空格替换为 +**），以 & 连接；签名字节=utf8(拼接文本) 后追加 signKey 原始字节；**签名 = hex( md5( hex( sha256(签名字节) ) 的字节 ) )**（md5 输入是 sha256 的 hex 字符串字节）；与 sign 小写比较，不等解码失败。
  3. envelope.data 是字符串：空格换 + 后 Base64 解码，长度须为 16 倍数且 >0；key/iv 做 AES-CBC 解密，手工校验去 PKCS7（尾字节 1–16 且填充全等），UTF-8 后 JSON.parse 为对象。data 非字符串则信封本身即 payload。
- 业务校验：payload.status 须 "1"；"-1" 抛「野果当前内容需要站源授权」；其他抛错带 payload.msg（清洗截断 180 字）。payload.data 须为对象，最终返回 data。
- 重试：解码失败时若缓存 access 与本次一致则清缓存、重新发现、重试，**共 2 次**；仍失败抛「野果接口响应校验或解码失败」。
- 无登录 token、无 Cookie 处理代码。

## categories
- GET /api/home/contentOptions → data.video_filter（须对象）。维度固定顺序：theme、setting、background、time、recommend（维度名不展示）。
- 每维度 list 为 {value, name} 数组（单维度 >300 报错）；跳过 value==="0"；分类 id=`<维度>:<value>`，value 须正整数 `^[1-9][0-9]{0,17}$`；name 非空 ≤48；跨维度去重，重复/非法直接抛错；总数 0 抛错。
- validCategory 校验 `<维度>:<正整数>` 且维度在 5 个之内。注意：这是筛选维度组合，与 HGhub 频道分类模型不完全对齐，UI 需适配。

## catalog / search
共用 fetchCatalogPage：
| | catalogPage | search |
|---|---|---|
| 路径 | POST /api/theater/exploreList | POST /api/search/result |
| 参数 | page、limit="20"，有分类加一个参数：分类 id 冒号前为参数名、冒号后为值（如 theme=3） | page、limit="20"、keyword、tab="video" |

入参：page ∈[1,1000000]；query ≤1024B；category 须过 validCategory。
- 返回 data.list 行数组（>500 报错）；分页多键兼容：页码取 page/page_num/pageNum/current_page/currentPage（存在且合法须等于请求页否则抛错）；每页数取 limit/page_size/pageSize/per_page/perPage（非法或小于行数以行数兜底）；总数取 total/total_count/totalCount。hasMore 优先级：①data.has_more 存在以它为准（须可解析布尔否则抛错）；②总数有效 page<ceil(total/limit)；③rows.length>=limit。hasMore 真但 0 行抛错；同页重复剧 id 抛错。
- 行映射 dramaFromRow：id=video_id 或 id（正整数 ≤18 位，非法整行抛错）；title 必填截 512；cover 经 coverAddress（字符串/数组取首个/对象 url→contentUrl→thumbnailUrl，以站点根为基准 resolveUrl 绝对化，须合法 http(s) 无 userInfo；**无加密处理**）；episodeCount=episode_count、episodes、total_serial 三者最大值（0–100000）；views=play_count 或 play_count_text 经 normalizeViews（含「次播放」原样；含 w/万 追加「次播放」；纯数字 >0 拼「N次播放」；其他原样）；onlineDate=published_at 或 created_at（ISO 先 +8 取日期，否则提取首个合法 YYYY-M-D 并校验真实日期）；desc=description 截 12000；tags 字符串数组 ≤32、每条 ≤48、去重；releaseStatus：serialize_status "1"→ongoing、"2"→finished、其他不设；vip=is_vip 可解析布尔时才设；categoryName 写死「短剧」；channelName「野果」。

## detail
- POST /api/playlet/detail，参数 video_id=<id>、id=<id>、episode_id="0"、related_limit="0"。返回行经 dramaFromRow 并校验 sourceId 与请求一致。
- 分集：episodes 数组（>10000 抛错）：is_adv 为真跳过；分集 id 正整数、集号取 sort（整数 ≥1），id 与集号全局不重复，非法/重复整单抛错；chapter id=chapterId(sourceId, 分集id)；标题取分集 title、空则「第 N 集」（带空格）截 256；占位 videoUrl=`yeguo-play://<分集id>`；pageUrl=site+"/drama/video/"+sourceId+"/"，集号 >1 追加 "ep-<集号>/"；referer=site+"/"；按集号升序。

## resolveMedia
1. 校验：dramaId 剥前缀得 sourceId（正整数）；chapter.id 剥 chapterId 前缀得分集 id（正整数）。
2. POST /api/playlet/play，参数 playlet_id=<sourceId>、video_id=<sourceId>、episode_id=<分集id>（走同一 call 管线：验签+解密）。
3. 校验：playlet_id 须等于 sourceId、id 须等于分集 id；is_adv 真抛「未返回该集正片」；episode_sort 须 ≥1 整数（拼 referer 用）。
4. 候选地址按序取 video_url、video_url_h265：非空者以该集页面 URL 为基准 resolveUrl（// 开头补 https:、\/ 还原 /、http 升 https），须合法 http/https，去重。quality 由响应 resolution（如 "1280x720"）取 min(宽,高)，解析失败 0；两候选共用同一 quality（仅字段顺序定优先级）。时长 episode_duration（秒）∈(0,604800] → durationMs。每条候选 referer=该集页面 URL。候选空抛错。
5. 返回第一条为 media、全部候选放 media.variants，经 host.prepareWebMedia(media, "野果") 后处理（黑盒）。模块内不解析 m3u8、不取 HLS key、不设额外媒体头（只有 referer）。

## host 函数（21）
source、dramaId、chapterId；fetch、fetchText；parseHtml、parseUrl、resolveUrl；cacheGet/Set、exclusive；randomBytes、hexEncode/Decode、base64Decode、utf8Encode/Decode、sha256、md5、aesCbcDecrypt、preserveIntegers；prepareWebMedia。

## 难点
- 配置靠抓前端 JS 还原（最易碎）：基址与密钥从 __NUXT_DATA__ 下标式扁平 JSON 与 /_nuxt/*.js chunk 正则抠取（含 import 启发式细节），站点改打包即失效，须原样保留发现逻辑并预期持续跟修。
- 域名轮换常态：随机子域名+后缀池，靠中转站首页（含 Base64 混淆与词表+后缀组合）发现，校验规则须完整移植。
- 验签双层 hex 嵌套 md5(hex(sha256(...)))、data 空格→+ 怪癖、解密失败清缓存重发现只重试一次。
- 18 位 id 禁走 f64。冷启动请求量大（首页+入口脚本+≤20 chunk），须保留 1 小时缓存与 exclusive 合并；error.backoff 透传说明宿主 fetch 有退避语义，Rust 侧近似实现。
- 校验风格宁可报错不降级，故障面放大。prepareWebMedia 黑盒需实测对齐。
- 无账号/登录/收藏（token 恒空）；status "-1" 的「站源授权」模块内无完成流程。
