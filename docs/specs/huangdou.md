# 黄豆（huangdou）移植规格

来源：guoapp-modules/huangdou main.js v1.0.0（约 23KB）精读。能力声明：rankings、cover、metadata（无 search/account）。

## 站点
- baseUrl `https://ferncider.cc`；域名池写死 6 个按序环形轮换：ferncider.cc、onyxripple.cc、reeflumen.cc、niniharbor.top、halomeadow.top、larksummit.icu。
- 每次逻辑调用失败后切下一个域名，最多 6 次；首次超时 12s、后续 8s；成功域名写缓存 preferred-site（TTL=0 长期）；新建 client 优先缓存 preferred-site、其次 host.preferredSite()，均须 knownHost 校验（hostname 与池中完全相等）才采用，否则回落 baseUrl。
- UA 写死：`Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/120 Safari/537.36`。
- sourceId 正则 `^[a-zA-Z0-9_-]{1,100}$`；剧集 id 统一去前缀 `rp_`。

## 请求层（全二进制加密，最核心）
每次调用新建 client，无持久会话：16 字节随机数 hex（32 字符），sessionId 与 deviceId 是同一个值，不落盘不复用。唯一跨调用状态是 preferred-site。

请求体构造（顺序不可变）：
1. requestId：16 字节随机 → hex → 按 UUID 格式插杠 8-4-4-4-12。
2. 请求密钥 key = HMAC-SHA256：**HMAC key = 字符串 "7961beb44246e3012ce228d6b5ced05a" 的 UTF-8 字节（32 个 ASCII 字符本身，不是 hex 解码）**；message = requestId 去 `-` 后 hex 解码的 16 字节。HMAC 为手写实现（key 32B 不触发预哈希，ipad 0x36/opad 0x5c 各 64B）。
3. 明文 JSON `{"data": <业务参数>, "deviceId": <deviceId>, "token": ""}`（token 恒空），stringify 后对 <、>、&、U+2028、U+2029 做 \uXXXX 转义。
4. 明文 UTF-8 → gzip → PKCS#7 pad 到 16 字节块（整除补满 16）。
5. 随机 16B IV，AES-CBC 加密——**key 是 32 字节 HMAC 输出，即实际 AES-256-CBC**（代码只调 host.aesCbcEncrypt，位数由 key 长决定）。
6. body = IV(16B 明文) ‖ 密文。

