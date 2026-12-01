# 禁果短剧（jinguoduanju）移植规格

来源：guoapp-modules/jinguoduanju main.js v1.0.1（23,931 字节）精读。导出仅 validCategory/categories/catalogPage/search/detail/resolveMedia。

## 站点
- 主站 `https://jinguoduanju.app`；API base 候选（按序试）：钉住缓存 api-base → `https://jinguoduanju.app/api/v1` → `https://jgdj.app/api/v1` → `https://play.jinguoduanju.app/api/v1`。站点 origin=钉住 base 的 scheme://host，无钉住时用主站 origin（拼 Referer 与封面解析）。
- 固定头：UA=`Mozilla/5.0 (iPhone; CPU iPhone OS 17_0 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/17.0 Mobile/15E148 Safari/604.1`、Accept: application/json, text/plain, */*、Accept-Language: zh-CN,zh;q=0.9、Referer/Origin=<origin>(/)；有 body 加 Content-Type: application/json；有 token 加 Authorization: Bearer。

## 请求层
- 仅 host.fetch（超时 15s）+ preserveIntegers。
- 无签名无加密。匿名设备 token：device-id=UUID v4 持久缓存；`POST /auth/device` body `{"attributionToken":"","channelCode":"","deviceId":"h5:<uuid>"}` → token（校验：非空、≤8192B、无控制/非 ASCII），缓存 access-token；全程 exclusive 互斥 + 双重检查。
- 401（且非 error.blocked）→ authExpired → apiGet 清缓存 token（仅仍是旧值时）、重授权、整请求重试一次。
- 线路策略：依次试候选 base，成功即 cacheSet("api-base", ttl=0) 钉住；authExpired 与带状态码业务错误不换线直接抛，网络错误才换线。
- 业务错误：从错误 body JSON 取 message/msg/tip（≤180 字符、无换行才用），包装「禁果短剧接口返回失败：<msg>」；blocked 不透出站点消息。
- 响应上限：/auth/device 64KB、play 256KB、/top-navigation 与 /filter-config 各 1MB、详情 4MB、列表 8MB。
- 编码：query 键字典序；queryEscape=encodeURIComponent 再补转义 !'()*、空格转 +；pathEscape 类似但保留 $ & + , : ; = @。

## categories
- 写死头部：{id:"home",name:"推荐"}、{id:"heat",name:"热度"}。
- `GET /top-navigation`（必须成功，数组 ≤200）：跳过 active/valid 存在且 false 的行、targetType=SYSTEM（不分大小写）的行；id 须匹配 `^[1-9][0-9]{0,17}$` → 分类 id=`nav:<id>`，名取 frontendName。
- `GET /filter-config`（失败可容忍）：分组 ≤80，跳过 active/frontendVisible 假值组与标签；组内 tags ≤300；标签数字 id → `tag:<id>`，名取 name。
- 按 id 与按名称双向去重；名称「全部」预占禁用；名非空 ≤24 字符；总数上限 64。
- validCategory：""、home、heat、nav:<数字>、tag:<数字>。

## catalog / search
- **服务端不分页**：`GET /dramas` 一次拉全量，映射后整表以 `listing:<category>\0<query>` 缓存 10 分钟，本地按 pageSize=24 切片，hasMore=切片末尾<总条数。第 1 页或缓存未命中才发请求；起始下标超总条数返回空且 hasMore=false。
- /dramas 参数：有关键词 {sort:"latest", q}（忽略分类，关键词 >256B 报错）；无关键词恒带 sort：home→displayArea=HOME_FEED+sort=latest；heat→sort=heat；nav:<id>→navigationId=<id>；tag:<id>→tags=<id>。
- 返回：裸数组，或对象中 dramas/list/items/records 任一键的数组（取第一个命中）；>20000 条报错。
- 行映射 dramaFromRow（失败行静默跳过、按剧 id 去重）：id 须匹配数字正则→sourceId；title 必填截 512；description（缺用 subtitle）→desc 截 12000；coverUrl（缺用 cover）→cover（字符串/数组/对象 url→contentUrl→thumbnailUrl，更上层还有 url/src/cover/image/pic 兜底；以站点 origin 为 base 解析绝对，须 http(s) 有 hostname 无 userInfo；**明文无加密无 CDN 池**）；episodeCount→集数（上限 100000，非法 0）；tags（逐项文本 ≤24 字符、去重、上限 32），categoryName=第一个 tag、无则「短剧」；channelName 恒「禁果短剧」；publishedAt→onlineDate（ISO 带时区 +8 取日期，否则提取首个合法 YYYY-M-D 并校验真实）；heat（合法整数 >0、上限 1e9 才输出，转字符串）；filmType→vip：大写==FREE 时 false，其他非空 true，缺失不输出。

## detail
- `GET /dramas/<pathEscape(sourceId)>`（数字 id）。剧行取 object.drama 或顶层本身；顶层 description 非空且剧行无时补入；分集须在顶层 episodes（不是数组报错）；剧行经同一 dramaFromRow 映射并校验 id 一致。
- 分集（≤10000）：每行 id（数字）+ number（1..100000），**id 或集号重复整详情报错**；标题取行内 title、缺则「第N集」（截 256）；占位 videoUrl=`jinguoduanju-play://<分集id>`；referer=origin+/；locked===true→vip=true；**不排序，顺序即接口顺序**。
- 实际分集数大于剧行 episodeCount 时抬升 episodeCount/totalEpisode。**无完结状态映射**。

## resolveMedia
- 校验并剥出 sourceId、分集 id（均数字）。
- `GET /episodes/<分集id>/play`（设备 token 的 apiGet；256KB）。
- episodeId 非空且不一致报错；allowance.allowed===false 报错「该集需要会员或解锁后才能播放」。
- videoUrl 经 normalizeMediaUrl：HTML 实体反转义 → 去空白与引号 → **Go 风格字符串去引号 goUnquote**（处理 \x、\u、\U、八进制、简单转义；原文先把 " 替换为 \" 再解）→ `\/` 还原 `/` → 相对按 referer 解析、http 升 https → **地址必须含 .m3u8 或 .mp4（不分大小写）**，且 http(s)+hostname+无 userInfo。
- 产出经 host.prepareWebMedia({url, referer: origin+/}, "禁果短剧")。单地址无多清晰度；模块内无 HLS AES/key 处理。

## host 函数（13）
fetch、preserveIntegers、cacheGet/Set、exclusive、randomBytes、hexEncode、utf8Encode/Decode、parseUrl、resolveUrl、dramaId、chapterId、source、prepareWebMedia。

## 难点
- 纯 JSON API 移植友好；易碎点是 goUnquote 逐字复刻与「地址须含 .m3u8/.mp4」。
- 全量拉取+本地分页：必须保留 10 分钟整表缓存。
- 18 位数字 id 全程字符串（或 i64，禁走 f64）。
- 设备 token 与 device-id 持久化 + 401 重授权一次 + 互斥。
- prepareWebMedia 黑盒（宿主对 web 媒体的包装不可见，需实测对齐）。
- 无用户账号逻辑，仅匿名设备授权。
