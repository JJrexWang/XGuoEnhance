# 剧果（huangju）移植规格

来源：guoapp-modules/huangju main.js v1.0.1（约 20KB）精读。

## 站点
- 页面站 `https://huangju.net`，API 站 `https://api.huangju.net`（全部业务请求打 API 站），无镜像轮换。
- 固定头：UA=`Mozilla/5.0 (Linux; Android 11; Pixel 5) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/90.0.4430.91 Mobile Safari/537.36`、Accept: application/json, text/plain, */*、Accept-Language: zh-CN,zh;q=0.9、Referer/Origin=`https://huangju.net(/)`；有 token 加 `Authorization: Bearer <token>`。
- 频道名常量「剧果」。

## 请求层
- 仅 host.fetch（超时 15s）+ host.preserveIntegers（大整数保真；Rust 侧 id 全程字符串）。
- 无签名无加密。匿名访客 token：设备 UUID v4（randomBytes(16) 改版本/变体位 → hex 拼 8-4-4-4-12），cacheSet("guest-device", ttl=0) 持久化；`POST /auth/guest` body `{"deviceId":"<uuid>"}`（上限 64KB）→ token 取 `token` 或 `data.token`，须过 validToken（非空、≤8192B、无控制/空白/非 ASCII）；cacheSet("guest-token", ttl=0)；全过程 host.exclusive 互斥 + 锁内二次查缓存。
- apiGet 重试：401/403（acceptStatus 透传）统一转 guestExpired → 清缓存 token（仅当仍是旧值）→ 重新取 token 重试一次，最多 2 次。
- payload 解包：顶层有 data 且顶层无 id/items/url 任一字段时取 data，否则用顶层。
- 转义两套须逐字复刻：queryEscape=encodeURIComponent 再转义 !'()*、空格转 +，且参数名按字典序排序；pathEscape 同上但把 $ & + , : ; = @ 的转义还原为字面。

## categories
- `GET /categories`（256KB），数组 ≤1000，取 slug→id、name→名。
- 头部固定插入合成分类 `{id:"@new", name:"最新"}`；slug=="hot" 跳过（热门用空分类 ""）；其余任一条不合规（id 非法/名空或 >48 字符/重复）整表抛错。
- 分类 id 语义：""=热门、"@new"=最新、其余=slug。validCategory：≤128B、不含 |/\ 与控制字符、@ 开头只允许 @new。

## catalog / search
- 共用 `GET /dramas`（4MB）：恒带 page（1 起）；search 带 q（不再带 sort/category）；@new → sort=new；"" → sort=hot；普通分类 → category=<slug>。
- 响应（解包后）{items, pageSize?, page?, total?}：items ≤500；pageSize 缺省 20（1–500）；page 若出现须等于请求页；items.length ≤ pageSize；同页 id 不重复——违反整页抛错。
- hasMore：items.length>=pageSize；有 total 时 page < ceil(total/pageSize)；hasMore 且本页 0 条抛错。
- 行映射 dramaFromRow（目录/搜索/详情共用）：id（字符串化，必填）；**sourceId = `slug + "-" + id`（复合标识，详情回传此串）**；title（必填，截 256）；description→desc（截 12000）；coverUrl→cover（可为字符串/数组取首个有效/对象探 url→contentUrl→thumbnailUrl；以 siteBaseUrl+"/" 为基准 resolveUrl 补绝对，须 http(s) 无 userInfo；无加密）；totalEpisodes→集数（缺省 0，上限 100000）；分类名=category 对象 name 或字符串、或 categories[] 首个，无则兜底「短剧」，另加 region、"<year>年" 进 tags；status: completed→finished、ongoing→ongoing、其余→""；score 字符串透传；**无播放量字段映射**。

## detail
- `GET /dramas/{pathEscape(sourceId)}`（8MB）；返回行拼出的 sourceId 须以 "-"+id 结尾且与请求一致。
- 分集在顶层 episodes 数组（≤10000）：playable===false 跳过（不占号）；分集 id 必填不重复；集号取 epNo（0 视为未给），缺失用数组下标+1（下标含被跳过条目）；集号重复整表抛错；**标题由代码合成「第 N 集」，不用接口自带标题**；占位 videoUrl=`huangju-play://<分集id>`，referer 固定站点根；按集号升序。

## resolveMedia
1. 反解：dramaId 剥 source 前缀得 sourceId；chapter.id 剥 chapterId 前缀得分集 id。
2. `GET /play/{pathEscape(分集id)}`（访客 token；64KB）→ 取 url 字符串（无多清晰度）；可选 expiresAt。
3. **CloudFront 签名 Cookie（最特殊）**：凭证在 /play/ 响应的 Set-Cookie 头，须凑齐 CloudFront-Policy / CloudFront-Signature / CloudFront-Key-Pair-Id。提取两路：①逐行标准 Set-Cookie 解析（name=value 首段 + expires 两种日期格式 + max-age）；②正则 `(?:^|[,;\t\n\f\r ])CloudFront-(Policy|Signature|Key-Pair-Id)\s*=\s*([^;,\t\n\f\r "']+)` 兜底抓合并行（单行 ≤12 个）。三件任一为空/>8192B/含 ,;"\ 或控制/非 ASCII → 抛错。
4. 过期取三源最小：expiresAt（秒/毫秒/ISO）、各 Cookie expires、各 Cookie max-age（now+min(maxAge,365天)）；已过期抛错。
5. credentials={cookie:"三件套拼串", origin: 媒体地址 scheme://host（去默认端口）, referer, userAgent, expiresMs}。media={url, referer, credentials}；url 以 .m3u8 结尾时再经 host.fetchPlaylist 代抓列表补 playlist/url/durationMs。
6. JS 层不解密不取 key；播放/下载请求 m3u8 与分片须带该 Cookie+Referer+UA，expiresMs 前使用，过期重走 /play/。
- Rust 注意：reqwest 须取原始多行 Set-Cookie 逐行解析，勿被默认 cookie 处理吞并。

## host 函数（13）
fetch、fetchPlaylist、preserveIntegers、cacheGet/Set、exclusive、randomBytes、hexEncode、utf8Encode、parseUrl、resolveUrl、dramaId、chapterId、source（属性）。

## 难点
- 纯 JSON API，难度低；易碎点在 CloudFront Cookie 解析（近 200 行防御逻辑须等价实现）与播放中途凭证过期刷新（原代码未明确宿主行为）。
- 校验极严（页码/pageSize/重复 id/分类脏条目全抛错），照搬则站点数据一变整源不可用——取舍点。
- 无账号体系，仅匿名访客授权。