请求：POST `{site}/api{path}`（path 如 /drama/list）；Content-Type: application/octet-stream；Accept: */*；Origin: {site}；Referer: {site}/home；头：version: 2.0.0、deviceType: web、requestId、sessionId、time=<Unix 秒>、**sign=`<signHex>-<timestamp>`，signHex=sha256(utf8("Dart|"+sessionId+"|"+requestId+"|"+timestamp+"|"+path)) 的 hex（path 是业务 path，不含 /api 与域名；首段字面量 Dart）**。发送前 host.reserve 取限流 ticket；参数 binary、limit 20MiB、followRedirects、anyStatus。无 host.gzip 时直接报错（协议必需）。

响应解码：
1. 非 2xx 抛错（带状态码与 body 前 200 字符）；body 上限 20MiB。
2. **先试明文**：body 当 UTF-8 走 decodeJson 成功即用。
3. 否则解密：长度 ≥32 且 (len-16)%16==0；前 16B 为 IV，用本次请求 key AES-CBC 解密 → 严格 PKCS#7 unpad → 若以 gzip 魔数 1f 8b 开头则 gunzip → UTF-8 → decodeJson。
4. **decodeJson 怪癖（必须复刻或等价）**：先 JSON.parse 验合法，再逐字符扫描、把字符串字面量之外的所有数字字面量用引号包起来再 parse——结果所有数字变字符串，后续字段读取全按「数字也是字符串」设计。Rust 侧在解码出口统一做数字→字符串变换，或逐字段双型兼容。
5. 业务校验：对象 status 非空且 != "y" → apiError（码取 errorCode/error_code/code，文案取 msg/message/error）。错误码 813004/813005/813006/813103 为权限类：不轮换域名、立即上抛；其余错误才轮换重试。

接口（全走加密通道，POST）：
| path | 参数 | 用途 |
|---|---|---|
| /drama/list | {page, page_size} 或 {keywords, page, page_size} | 目录/补元数据 |
| /drama/detail | {id} | 详情与分集 |
| /drama/rank | {tab, page} | 榜单 |
| /drama/play | {id, seq} | 播放 |

取值：dataMap=顶层有 data 对象则用 data 否则顶层；list() 提取：数组直用，对象依次找 list/items/data。

## categories 与能力
- categories() 写死返回 {items: null, incomplete: true}——**不提供分类**；validCategory 恒 false；catalogPage 忽略 category。
- rankings：boardId→tab 写死 5 个：huangdou-all→all、huangdou-mogai→mogai、huangdou-search→search、huangdou-favorite→favorite、huangdou-finish→finish（显示名在 manifest）。/drama/rank 每页固定 20：row.list 须数组且 ≤20（超抛错）；每条校验 id 合法、标题非空、页内不重复否则整页抛错；rank=(page-1)*20+index+1；metric=heat 非空时 "{heat}热度"；hasMore=(list.length===20)。
- metadata：needsExtraMetadata=缺 heat 或 vip 为 null 时 true。extraMetadata 重拉详情映射；仍无 heat 则用剧名 keywords 调 /drama/list(page=1,page_size=50) 找同 id 行 mergeMetadata 合并（补缺字段清单写死；categoryName「首页」、remark「在线观看」视同缺失；totalEpisode 为 "0" 视同缺失；releaseStatus "unknown" 视同缺失）。
- cover：coverAddress 重新调详情（走缓存）校验 id；封面以 // 开头补 https:；须 http(s) 且 hostname 非空无 userInfo。coverReferer：封面域名属站点池时返回 {scheme}://{host}/home，否则 {preferred-site 或 baseUrl}/home。

## catalogPage
- /drama/list {page: String, page_size: "30"}；hasMore=(行数>=30)。
- dramaFromRow（目录/详情/榜单共用）：sourceId=id 或 drama_id、去 rp_、为空丢弃；title=name→title→t、都空用 sourceId；cover=img_y→img_x→img→cover→pic **原样透传不补相对地址**；desc=description→summary；categoryName=category→category_name→categoryName，缺省「未分类」；channelName「黄豆」；remark=update_label→corner、都空且有集数拼「全{episode_count}集」；totalEpisode=episode_count（字符串原样）；releaseStatus 由 remark 正则推断（未完结/更新至/连载→ongoing；全N集/N集全/已完结/大结局/完结→finished；否则 unknown）；heat=hot_rate；views=click 格式化（含「次播放」原样；含 w/万 追加「次播放」；纯数字格式化后加「次播放」，含科学计数法展开）；onlineDate=issue_date（ISO 先 +8 小时取日期，或正则提取首个合法 YYYY-M-D 规范化）；tags 按 , / ， 、 切分或数组（元素可为对象取 name/title/label/tag），去重。

## detail
- /drama/detail {id}：id 先校验正则，host.exclusive 互斥；详情缓存键 detail:{id} TTL 5 分钟（行 JSON 字符串），另维护 detail-keys 列表上限 128，超限全清重建；返回行 id（去 rp_）须与请求相等。
- 组装：先行内 name/title/t 拼最小对象，再用同一行走 dramaFromRow 补全（失败静默）；title 空或等于「短剧」回退详情标题。
- 分集 chaptersOf：episodes 数组经 list()；总集数=episode_count→free_episodes→episodes 长度，须 1..10000；episodes 为空按总集数生成空占位分集；每集序号 seq→episode→ep，无效用下标+1；标题 name→title、缺省「第{seq}集」；chapter id=chapterId(id, String(seq))；按序号升序（同序按 id 字典序）、按 chapter id 去重。
- VIP 判定（易错）：分集级：episode.type=vip→true、free→false；否则查详情行 vip_episodes 是否含该序号；否则 episode 自身 vipFlag；否则详情 pay_type=="vip" 时序号>free_episodes 为 VIP。行级 vipFlag：is_vip/isVip 取 true/1/y→true、false/0/n→false；pay_type vip→true、free→false；vip_episodes 非空→true；任一分集 type=vip→true；都无信号 null（缺省）。

## resolveMedia
1. 归属判断：dramaId 按第一个 : 切分，前段小写等于 host.source、或等于 tideember.cc / xqjurgek.top、或 hostname 属站点池 → 本站；否则**直接透传** {url: chapter.videoUrl, referer: chapter.referer 或 baseUrl+/} 经 finishMedia 返回。
2. 本站调 /drama/play {id, seq}（seq 由 chapter.currentEpisode 解析，<1 抛错；id 为切分后剩余以 : 重新 join）。
3. 地址提取：m3u8→url→play_url→playUrl。
4. **试看拦截（任一命中即抛错）**：is_preview/isPreview 真值（true/1/y）；preview_m3u8/preview_url 非空且（正片为空或与试看 resolve 后相等）；地址 path 以 /preview.mp4 或 /preview.m3u8 结尾（或就是该文件名）。
5. 备用地址：正片为空时拼 `{site}/api/drama/hls/{id}/{seq}/play.m3u8?line=free`（id 经 encodeURIComponent 后把 %2B→+、%3A→:、%40→@ 还原），用 fetchText（referer {site}/home）明文 GET 验证内容以 #EXTM3U 开头，否则抛错。此请求不走加密通道。
6. 地址规范化：HTML 反转义（parseHtml 取文本）、\/ 还原 /、// 开头补 https:、相对以 {site}/ 为基 resolve、http 升 https、须 http(s) 无 userInfo。
7. hls_key 非空须为 32 位 hex（16B），转字节后 base64 放 media.hlsKey。
8. duration（秒）>0 → durationMs=trunc(秒*1000)。referer 统一 {本次命中域名}/home。
9. finishMedia 收尾（宿主黑盒：key 注入/代理改写在宿主侧，Rust 侧把 hlsKey 字节交给现有 HLS 管线）。无多清晰度。

## host 函数（26）
source、dramaId、chapterId、finishMedia、exclusive；fetch（二进制）、fetchText、reserve、preferredSite；cacheGet/Set；sha256、utf8Encode/Decode、hexEncode/Decode、base64Encode/Decode、randomBytes、aesCbcEncrypt/Decrypt、gzip、gunzip；parseUrl、resolveUrl、parseHtml（仅 HTML 反转义）。

## 难点
- decodeJson 数字转字符串（最隐蔽）；HMAC key 字节形态（ASCII 原文 vs hex 解码易搞反）；AES 实为 256 位；gzip 与 pad 顺序（请求先 gzip 后 pad，响应先解密 unpad 再按魔数 gunzip，且有明文直回分支先试）；签名串 path 不含 /api；sessionId/deviceId 每调用随机且相等（勿改持久设备 id，行为未明确）；错误码分流；试看拦截三规则；备用 HLS 编码还原怪癖；onlineDate 写死 +8 小时；榜单强校验整页抛错。
- 无账号/登录/收藏（token 恒空）；榜单 tab favorite 是站点榜单名，与用户收藏无关。
