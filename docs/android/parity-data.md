# Traceveil Android 数据层对等规格（云端认证 / 云同步 / 本地存储 / 坐标 / Rust ETL）

> 受众：实现 Traceveil Android（Kotlin）的工程师。本文是 **iOS 端数据层行为的逐条移植规格**，不是设计建议。
> 工作区：`C:\Users\mgt\Desktop\proj\gps_tracker\.agents\worktrees\feat\android-traceveil`（分支 `feat/android-traceveil`）。
> 标注形式：`相对路径:行号`（1-based，基于本次只读分析时的文件内容）。
> 强制阅读范围：`ios/Traceveil/Core/CloudAuthManager.swift`、`CloudSyncStore.swift`、`LocalTrackStore.swift`、`CoordTransform.swift`、`RustEtlBridge.swift`、`ios/Traceveil/Info.plist`；并交叉核对了 `GpzCodec.swift`、`ios/Bridging/gpsl0_ffi.h`、`gpsl0/`（`gpsl0-core` / `traceveil-etl` / `gpsl0-ffi` / `gpsl0-wasm`）、`frontend/src/worker/*`、`frontend/src/services/*`、`frontend/vite-local-api.ts`、`docs/gpsl0_v3_format.md`、`docs/gpsl0_format.md`、`docs/delta_compress_gpx.md`、`docs/agent_cli_setup.md`、`docs/deploy_cloudflare.md`、`cli/src/{oidc,api,http,config}.ts`。
> 当前 Android 工程状态：分析开始时仅有 Jetpack Compose 骨架与权限申请（`android/app/src/main/java/com/example/traceveil/MainActivity.kt:39-110`、`android/app/build.gradle.kts`、`android/app/src/main/AndroidManifest.xml`），尚无数据层/网络层。分析期间其他代理并发新增了 `moe.mgt.traceveil.core.{ble,epo,gnss,track}` 的部分 Kotlin 文件、`gpsl0-ffi` 的 `cdylib` 产物 `android/app/src/main/jniLibs/arm64-v8a/libgpsl0_ffi.so` 与 `scripts/android-linker.cmd`；数据层的云认证/云同步/本地轨迹库/坐标/ETL 桥接仍未实现（详见 §5.4 现状证据）。本规格中的 Android 类名/模块名均为建议映射，不是现有代码。

---

## 0. 总览

### 0.1 iOS 端职责划分

| 文件 | 职责 | 关键行 |
|---|---|---|
| `ios/Traceveil/Core/CloudAuthManager.swift` | 服务器 URL 规范化、Cloudflare Access Managed OAuth（发现 → 动态注册 → PKCE 授权 → 回环回调 → 换 token）、Keychain 凭证、自动刷新、401 重试、登出撤销 | 10-967 |
| `ios/Traceveil/Core/CloudSyncStore.swift` | 云同步状态机：`/api/bootstrap`、`/api/fog`(ETag)、本地轨迹 ETL + multipart 上传、按需下载 GPSL0、空间查询、行政区 MVT 拉取与缓存、离线缓存 | 4-713 |
| `ios/Traceveil/Core/LocalTrackStore.swift` | 离线轨迹库 `Tracks/index.json` + 原始 `.gpz/.gpsl0` + 导出 `.gpx`；预览降采样；与云端轨迹对账 | 5-175 |
| `ios/Traceveil/Core/CoordTransform.swift` | GCJ-02/WGS-84 展示层纠偏、Haversine、相机边界 | 8-159 |
| `ios/Traceveil/Core/RustEtlBridge.swift` | Rust `gpsl0-ffi` 的 Swift 封装与全部云端 DTO；Fog/Region 有状态渲染句柄 | 8-661 |
| `ios/Traceveil/Core/GpzCodec.swift`（任务隐含依赖） | `GpsPoint`/`TrackStats`/`TrackCodec`：GPZ 与 GPSL0 统一解码、统计兜底、GPX 1.1 生成 | 6-186 |
| `ios/Traceveil/Info.plist` | 文件共享、ATS 本地网络、蓝牙/定位权限文案、竖屏 | 5-58 |

### 0.2 数据流（与代码一致）

```
BLE 下载原始文件(.gpz/.gpsl0)
  └─ LocalTrackStore.saveDownloaded ──► Tracks/<base>_<epoch>.<ext> + Tracks/<base>.gpx + Tracks/index.json
                                          └─ tracks[index].uploadedTrackId == nil ⇒ 待入库
云端登录（CloudAuthManager.startLogin）
  └─ Keychain(JSON CloudCredentials) + UserDefaults["traceveil.cloud.serverUrl"]
刷新（CloudSyncStore.refreshFromCloud）
  ├─ GET  /api/bootstrap  ──► CloudCache/bootstrap.json（stats/tracks/regions）
  ├─ reconcileWithCloudTracks（回填 uploadedTrackId）
  └─ GET  /api/fog (If-None-Match / ETag / 304) ──► CloudCache/global-fog.bin + fog.etag
单条入库（CloudSyncStore.ingestLocalTrack）
  ├─ 读原始文件 → TrackCodec.decodeTrack（GPZ 或 GPSL0）→ [GpsPoint]
  ├─ 非 GPSL0 则 Rust gpsl0_encode_v3；Rust computeSummary / rasterizeTrackFog / parseTileHeaders
  ├─ GET /api/fog（最新）→ Rust mergeFogPack(incrementVisitCount = !tracks.contains(id))
  ├─ 尽力而为的行政区匹配：/api/regions/meta + /api/regions/tiles/version + Z10 *.mvt
  ├─ POST /api/tracks/upload  multipart: gpsl0 + meta + fog
  └─ 本地立即更新：CloudCache/tracks/<id>.gpsl0、fog 缓存、tracks/regions/stats、markUploaded
按需（Explore 选中云端轨迹）GET /api/tracks/{id}/gpsl0 → 解出完整点列用于回放
空间查询（地图长按/查询）POST /api/query-spatial {tileKeys}
行政区底图 GET /api/regions/tiles/{z}/{x}/{y}.mvt（Z 0..10，内存+磁盘缓存）
```

### 0.3 存储单位约定（贯穿全部模块）

- 轨迹点统一为 SoA 的 4 个 32 位量（`ios/Traceveil/Core/GpzCodec.swift:6-15`）：
  - `timestamp: UInt32`，Unix 秒（UTC）；
  - `lat1e7: Int32` = 纬度(度) × 1e7；`lon1e7: Int32` = 经度(度) × 1e7；
  - `alt1e1: Int32` = 海拔(米) × 10。
- 所有落盘/上云/GPZ/GPSL0 数据保持 **WGS-84**；GCJ-02 只在展示/渲染层使用（`CoordTransform.swift:6-7`）。
- Swift `Int` 在 64 位平台为 64 位；JSON 里 `tileKey` 是 `UInt32` 语义，但 Swift `Int(tileKey)` 以正数写入，Kotlin 侧用 `Long`/`UInt` 转 `Long` 避免 Int 溢出（`RustEtlBridge.swift:50-53`，`CloudSyncStore.swift:459`）。

---

## 1. 云端 URL 与认证（CloudAuthManager.swift）

### 1.1 服务器地址

- **没有内置/硬编码的云同步服务器地址**。唯一持久化的服务器地址来自用户输入：`serverUrlInput` 的 `didSet` 写入 `UserDefaults.standard` 的 key `"traceveil.cloud.serverUrl"`（`CloudAuthManager.swift:400-406`）；`init()` 读取顺序为：保存的 URL 非空则用它，否则用 Keychain 中凭证里的 `url`（`424-429`）。
- UI 占位文案 `https://your-traceveil.example.com`（`ios/Traceveil/Views/ToolsView.swift:166`）；登录按钮标题「Cloudflare Access 登录」（`ToolsView.swift:196`）。
- `normalizeBaseUrl(_:)`（`CloudAuthManager.swift:431-449`）：
  1. 去除首尾空白；空串 → `nil`；
  2. 不含 `"://"` 时前置 `"https://"`；
  3. 解析 URL，仅允许 `scheme` 为 `https` 或 `http`（不区分大小写）且 `host` 非空；
  4. 清空 `query` 与 `fragment`；去掉 `path` 末尾所有 `/`；**保留路径前缀**（如 `https://host/base/` → `https://host/base`）；
  5. 返回 `absoluteString`。
- 之后所有 API 均以字符串拼接 `"\(baseUrl)/api/..."` 生成（`CloudSyncStore.swift:192-193, 376, 432, 452, 472, 489, 503, 559`；`CloudAuthManager.swift:511, 899`）。
- 单测期望（`ios/TraceveilTests/RustEtlTests.swift:90-95`）：`"example.com/"→"https://example.com"`、`"https://track.example.com///"→"https://track.example.com"`、`"http://127.0.0.1:8787/"→"http://127.0.0.1:8787"`、全空白 → `nil`。
- 相关的非云端外部服务（不在 `CloudSyncStore` 路径内，但属于 App 网络端点）：`https://agnss.mgt.moe/api/epo`、`.../api/epo/manifest`、`.../api/cached`（`ios/Traceveil/Core/EpoCodec.swift:92-93, 733`）。

### 1.2 登录方式结论：Cloudflare Access Managed OAuth（不是 Apple Sign In）

- 全仓库 iOS 代码中**不存在** `AuthenticationServices` / `ASAuthorizationAppleIDProvider` / `SignInWithApple`，也不存在 Apple 专属登录按钮或 Apple 服务端校验。登录页面由 `SFSafariViewController` 承载（`CloudAuthManager.swift:365-394`，`ToolsView.swift:29-32`），用户在 **Cloudflare Access 托管的登录页**完成认证（Email OTP / 企业 SSO / 若 Access 配置了社交 IdP 也可包括 Apple/Google 等）；App 只拿到授权码并换取 bearer token。
- 服务器端**没有**任何 Apple 登录专用逻辑；它只要求目标域名由 Cloudflare Access 保护并开启 **Managed OAuth (Beta)**，同时允许 localhost/loopback 客户端（`docs/agent_cli_setup.md:38-48`；`docs/deploy_cloudflare.md:87-90`）。
- 规范依据：RFC 9728（Protected Resource Metadata）、RFC 8414（Authorization Server Metadata）、RFC 7591（Dynamic Client Registration）、RFC 7636（PKCE S256）、RFC 8707（`resource` 参数）。CLI 的 Node 实现与 iOS 等价（`cli/src/oidc.ts:120-209, 512-670`），可作为第二份参考实现。

### 1.3 Android 等价实现方案

1. **浏览器**：用 Chrome Custom Tabs（`androidx.browser:browser`，`CustomTabsIntent.Builder().build().launchUrl(activity, authUri)`）打开授权 URL；不要用 WebView（Cloudflare Access 的登录/SSO 通常拒绝 WebView，且没有共享系统 SSO 会话）。
2. **回调**：与 iOS/CLI 相同，启动本地回环 HTTP 服务：
   - 绑定 `127.0.0.1`，端口从 `8400` 起最多试 11 个（8400..8410），全占用则用临时端口（`CloudAuthManager.swift:123-163`）；可选同时监听 `::1`（同端口、`IPV6_V6ONLY`，`165-187`）；
   - `redirectUri = "http://localhost:<port>/callback"`（`609`）；
   - 只接受 `GET /callback`，解析 query 的 `code`/`state`/`error`/`error_description`，返回一段 HTML 成功页（`294-302`）；其他路径 404；空 `code` 继续等待（`284-287`）；
   - 总超时 300 s（`206`），取消时抛 `cancelled`（`194-198, 240`）。
   - Android 实现可用 `ServerSocket`/`NioSocketChannel` 在后台协程轮询 accept；**注意** Android 主线程禁止网络，必须放在 `Dispatchers.IO`。`http://localhost` 回环导航在 Chrome 中允许；App 自身不直接连接该 URL。为稳妥可在 `network_security_config.xml` 中仅对 `localhost`/`127.0.0.1` 允许 cleartext（本仓库当前无此配置）。
3. **无需新增服务端配置**（前提：按 `docs/agent_cli_setup.md:38-48` 已开启 Managed OAuth + Allow localhost clients + Allow loopback clients）。每次登录都会动态注册一个带当前回环端口的 public client（`token_endpoint_auth_method: "none"`），所以端口可变不需要预先登记 redirect URI。若未来改用自定义 scheme（`traceveil://callback`），则需在 Cloudflare Access 侧允许该 redirect URI——本仓库未验证，不建议首选。
4. **建议的 Android 类映射**：`CloudAuthManager`（协程 + `StateFlow<CloudAuthState>`）、`LoopbackOAuthServer`、`TokenStore`（Android Keystore 加密）。不要用普通 `SharedPreferences` 存 token；建议 `EncryptedSharedPreferences`（AES256-GCM）或 Keystore + DataStore。`minSdk = 26`（`android/app/build.gradle.kts:10`）。
5. **如果产品确实要“Sign in with Apple”按钮**：那是另一个需求，需要 Apple Developer 的 Service ID/Key、Return URL 白名单以及额外的 Apple token 校验端点，本仓库服务端无此能力；当前 App 的登录实际是 Cloudflare Access SSO，Android 只要复刻 Managed OAuth 即对等。

### 1.4 登录流程逐步规格（`startLogin()`，`CloudAuthManager.swift:492-680`）

开始时 `isAuthenticating = true`、`authError = nil`，`defer` 中复位并取消回环监听（`497-505`）。

**步骤 1：探测 `/api/agent/me`（不跟随重定向）**（`507-550`）

- URL：`{baseUrl}/api/agent/me`；方法 GET；头 `Accept: application/json`；超时 15 s；使用禁用重定向的 URLSession（`NoRedirectDelegate` 回调 `completionHandler(nil)`，`102-112`）。
- 若 HTTP 200：解析
  ```json
  { "local_dev": true?, "email": "...", "sub": "...", "user": { "email": "...", "sub": "..." } }
  ```
  （`AgentMeResponse`，`351-361`）。仅当 `local_dev == true` 时进入**本地开发模式**：生成 `CloudCredentials`（`url=baseUrl, localDev=true, resource=baseUrl, issuer=nil, clientId="local-dev", clientSecret=nil, authorizationEndpoint="", tokenEndpoint="", registrationEndpoint=nil, revocationEndpoint=nil, redirectUri="", accessToken="", refreshToken=nil, expiresAt=Int.max, email="local-dev", sub=nil, updatedAt=now`），保存并返回（`523-548`）。本地 Vite 服务返回该 JSON 的字段见 `frontend/vite-local-api.ts:329-343`（含 `local_dev: true`）。
  - 200 但对 `local_dev` 不为 true → `CloudAuthError.discoveryFailed("目标返回 200 但未启用 Cloudflare Access 保护")`（`549`）。
- 非 200：读取响应头 `WWW-Authenticate`，用正则 `resource_metadata="([^"]+)"`（忽略大小写）提取受保护资源元数据 URL（`553-560`）；没有该头时默认 `{baseUrl}/.well-known/cloudflare-access-protected-resource/`。若既无 `WWW-Authenticate` 又是 3xx 重定向 → `discoveryFailed("收到 \(code) 重定向但缺少 OAuth 元数据，请确认 Cloudflare Access 已开启 Managed OAuth")`（`561-563`）。

**步骤 2：受保护资源元数据**（`552-579`）

- `GET {resourceMetadataUrl}`，要求 2xx，解析：
  ```json
  { "resource": "https://...", "team_domain": "<team>.cloudflareaccess.com", "authorization_servers": ["https://<team>.cloudflareaccess.com"] }
  ```
  （`ProtectedResourceMetadata`，`324-328`；缺失字段均可选）。
- 授权服务器：`authorization_servers[0]`，否则 `"https://" + team_domain`，否则失败 `discoveryFailed("protected-resource 缺少 authorization_servers")`；去掉末尾所有 `/`（`573-579`）。

**步骤 3：授权服务器元数据**（`581-604`）

- `GET {authServer}/.well-known/oauth-authorization-server`，要求 2xx，解析：
  ```json
  { "issuer": "...", "authorization_endpoint": "...", "token_endpoint": "...",
    "registration_endpoint": "...?", "revocation_endpoint": "...?" }
  ```
  （`OAuthAsMetadata`，`330-336`）。
- 缺少/空 `registration_endpoint` → `registrationFailed("认证服务器未提供 registration_endpoint")`（`590-592`）。
- `resource` 计算（`594-604`）：若 `prMeta.resource` 非空且是合法 URL（有 scheme+host），取 `scheme://host[:port]`（丢弃路径/查询）；否则取 `baseUrl`。

**步骤 4：启动本地回环回调服务**（`606-609`）

- `LoopbackOAuthServer(preferredPort: 8400, tries: 11)`；`redirectUri = "http://localhost:\(port)/callback"`。回环实现细节见 1.3 与 `116-320`。
  - `waitForCode(expectedState:timeoutSec: 300)`（`206-243`）：`poll()` 超时 150 ms 轮询 IPv4/IPv6 监听 fd；`handleClient` 每次读最多 8192 B（2 s `SO_RCVTIMEO`），仅处理请求行；解析失败/非 `/callback`/空 `code` 返回 `nil` 继续等；`error` 参数 → 400 页面并抛 `callbackFailed("\(err) \(desc)")`；`state` 存在且与期望不一致 → 400 并抛 `callbackFailed("OAuth state 不匹配")`；收到 `code` → 200 并返回。

**步骤 5：动态客户端注册（DCR）**（`611-613, 808-852`）

- `POST {registration_endpoint}`，头 `Content-Type: application/json`、`Accept: application/json`；依次尝试两个 JSON body：
  1. ```json
     {"redirect_uris":["<redirectUri>"],"token_endpoint_auth_method":"none",
      "grant_types":["authorization_code","refresh_token"],"response_types":["code"],
      "client_name":"Traceveil iOS","resource":"<resource>"}
     ```
  2. 去掉 `resource`，`grant_types` 仅 `["authorization_code"]`，其余相同（`816-832`）。
- 成功条件：2xx 且响应 JSON 的 `client_id` 非空；返回 `(client_id, client_secret?)`（`342-343, 845-846`）。两次都失败 → `registrationFailed("HTTP <code>: <body 前 200 字节>")`（`848-851`）。Android 可实现为同名 `client_name` 或 `"Traceveil Android"`（不参与校验）。

**步骤 6：PKCE 与 state**（`453-476, 615-617`）

- `base64Url(data)` = 标准 Base64 后 `+→-`、`/→_`、去掉 `=`（`453-458`）。
- `verifier = base64Url(48 个安全随机字节)` → 64 个 Base64URL 字符（384 bit 熵）。
- `challenge = base64Url(SHA256(verifier 的 UTF-8 字节))`。
- **重试约束**：Cloudflare Access Managed OAuth 要求 `code_challenge` 首字符为 `[a-zA-Z0-9]`；循环生成 verifier 直到满足（`466-476`；CLI 同规则 `cli/src/oidc.ts:60-69`）。
- `state = base64Url(16 个随机字节)`（`617`）。
- 随机源在 Android 用 `SecureRandom`；SHA-256 用 `MessageDigest`；Base64URL 用 `android.util.Base64.URL_SAFE or NO_PADDING or NO_WRAP`。

**步骤 7：授权 URL 与浏览器**（`618-639`）

- 以 `authorization_endpoint` 为基础，追加 query（保留已有 query）：`client_id`、`redirect_uri`、`response_type=code`、`code_challenge`、`code_challenge_method=S256`、`resource`、`state`（`622-630`）。无 `scope`（iOS 不传；CLI 仅在显式 `--scope` 时传，`cli/src/oidc.ts:588-590`）。
- 状态文案 `authStatusMessage = "请在弹出的页面完成 Cloudflare Access 登录…"`，弹出 `SFSafariViewController`（`636-637`；`ToolsView.swift:29-32`；取消关闭 sheet 时调用 `cloudAuth.cancelLogin()`，`ToolsView.swift:30`）。
- Android：`CustomTabsIntent` + `Intent` 调起；用户按返回键关闭 Custom Tab 不会自动通知 App，需要超时或 `ActivityResult`/生命周期监测来复位 `isAuthenticating`；也可提供“取消”按钮主动取消回环。

**步骤 8：等待回环回调**：`code = try await loopback.waitForCode(expectedState: state, timeoutSec: 300)`（`639`）。

**步骤 9：授权码换 token**（`642-656, 854-875, 877-896`）

- `POST {token_endpoint}`，头 `Content-Type: application/x-www-form-urlencoded`、`Accept: application/json`；表单键序（`encodeForm` 对 key/value 仅保留 `[A-Za-z0-9-._~]`，其余 percent-encode，`957-966`）：
  - `grant_type=authorization_code`
  - `code=<code>`
  - `client_id=<clientId>`
  - `redirect_uri=<redirectUri>`
  - `code_verifier=<verifier>`
  - `resource=<resource>`
  - 若 DCR 返回了非空 `client_secret`，再加 `client_secret=<secret>`（`863-874`）。
- 响应（`TokenEndpointResponse`，`343-349`）：`access_token?`, `refresh_token?`, `expires_in?` (Int), `error?`, `error_description?`。
- 判定（`887-895`）：响应体必须能解码为上面的 JSON，否则抛 `tokenExchangeFailed("HTTP \(status): \(body 前 200 字节)")`；状态码非 2xx 或 `error != nil` → `tokenExchangeFailed(error_description ?? error ?? "HTTP \(status)")`。
- 要求 `access_token` 非空，否则 `tokenExchangeFailed("响应缺少 access_token")`（`654-656`）。
- 注意：`postFormToken` 用 `URLSession.shared`，不跟随 3xx 的处理未在 token 端点特殊处理（默认会跟随）；Android 用 OkHttp/HttpURLConnection 时保持“跟随重定向”语义即可。

**步骤 10：获取身份并构造凭证**（`658-679, 898-955`）

- `GET {baseUrl}/api/agent/me`，头 `Authorization: Bearer <access_token>`、`Accept: application/json`，超时 10 s；仅作 best-effort 补全，失败不影响登录（`898-911`）。
- 身份字段：`email = me.email ?? me.user?.email`，`sub = me.sub ?? me.user?.sub`；若 `/api/agent/me` 不可用，`buildCredentials` 再从 access token 的 JWT payload 取 `email`/`sub`（`929-935, 478-488`）。
- JWT payload 解码：按 `.` 分 3 段，第 2 段 Base64URL→Base64 补 `=` 后解码 JSON（`478-488`）。
- `expiresAt` 计算（`929-933`）：`now = 当前 Unix 秒`；`expFromJwt = jwt["exp"] as Int`；`ttl = (expires_in ?? 0) > 0 ? expires_in : 900`；`expiresAt = expFromJwt ?? (now + ttl)`。
- 保存 Keychain 并置 `credentials`，`authStatusMessage = "已登录 \(email ?? baseUrl)"`（`676-679`）。

### 1.5 CloudCredentials 结构与存储

字段（`CloudAuthManager.swift:10-28`，全部为 JSON key 名）：

| key | 类型 | 说明 |
|---|---|---|
| `url` | String | 规范化后的 baseUrl |
| `localDev` | Bool | 本地开发模式 |
| `resource` | String | RFC 8707 resource |
| `issuer` | String? | AS 元数据 `issuer`，缺省用 `authServer`（`662`） |
| `clientId` | String | DCR 的 client_id（localDev 为 `"local-dev"`） |
| `clientSecret` | String? | DCR 返回时存在 |
| `authorizationEndpoint` | String | localDev 为 `""` |
| `tokenEndpoint` | String | localDev 为 `""` |
| `registrationEndpoint` | String? | |
| `revocationEndpoint` | String? | |
| `redirectUri` | String | localDev 为 `""` |
| `accessToken` | String | localDev 为 `""` |
| `refreshToken` | String? | 刷新时若响应无新 refresh_token 则保留旧值（`743`） |
| `expiresAt` | Int | Unix 秒 |
| `email` | String? | |
| `sub` | String? | |
| `updatedAt` | Int | Unix 秒 |

- iOS 存储（`58-98`）：Keychain `kSecClassGenericPassword`，`service = "moe.mgt.traceveil.cloud"`，`account = "cf_access_oauth_credentials_v1"`，值为上述结构的 JSON（`JSONEncoder`），可访问性 `kSecAttrAccessibleAfterFirstUnlockThisDeviceOnly`；写入=先删后加；清空=删除该条。
- Android 映射：APK 内保存在应用私有存储；用 Keystore 派生 AES-GCM 密钥加密 JSON（或 `EncryptedSharedPreferences` 的同名 key/value），禁止明文 `SharedPreferences`/日志输出。`serverUrl`（非秘密）可放普通 DataStore/SharedPreferences，键名保持 `traceveil.cloud.serverUrl` 便于文档/调试对齐。
- 任何 `localDev == true` 的凭证：`validAccessToken` 直接返回 `(url, nil)`（不带 Authorization 头，`693-695`）；`refreshCredentials` 直接返回自身（`711`）；`logout` 无 revocationEndpoint 所以只清本地。

### 1.6 Token 使用、自动刷新与 401 重试

- `validAccessToken(forceRefresh: Bool = false) -> (baseUrl, token?)`（`689-702`）：
  - 无凭证 → `CloudAuthError.notSignedIn`；
  - `localDev` → `(url, nil)`；
  - `now = 当前 Unix 秒`；`!forceRefresh && expiresAt - now > 60` → 直接返回 `(url, accessToken)`；
  - 否则 `await refreshCredentials()` 返回 `(url, newAccessToken)`。
- `refreshCredentials()`（`704-756`）：
  - single-flight：`inFlightRefresh: Task<CloudCredentials, Error>?`，并发调用复用同一个任务（`414, 705-707, 749-752`）；Android 用 `Mutex`/共享 `Deferred` 实现同样语义。
  - 无凭证 → `notSignedIn`；`localDev` 直接返回；`refreshToken` 为空 → `refreshFailed("无 refresh_token，请重新登录")`（`712-714`）。
  - 表单：`grant_type=refresh_token`、`refresh_token=<rt>`、`client_id=<id>`、`resource=<resource>`，若 `clientSecret` 非空追加 `client_secret`（`717-725`）；`POST {tokenEndpoint}` 同 `postFormToken`。
  - 新 `access_token` 为空 → `refreshFailed(error_description ?? error ?? "刷新失败")`（`727-729`）。
  - best-effort `fetchIdentity`；用 `tokens.refresh_token ?? 旧 refreshToken`、`tokens.expires_in` 重新 `buildCredentials`；保存 Keychain、更新 `credentials` 并返回（`730-755`）。
- `authorizedData(for request: URLRequest) async throws -> (Data, HTTPURLResponse)`（`759-782`）：
  1. 取 `(baseUrl, token) = try await validAccessToken(forceRefresh: false)`；复制请求，`token` 非空则设置 `Authorization: Bearer <token>`；
  2. `URLSession.shared.data(for:)`；非 HTTP 响应 → `networkError("无效的 HTTP 响应")`；
  3. 若 `statusCode == 401 && credentials?.refreshToken != nil`：`refreshed = try await validAccessToken(forceRefresh: true)`，用新 token 重放**原始请求**一次并返回 `(d2, r2)`（**只重试一次，只处理 401**；302 登录重定向不会触发刷新，这与 CLI 处理 401/302 不同，见 §7 差异表）；
  4. 否则返回 `(data, resp)`。非 2xx 由各调用方检查 `statusCode` 并抛 `CloudSyncError.httpError`。
- 超时：认证请求（probe 15 s、identity 10 s）由各自 `URLRequest.timeoutInterval` 指定；`authorizedData` 不额外设置统一超时，各业务请求自带（bootstrap 30、fog 45、upload 120、gpsl0 30、query-spatial 20、regions meta 30、tile version 10、mvt tile 20，见 `CloudSyncStore.swift`）。

### 1.7 登出与撤销

`logout()`（`784-804`）：
1. 先保存旧凭证引用；立即 `CloudKeychain.clear()` 并置 `credentials = nil`、`authStatusMessage = nil`、`authError = nil`；
2. 若旧凭证有 `revocationEndpoint`：对 `[refreshToken, accessToken]` 中非空者各发一次 `POST`，`Content-Type: application/x-www-form-urlencoded`，表单 `token=<t>`、`client_id=<id>`、可选 `client_secret`；结果忽略（`791-802`）。
3. UI 在 `await cloudAuth.logout()` 之后调用 `cloudSync.clearOfflineCache()`（`ToolsView.swift:147-152`）。

Android 必须同样：先彻底清本地凭证，再 best-effort 撤销（失败不阻塞）。

### 1.8 认证错误枚举与文案（可原样作为 Android 资源）

`CloudAuthError`（`CloudAuthManager.swift:30-54`）：

| case | 文案 |
|---|---|
| `invalidServerUrl` | 请输入有效的服务器地址（例如 https://your-domain.com） |
| `notSignedIn` | 尚未登录云端账号 |
| `cancelled` | 已取消登录 |
| `discoveryFailed(msg)` | OAuth 发现失败：<msg> |
| `registrationFailed(msg)` | 客户端动态注册失败：<msg> |
| `callbackFailed(msg)` | 登录回调失败：<msg> |
| `tokenExchangeFailed(msg)` | 换取 Token 失败：<msg> |
| `refreshFailed(msg)` | 刷新 Token 失败：<msg> |
| `networkError(msg)` | 网络错误：<msg> |

（`CloudSyncError` 见 §2.12；UI 把 `cloudAuth.authError ?? cloudSync.syncError` 显示在云同步卡片底部，`ToolsView.swift:208-216`。）

---

## 2. 云同步 API 与状态（CloudSyncStore.swift + Worker）

### 2.1 端点总表（iOS 实际调用）

| # | 方法 路径 | 调用处 | 认证 | 请求头/体 | 超时 | 成功响应 | 备注 |
|---|---|---|---|---|---|---|---|
| 1 | `GET /api/agent/me` | `CloudAuthManager.swift:511, 899` | 探测时无 / 身份时 Bearer | `Accept: application/json` | 15 s / 10 s | JSON `AgentMeResponse` 或带 `local_dev:true` 的本地 JSON | 探测时**禁止重定向** |
| 2 | `POST /api/tracks/upload` | `CloudSyncStore.swift:376-390` | Bearer | multipart/form-data（见 2.5） | 120 s | `{ok?:Bool, track?:CloudTrackMetadata, error?:String}` | 2xx 且能解码即可（`ok` 未校验，`track` 缺省回退本地 meta，`391`） |
| 3 | `GET /api/bootstrap` | `CloudSyncStore.swift:192-212` | Bearer | `Accept: application/json` | 30 s | `CloudBootstrapResponse` | 全量，无分页参数 |
| 4 | `GET /api/fog` | `CloudSyncStore.swift:192-227, 471-483` | Bearer | 可选 `If-None-Match: <etag>` | 45 s | 二进制 FGP1 或 `304`（无体）；响应头 `ETag` | 入库前另发一次强制刷新（`476` `reloadIgnoringLocalCacheData`） |
| 5 | `GET /api/tracks/{id}/gpsl0` | `CloudSyncStore.swift:430-445` | Bearer | 无 | 30 s | `application/octet-stream` GPSL0 v1/v3 | `{id}` 先过滤再 percent-encode（`422, 431-432`） |
| 6 | `POST /api/query-spatial` | `CloudSyncStore.swift:447-467` | Bearer | JSON `{"tileKeys":[Int,...]}`，`Content-Type/Accept: application/json` | 20 s | `{"matches":[SpatialQueryMatch,...]}` | 见 2.8 |
| 7 | `GET /api/regions/meta` | `CloudSyncStore.swift:485-499` | Bearer | 无 | 30 s | JSON（`CompactRegionsMetaFile`，服务器可 gzip） | 磁盘缓存 `regions-meta.json`，仅 >64 B 才收/才用 |
| 8 | `GET /api/regions/tiles/version` | `CloudSyncStore.swift:501-514` | Bearer | 无 | 10 s | `{"version":"...","uploaded":"..."?}` | 失败回退 `"v1"` |
| 9 | `GET /api/regions/tiles/{z}/{x}/{y}.mvt` | `CloudSyncStore.swift:559-577` | Bearer | 无 | 20 s | MVT 字节；`204`/`404` 表示空 | z 被 clamp 到 0..10，x/y 越界直接返回空 |

说明：`authorizedData(for:)` 对以上 Bearer 请求统一加 `Authorization`，遇 401 先刷新再重试一次（`CloudAuthManager.swift:759-782`）。Cloudflare Access 在边缘校验 bearer JWT（`frontend/src/worker/accessAuth.ts:267-287, 439-467`；`docs/agent_cli_setup.md:25-30`）。Worker 自身对 `/api/bootstrap` 等数据面端点没有额外鉴权代码（`frontend/src/worker/index.ts:807-851`，只按 path+method 路由），**安全边界完全依赖 Cloudflare Access 边缘策略**；若 Android 指向的域名未开 Access，数据面裸奔。Android 端无需也不应额外添加 Access 头。

### 2.2 DTO / JSON 模型（字段逐一对应）

Swift Codable 默认使用 **key 原样**（未设 `keyEncodingStrategy`）；可选值 `nil` 时 `encodeIfPresent` 省略该 key，解码时缺失即 `nil`。`CloudVisitedRegion` 是唯一显式编码 `parentRid: null` 的类型（见下）。

**CloudBootstrapStats**（`RustEtlBridge.swift:81-92`；Worker 计算 `frontend/src/worker/index.ts:255-267`）：
```json
{
  "trackCount": 123, "totalPoints": 456789, "totalDistanceM": 123456.0,
  "totalDurationS": 7890, "totalElevGainM": 12345.0,
  "firstDate": "2024-01-01", "lastDate": "2025-05-03",
  "visitedTilesZ15": 123, "exploredCellsZ21": 4567, "exploredAreaKm2": 1.187
}
```
- `firstDate`/`lastDate` 可为 `null`（无轨迹时）；其余为数字。
- 服务端算法（`worker/index.ts:254-266`）：`trackCount = tracks.length`；`totalPoints = Σ point_count`；`totalDistanceM = Math.round(Σ distance_m)`；`totalDurationS = Σ duration_s`；`totalElevGainM = Math.round(Σ elev_gain_m)`；`firstDate/lastDate` 取排序后首尾 `date`；`visitedTilesZ15`、`exploredCellsZ21` 直接从 R2 `global-fog.bin` 前 16 字节读出（偏移 8、12 的 u32 LE）；`exploredAreaKm2 = round(exploredCellsZ21 * 0.00026 * 1000)/1000`。

**CloudTrackMetadata**（`RustEtlBridge.swift:94-114`；DB 行映射 `worker/index.ts:104-118`）：
```json
{
  "id": "track-id", "date": "2025-05-03", "title": "标题或文件名", "source_file": "原始文件名.gpz",
  "point_count": 1234, "distance_m": 5678.9, "duration_s": 3600,
  "elev_gain_m": 12.3, "min_ele": 5.0, "max_ele": 30.0,
  "start_time": 1746259200, "end_time": 1746262800,
  "min_lat": 31.0, "max_lat": 31.1, "min_lon": 121.0, "max_lon": 121.1,
  "r2_key": "d1://track_blobs/<id>", "overview_coords": [[[121.0,31.0],[121.1,31.1]]],
  "created_at": 1746262800
}
```
- `date` 为 `YYYY-MM-DD` 字符串；`start_time/end_time/created_at` 为 Unix 秒；`overview_coords` 是**多段折线**，每段是 `[lon, lat]` 数组（经度在前！），保留 5 位小数（`track.rs:530`）。
- 服务端上传时强制 `r2_key = "d1://track_blobs/" + sanitizedId`、`created_at = raw.created_at || nowSec`（`worker/index.ts:633-641`）。

**CloudVisitedRegion**（`RustEtlBridge.swift:116-177`；Rust 源 `traceveil-etl/src/region.rs:11-33`；DB 映射 `worker/index.ts:120-157`）：
```json
{
  "rid": 123, "level": 3, "parentRid": null, "country": "CN",
  "nameZh": "浦东新区", "nameEn": "Pudong", "directChildCount": 0, "leafChildCount": 0,
  "litDirectChildren": 0, "litLeafChildren": 0, "areaKm2": 1210.4,
  "exploredCells": 100, "exploredAreaKm2": 0.026, "visitDays": 2, "trackCount": 1,
  "heat": 0.35, "firstTs": 1746259200, "lastTs": 1746262800, "bbox": [121.4, 31.0, 121.9, 31.4]
}
```
- `level`: 0 国家/地区、1 省/州、2 城市、3 区/县（`RustEtlBridge.swift:144-151`；展示名 `nameZh` 为空则 `nameEn`，`139-142`）。
- **`parentRid` 必须显式序列化为 `null`**：Swift 默认会省略 nil，但 Cloudflare Worker D1 binding 会把 `undefined` 变 `D1_TYPE_ERROR`；`CloudVisitedRegion.encode(to:)` 手写全部 19 个字段并显式 `encode(parentRid)`（`153-176`；单测 `ios/TraceveilTests/RustEtlTests.swift:97-110`）。Kotlin 用 `@Serializable` 时不要 `explicitNulls = false`，或手写 JSON 确保输出 `"parentRid":null`。Rust 侧 `VisitedRegion` 的 `parent_rid: Option<u32>` 默认即输出 `null`（`region.rs:16`）。
- `bbox` 顺序 `[minLon, minLat, maxLon, maxLat]`（`region.rs:73-93` 的 `row.10..13`；Swift 侧仅按 4 元素数组传递，`RustEtlBridge.swift:135`）。

**CloudBootstrapResponse**（`RustEtlBridge.swift:179-183`）：
```json
{ "stats": CloudBootstrapStats, "tracks": [CloudTrackMetadata], "regions": [CloudVisitedRegion] }
```
- 服务端 tracks 顺序：`ORDER BY date DESC, start_time DESC`（`worker/index.ts:216-221`）；regions 顺序：`ORDER BY level ASC, heat DESC, explored_area_km2 DESC`（`228-234`）；`/api/bootstrap` 在 regions 查询异常时容错为空数组（`225-238`）。

**SpatialQueryMatch**（`RustEtlBridge.swift:185-192`；Worker `worker/index.ts:536-600`）：
```json
{ "trackId": "track-id", "matchedPoints": 42, "firstTs": 1746259200, "lastTs": 1746262800 }
```
响应 `{"matches":[...]}`；matches 按 `firstTs` 降序（`worker/index.ts:596-598`）。前端类型还声明了可选 `minDistanceM/closestTs`（`frontend/src/types/track.ts:112-120`），iOS 模型未包含，Android 也不应依赖。

**FogStats**（`RustEtlBridge.swift:56-61`；Rust `bridge.rs:118-135`）：
```json
{ "version": 1, "tileCount": 123, "totalCells": 4567, "exploredAreaKm2": 1.187 }
```

**TrackRegionClassificationResult**（`RustEtlBridge.swift:194-197`；Rust `region.rs:125-130`）：
```json
{
  "trackRegions": [[rid, cellCount, firstTs, lastTs], ...],
  "visitedRegions": [CloudVisitedRegion, ...]
}
```
- 字段为 camelCase；数组内是 4 元整数。

**上传 meta body**（`CloudSyncStore.swift:18-23, 344-349`；`frontend/src/types/track.ts:152-157`）：
```json
{
  "track": CloudTrackMetadata,
  "tiles": [[tileKey, pointCount, firstTs, lastTs], ...],
  "trackRegions": [[rid, cellCount, firstTs, lastTs], ...],   // 可选，仅分类成功时出现
  "visitedRegions": [CloudVisitedRegion, ...]                 // 可选，仅分类成功时出现
}
```
- Swift `JSONEncoder` 默认省略 `nil` 的可选属性，因此分类失败时 `trackRegions`/`visitedRegions` 两个 key 都不存在。

**上传响应**（`UploadTrackResponse`，`CloudSyncStore.swift:25-29`）：`{"ok": true, "track": CloudTrackMetadata}` 或 `{"error": "..."}`；Worker 成功固定返回 `{ok:true, track}`（`worker/index.ts:773`），各错误分支返回 `{error}` 并带 400/404（`614-631, 854`）。

### 2.3 刷新云端数据 `refreshFromCloud(trackStore:)`（`CloudSyncStore.swift:183-233`）

前置：`guard auth.isSignedIn`；`guard !isRefreshing`（并发调用直接返回，不排队）；置 `isRefreshing = true`、`syncError = nil`，`defer` 复位（`184-188`）。

1. `(baseUrl, _) = try await auth.validAccessToken()`（可能先触发刷新）；拼出 `/api/bootstrap` 与 `/api/fog` URL（`191-195`）。
2. `GET /api/bootstrap`：`Accept: application/json`，超时 30 s；非 2xx → `CloudSyncError.httpError(status, body 前 200 字节)`；解码失败抛出解码错误（由外层 catch 写入 `syncError`）。
3. 覆盖内存：`stats`、`tracks`、`visitedRegions`，`rebuildRegionHandle()`（新建 `RegionRendererHandle`，`regionRevision &+= 1`），`saveBootstrapCache(decoded)`（写 `CloudCache/bootstrap.json`），并调用 `trackStore?.reconcileWithCloudTracks(decoded.tracks)`（`205-211`）。
4. `GET /api/fog`：超时 45 s；若本地 `cachedFogEtag` 非空且 `cachedFogBytes` 非空，加 `If-None-Match: <etag>`（`214-218`）。
   - `304` → 不改动本地缓存（`220-221`）；
   - `2xx` → `newEtag = resp.value(forHTTPHeaderField: "ETag")`，`saveFogCache(fogData, etag: newEtag)`（写二进制、etag 文件、重建 `FogRendererHandle`、`fogRevision &+= 1`；`222-224, 167-179`）；
   - 其它状态码 → `CloudSyncError.httpError(status, "获取迷雾数据失败")`（`225-227`）。
5. 成功：`lastSyncedAt = Date()`（`229`）。任何一步抛错都被外层 `catch` 捕获并 `syncError = error.localizedDescription`（**不抛出**，`230-232`）；注意：若 bootstrap 成功而 fog 失败，前一步的内存与 bootstrap.json 已更新，`lastSyncedAt` 不更新。

调用时机：登录成功后立即调用（`ToolsView.swift:185`）；App 首次显示且已登录时调用一次（`RootTabView.swift:60-63`）；「刷新云端数据」按钮（`ToolsView.swift:129-145`）；Explore 页面刷新按钮/切回前台等（`ExploreMapView.swift:409-427`）。

### 2.4 迷雾包 FGP1（`GET/PUT /api/fog`）

- 文件字节布局（`traceveil-etl/src/fog.rs:17, 217-244, 246-306`）：
  - Header 16 B：`magic="FGP1"` (4B)、`version: u32 LE`（=1）、`tile_count: u32 LE`、`total_cells: u32 LE`（`225-228`）；
  - Directory：`tile_count × 8 B`，每项 `tx: u16 LE`、`ty: u16 LE`、`visit_count: u16 LE`、`cell_count: u16 LE`（`232-237`）；
  - Bitmask 区：`tile_count × 512 B`，顺序与 directory 一致，元素按 `tile_key = (tx<<16)|ty` 升序（BTreeMap 遍历序，`232, 239`；`encode_tile_key` 见 `coord.rs:80-82`）。
  - 每个 512 B 是一个 Z15 瓦片内 64×64 的 Z21 子格位图：`bit_idx = ly*64 + lx`，`byte = bit_idx >> 3`，`bit = bit_idx & 7`（`fog.rs:109-110`）。
- 空迷雾包 = 16 B：`46 47 50 31 | 01 00 00 00 | 00 00 00 00 | 00 00 00 00`（`worker/index.ts:33-39, 276-283`）；iOS `FogRendererHandle` 对空数据调用 `tv_fog_handle_new(nil, 0)` 得到空包统计（`RustEtlBridge.swift:207-225`）。
- 校验（`fog.rs:246-266`）：`len >= 16`（否则视为空包返回 `FogPack::empty()`）、magic 必须为 FGP1（否则错误 `"Invalid FGP1 fog pack header"`）、长度必须 ≥ `16 + tile_count*(8+512)`（否则 `"Truncated fog pack: expected N bytes, got M"`）。
- 统计重算（`fog.rs:60-72`）：逐瓦片 popcount→`cell_count`；`total_cells` 累加；面积 `Σ cell_count * cell_area_km2_at_tile_y(ty, 21, 15)`；`explored_area_km2` 四舍五入 3 位小数（`(x*1000).round()/1000`）；`tile_count = tiles.len()`。`decode_fog_pack` 用 directory 的 `cell_count` 计算面积，`total_cells` 用 header 值（`284-304`）。
- 渲染/合并逻辑见 §5 的 Rust 功能列表与 §4.6。
- 服务端 `GET /api/fog`（`worker/index.ts:275-314`）：无对象时返回空 FGP1 header（`278-283`）；`If-None-Match` 等于 R2 对象 `httpEtag` → `304`（`286-289`）；否则 200，`Content-Type: application/octet-stream`、`Cache-Control: private, max-age=300`、`ETag`；若请求 `Accept-Encoding` 含 `gzip` 则用 `CompressionStream("gzip")` 压缩并设 `Content-Encoding: gzip`（`291-313`）。
- 服务端 `PUT /api/fog`（`worker/index.ts:510-534`，**iOS 不调用**，供 Web 全量重建迷雾用）：body ≥16 B 且前 4 字节 `FGP1`，覆盖写 R2 `fog/global-fog.bin`，返回 `{ok:true, visitedTilesZ15: u32@8, exploredCellsZ21: u32@12}`。
- `saveFogCache` 细节（`CloudSyncStore.swift:167-179`）：总是更新内存 `cachedFogBytes`、重写 `global-fog.bin`、重建 `FogRendererHandle`；`etag` 非空则写 `fog.etag` 并设 `cachedFogEtag`，否则删除 `fog.etag` 且 `cachedFogEtag = nil`。**入库上传后调用 `saveFogCache(mergedFog, etag: nil)`（`395`），会主动清掉 ETag**，因此下次刷新必然重新下载完整 fog。

### 2.5 云入库 `ingestLocalTrack(_:trackStore:)`（`CloudSyncStore.swift:237-400`）

前置：`guard auth.isSignedIn else throw CloudAuthError.notSignedIn`；`ingestingRecordIds.insert(record.id)`；`syncError = nil`；`defer` 移除 id，若集合空则 `activeIngestStage = nil`（`238-246`）。

**阶段 1（后台线程 `Task.detached`）**（`252-284`）：
1. `activeIngestStage = "Rust 正在解析、压缩并光栅化轨迹…"`；
2. 读取 `trackStore.rawURL(for: record)` 的**原始文件字节** `rawData`；`fileName = record.sourceName`（BLE 目录项名字，非本地 rawFilename）；
3. `isGpsl0 = TrackCodec.isGpsl0(rawData)`（前 5 字节 `GPSL0`，`GpzCodec.swift:41-45`）；
4. `points = try TrackCodec.decodeTrack(rawData)`；**若为空抛 `CloudSyncError.emptyTrack`（"轨迹中无有效坐标点"）**（`266-268`）；
5. `gpsl0Bytes = isGpsl0 ? rawData : try RustEtlBridge.encodeGpsl0V3(points)`；**若源文件已是 GPSL0 则原样复用**（不重编码）（`269`）；
6. `summary = try RustEtlBridge.computeSummary(points)`（`270`）；
7. `trackTilesBin = try RustEtlBridge.rasterizeTrackFogBin(points)`（Z15/Z21 TrackTiles 二进制，格式见 §5.3）；`tileHeaders = parseTrackTileHeaders(trackTilesBin)`（`271-272`）；
8. `inferred = Self.inferTrackIdentity(fileName: fileName, points: points)` → `(id, date, title)`（`273`，算法见 2.5.1）。

**阶段 2：拉取最新迷雾**（`286-290`）
- `(baseUrl, _) = try await auth.validAccessToken()`；`freshFog = try await fetchFreshFogBytes(baseUrl:)`：`GET {baseUrl}/api/fog`，`cachePolicy = .reloadIgnoringLocalCacheData`，超时 45 s，**不带 If-None-Match**，非 2xx 抛 `httpError(status, "拉取最新迷雾失败")`（`471-483`）。空响应体合法（新站点无迷雾）→ 后续 merge 以空 base 生成新包（`bridge.rs:49-53`）。
- `alreadyExistsInCloud = tracks.contains { $0.id == etl.trackId }`（`290`）——用于“重入库”时不重复累加访问计数。

**阶段 3：合并迷雾**（`292-299`）
- `activeIngestStage = "正在合并 Z15/Z21 全局迷雾…"`；
- `mergedFog = try RustEtlBridge.mergeFogPack(baseFog: freshFog, trackTilesBin: etl.trackTilesBin, incrementVisitCount: !alreadyExistsInCloud)`：解码 `freshFog`（空则空包），解码 track tiles，对每个瓦片 `visit_count += 1`（若 inc；u16 饱和）并 OR 位图，`recompute_stats`，重新编码 FGP1（`fog.rs:193-215`、`bridge.rs:44-57`、`ffi/src/lib.rs:313-334`）。

**阶段 4：尽力而为的行政区分类**（`301-317, 591-636`）
- 仅当 `!etl.tileHeaders.isEmpty`；`activeIngestStage = "正在匹配全球行政区划…"`；
- `bestEffortClassifyRegions(baseUrl:, trackStartTime: summary.startTime, trackEndTime: summary.endTime, trackTilesBin:, tileHeaders:, existingVisited: self.visitedRegions)`，内部：
  1. `fetchRegionsMetaData(baseUrl:)`：若 `CloudCache/regions-meta.json` 存在且 `> 64` 字节直接返回它（**不重新下载**）；否则 GET `/api/regions/meta`（超时 30 s），2xx 且 `> 64` 字节才写缓存并返回，否则返回 `nil` → 分类跳过（`485-499`）；
  2. `fetchMvtVersion(baseUrl:)`：内存 `cachedMvtVersion` 命中直接返回；否则 GET `/api/regions/tiles/version`（超时 10 s），2xx 且 `version` 非空才缓存并返回，否则回退 `"v1"`（`501-514`）；
  3. 将 Z15 tile headers 按父 Z10 瓦片分组：`x10 = tx15 >> 5`、`y10 = ty15 >> 5`、`z10Key = (x10<<16)|y10`（`602-609`）；
  4. 对每个父瓦片 `fetchMvtTile(z:10, x:x10, y:y10)`（`586-589`）→ 实为 `fetchRegionMvtTile(z:10, x:x10, y:y10)`；为空跳过；否则 `RustEtlBridge.classifyMvtTile(mvtData:, z15Keys:)` 得到 `(tileKey, rid)` 对，写入 `tileKeyToRid`（`612-623`）；
  5. 若 `tileKeyToRid` 为空返回 `nil`；否则后台线程调用 `RustEtlBridge.classifyTrackRegions(trackStartTime:trackEndTime:trackTilesBin:tileKeyToRid:metaFileData:existingVisited:)`，内部 `try?` 吞掉错误（`625-635`）；
  6. 成功 → `trackRegionsOut = classified.trackRegions`、`visitedRegionsOut = classified.visitedRegions`；任何失败/异常都不影响上传（`304-317` 的 `if let`）。
- 区域分类算法本身在 Rust（见 §5.2），Android 只要照搬调用顺序即可。

**阶段 5：构造并发送 multipart**（`319-390`）
- `activeIngestStage = "正在上传至云端…"`；`nowSec = Int(Date().timeIntervalSince1970)`；
- 构造 `CloudTrackMetadata`（`322-342`）：`id=etl.trackId`、`date=etl.date`、`title=etl.title`、`source_file=fileName`、`point_count/distance_m/duration_s/elev_gain_m/min_ele/max_ele/start_time/end_time/min_lat/max_lat/min_lon/max_lon` 全部来自 `summary`（Rust 输出字段一一对应）、`r2_key="d1://track_blobs/\(id)"`、`overview_coords=summary.overviewCoords`、`created_at=nowSec`。
- `metaBody = UploadMetaBody(track:, tiles: tileHeaders.map{ [tileKey, pointCount, firstTs, lastTs] }, trackRegions: trackRegionsOut, visitedRegions: visitedRegionsOut)`；`metaJson = JSONEncoder().encode(metaBody)`（`344-350`）。
- multipart 边界：`"----TraceveilIOS" + UUID().uuidString 去掉 "-"`（`352`）；字段写入格式（`354-367`）：
  - 每段以 `--<boundary>\r\n` 开始；
  - `Content-Disposition: form-data; name="<name>"`；有 filename 时追加 `; filename="<filename>"`；
  - 可选 `Content-Type: <ct>`；空行 `\r\n`；正文 `data`；结尾 `\r\n`；最后 `--<boundary>--\r\n`；
  - 字段依次为：
    1. `gpsl0`，filename `"\(etl.trackId).gpsl0"`，Content-Type `application/octet-stream`，内容 `gpsl0Bytes`（`369`）；
    2. `meta`，**无 filename、无 Content-Type**，内容 `metaJson`（`370`）；
    3. `fog`，仅当 `mergedFog.count >= 16`，filename `"global-fog.bin"`，Content-Type `application/octet-stream`，内容 `mergedFog`（`371-373`）。
  - Android 用 OkHttp `MultipartBody.Builder().setType(MultipartBody.FORM)` 时注意 `meta` 部分不要带 `Content-Type`，或手工拼 body 以保证与 Worker `request.formData()` 兼容（Worker 只按字段名取 `gpsl0`/`meta`/`fog`，见 `worker/index.ts:609-612`；`meta` 必须被解析成 string，`gpsl0` 必须作为 File/Blob，见 `614-626`）。
- 请求：`POST {baseUrl}/api/tracks/upload`，头 `Content-Type: multipart/form-data; boundary=...`、`Accept: application/json`，`httpBody = body`，超时 120 s，走 `auth.authorizedData(for:)`（`376-386`）。
- 非 2xx → `CloudSyncError.httpError(status, 响应体前 240 字节)`（`387-389`）；解析 `UploadTrackResponse`；`finalTrack = parsed.track ?? trackMeta`（`390-391`）。

**阶段 6：立即更新本地状态**（`393-399`）
- 尽力缓存：`etl.gpsl0Bytes` 写入 `CloudCache/tracks/<finalTrack.id>.gpsl0`（`try?`，`394`）；
- `saveFogCache(mergedFog, etag: nil)`（`395`，清 ETag，见 2.4）；
- `upsertTrackLocally(finalTrack, updatedRegions: visitedRegionsOut)`（`396`）：按 `id` 替换或追加 `tracks`，排序规则与 `/api/bootstrap` 一致（`date` 降序，其次 `start_time` 降序，`641-645`）；若 `updatedRegions` 非空：以 `rid` 合并进现有 `visitedRegions`（同 rid 覆盖），按 `level ASC, heat DESC, exploredAreaKm2 DESC` 排序，`rebuildRegionHandle()`（`647-658`）；重新计算 `stats`：`trackCount`、`totalPoints`、`totalDistanceM = round(Σ distance_m)`、`totalDurationS`、`totalElevGainM = round(Σ elev_gain_m)`、`firstDate/lastDate`（`dates.sorted()` 首尾）、`visitedTilesZ15 = fogHandle.stats.tileCount`、`exploredCellsZ21 = fogHandle.stats.totalCells`、`exploredAreaKm2 = fogHandle.stats.exploredAreaKm2`（`660-672`）；写回 `bootstrap.json`（`674`）；
- `trackStore.markUploaded(recordId: record.id, cloudTrackId: finalTrack.id)` → 设 `uploadedTrackId`、`uploadedAt = now`，写回 `Tracks/index.json`（`397`；`LocalTrackStore.swift:128-133`）；
- `lastSyncedAt = Date()`，返回 `finalTrack`（`398-399`）。

#### 2.5.1 轨迹身份推断（`CloudSyncStore.swift:677-712`）

`inferTrackIdentity(fileName:points:) -> (id, date, title)`，输入 `fileName = record.sourceName`（蓝牙文件名）：
1. `base = fileName` 去掉结尾 `\.(gpx|gpz|gpsl0|gl0)$`（忽略大小写正则，`687`）；
2. `date` 初始空；在**完整 `fileName`**（不是 base）上匹配 `(\d{4})[-_]?(\d{2})[-_]?(\d{2})`，命中则 `date = "\(Y)-\1-\(M)-\(D)"`（不校验合法性，`689-695`）；
3. 若仍为空且 `points.first.timestamp > 0`：`Date(timeIntervalSince1970: firstTs + 8*3600)`，在 UTC 日历下格式化为 `yyyy-MM-dd`（即**固定按 UTC+8 推算本地日期**，不跟随设备时区，`696-703`）；
4. 若仍为空：当前时间 `yyyy-MM-dd`（设备本地时区，`704-709`）；
5. `title = (date 非空 && base 去掉 "-" 后包含 date) ? date : base`（`710`）；
6. `id = sanitizeTrackId(base)`：
   - 去扩展名（同上）→ 小写 → 把连续的 `[^a-z0-9_-]` 替换为单个 `-` → 去掉首尾 `-`；
   - 结果为空则 `"track-\(当前 Unix 秒)"`（`677-684`）。
   - 例：`我的轨迹_2025-05-03.gpz` → 去扩展名 `base="我的轨迹_2025-05-03"` → 小写不变 → 正则 `[^a-z0-9_-]+` 把连续 4 个汉字 `我的轨迹` 替换为单个 `-`，得到 `"-_2025-05-03"` → 去掉首尾 `-` 得 id `"_2025-05-03"`。**注意：与 Worker 侧 `sanitizeTrackId` 的字符集 `[a-z0-9_.-]`（允许 `.`）不同**（`worker/index.ts:51-58`）。iOS 生成 id 后上传时 Worker 会再次 `sanitizeTrackId(rawTrack.id)`，且 `r2_key` 随之重写（`633-640`）；若 Worker 清洗改变 id，响应里的 `track.id` 与 iOS 本地 `etl.trackId` 可能不同——iOS 用响应的 `finalTrack.id` 写缓存、标记已上传（`391-397`）。Android 必须同样以**响应返回的 `finalTrack.id`** 为准。

#### 2.5.2 `ingestAllPending(trackStore:)`（`CloudSyncStore.swift:402-417`）

- 待入库集合：`trackStore.tracks.filter { !$0.isUploaded }`（`uploadedTrackId == nil`，`LocalTrackStore.swift:27-29`）；
- **串行**逐条 `ingestLocalTrack`；成功 `succeeded += 1`，失败 `failed += 1` 并记录 `lastErr = error.localizedDescription`，继续下一条；返回 `(succeeded, failed, lastErr)`；
- UI（`FilesView.swift:482-517`）：全部成功显示「全部入库完成：成功 N 条轨迹」；有失败显示「入库完成：成功 N 条，失败 M 条（<lastErr>）」。单条入库按钮在 `!ingestingRecordIds.isEmpty` 时全局禁用；正在入库的条目显示「入库中」（`FilesView.swift:350-371`）。已上传的条目仍可点「重新入库」（再次 `ingestLocalTrack`，`isUploaded` 仅改变按钮文案/颜色，`359-361`）。

### 2.6 按需下载轨迹点 `loadCloudTrackPoints(trackId:)`（`CloudSyncStore.swift:421-445`）

1. `safeId = trackId` 删除所有不在 `[a-zA-Z0-9_.-]` 的字符（正则替换为空串，`422`）；
2. 本地缓存 `CloudCache/tracks/<safeId>.gpsl0` 存在且非空 → 后台线程 `TrackCodec.decodeTrack(cached)` 返回（`423-428`）；
3. 否则 `(baseUrl, _) = try await auth.validAccessToken()`；`encodedId = safeId` 做 URL path 允许字符 percent-encode；`GET {baseUrl}/api/tracks/\(encodedId)/gpsl0`，超时 30 s，走 `authorizedData`（`430-437`）；
4. 非 2xx → `CloudSyncError.httpError(status, "下载轨迹详情失败")`（`438-440`）；
5. `try? data.write(to: localFile, options: .atomic)` 缓存（`441`）；后台线程 `TrackCodec.decodeTrack(data)` 返回 `[GpsPoint]`（`442-444`）。

服务端该端点（`worker/index.ts:449-468`）：`safeId = decodeURIComponent(id)` 后删除 `[^a-zA-Z0-9_.-]`；查 D1 `SELECT data FROM track_blobs WHERE track_id = ?`；无 → 404 JSON `{"error":"Track archive not found"}`；有 → 200 `application/octet-stream`，`Cache-Control: private, max-age=86400`。

### 2.7 空间查询 `querySpatial(wgsLat:wgsLon:radiusTiles:)`（`CloudSyncStore.swift:447-467`）

1. `keys = RustEtlBridge.z15TileKeysAround(lat: wgsLat, lon: wgsLon, radiusTiles: radiusTiles)`（默认 1，iOS 调用处固定传 1，`ExploreMapView.swift:1268`）；空则返回 `[]`；
2. `POST {baseUrl}/api/query-spatial`，头 `Content-Type: application/json`、`Accept: application/json`，体 `{"tileKeys":[<keys>]}`，超时 20 s，`authorizedData`；
3. 非 2xx → `CloudSyncError.httpError(status, "空间查询失败")`；
4. 解码 `SpatialQueryResponse { matches: [SpatialQueryMatch] }` 返回 `matches`。

`z15TileKeysAround(lat:lon:radiusTiles:)`（`RustEtlBridge.swift:640-660`，与 `coord.rs:61-68` 一致）：
- `clampedLat = clamp(lat, -85.05112878, 85.05112878)`；`n = 2^15 = 32768`；
- `fx = ((lon + 180.0) / 360.0) * n`；`latRad = clampedLat * π / 180`；`fy = (1.0 - log(tan(latRad) + 1.0 / cos(latRad)) / π) * 0.5 * n`；
- `cx = clamp(floor(fx), 0, 32767)`、`cy = clamp(floor(fy), 0, 32767)`；`r = clamp(radiusTiles, 0, 4)`；
- 对 `dx ∈ [-r, r]`、`dy ∈ [-r, r]`：`tx = (cx + dx + 32768) & 0x7FFF`（**x 方向环绕**）；`ty = cy + dy`，仅当 `0 <= ty < 32768` 保留；key = `(tx << 16) | ty`（存入 `[Int]`）。
- 服务端（`worker/index.ts:536-600`）：`tileKeys` 去重、非负整数、最多 `MAX_QUERY_TILES = 1600`（`32-33, 544-551`）；空 → `{"matches":[]}`；按 80 个一组查 D1 `SELECT track_id, SUM(point_count) AS matched_points, MIN(first_ts) AS first_ts, MAX(last_ts) AS last_ts FROM track_tiles WHERE tile_key IN (...) GROUP BY track_id`，跨组按 `track_id` 聚合（`matchedPoints` 相加、`firstTs` 取最小、`lastTs` 取最大）；最后按 `firstTs` 降序返回（`557-599`）。无效 JSON → 400 `{"error":"Invalid JSON body"}`。

### 2.8 行政区 MVT 瓦片拉取与缓存（`CloudSyncStore.swift:39-57, 501-584`）

- 内存缓存 `NSCache<NSString, NSData>`，`countLimit = 256`（`39-44`）；key 为 `"\(z)_\(x)_\(y)"`（clamp 后的 z）；只存 MVT 原始字节或空 `Data()`（`50-56, 544-575`）。
- `cachedRegionMvtTileSync(z:x:y:) -> Data?`（`517-522`）：供渲染队列同步读；先 clamp z 到 `0...10`，`maxIdx = (1 << z) - 1`，x/y 越界直接返回 `Data()`；命中返回缓存字节，未命中返回 `nil`。
- `fetchRegionMvtTile(z:x:y:) async -> Data`（`526-584`）：
  1. `clampedZ = clamp(z, 0, 10)`，`maxIdx = (1 << clampedZ) - 1`；越界 → `Data()`；
  2. 内存命中返回；否则若 `inFlightMvtTasks[key]` 存在等待同一 `Task` 并返回（并发去重，`531-537, 580-583`）；
  3. 新建任务：先尝试磁盘缓存文件 `mvtCacheDir/<verPrefix>_<clampedZ>_<x>_<y>.mvt`，`verPrefix = (cachedMvtVersion ?? "v1")` 经 `[^a-zA-Z0-9._-]` → `_` 清洗（`540-546`）；
  4. 未命中：要求 `auth.isSignedIn` 且 `validAccessToken()` 成功，否则返回空（离线无缓存 → 空）；`version = await fetchMvtVersion(baseUrl:)`；再查 `mvt/<safeVer>_<z>_<x>_<y>.mvt`（`548-557`）；
  5. 仍无：`GET {baseUrl}/api/regions/tiles/\(clampedZ)/\(x)/\(y).mvt`，超时 20 s，`authorizedData`；网络异常 → 空（`559-566`）；
  6. `204` 或 `404` → 写空文件缓存、内存存空 `Data()`、返回空（`567-571`）；
  7. `2xx` 且非空 → 写缓存文件、内存缓存、返回数据；其它情况返回空（`572-577`）。
- 服务端瓦片（`frontend/src/worker/regionTiles.ts:14-16, 181-291`）：路径正则 `^/api/regions/tiles/(?<z>\d+)/(?<x>\d+)/(?<y>\d+)\.mvt$`；来自 R2 `regions/global-regions.pmtiles`（PMTiles）；仅 GET/HEAD；`z < minZoom || z > maxZoom` 或 PMTiles 无数据返回 404/204 空体；有数据返回 MVT（`application/x-protobuf`，可能 `Content-Encoding: gzip`，带 CORS `*` 与 `?v=` 版本缓存头）；`/api/regions/tiles/version` 返回 `{"version":"<etag 去非字母数字取前12>","uploaded":"<ISO>"}`，无归档时 404 `{"error":"global-regions.pmtiles not found"}`（`42-44, 155-179`）。`/api/regions/tiles.json` 返回 TileJSON（iOS 不用）。
- `fetchRegionsMetaData` 见 2.5 阶段 4；`/api/regions/meta` 服务端返回 R2 `regions/regions-meta.json.gz` 解压后的 JSON（`worker/index.ts:316-359`）。

### 2.9 服务端其他端点（iOS 不调用，供完整性/排障）

| 方法 路径 | 位置 | 说明 |
|---|---|---|
| `PUT /api/fog` | `worker/index.ts:510-534, 813-815` | 覆盖 R2 迷雾包（见 2.4） |
| `PUT /api/regions/visited` | `worker/index.ts:361-407, 827-829` | body `{visitedRegions?: [...], trackRegions?: [[rid,trackId,cellCount,firstTs,lastTs],...]}`；`visitedRegions` 全表替换（`DELETE FROM visited_regions` + 分批 INSERT OR REPLACE，5 行/批），`trackRegions` 若提供则全表替换（`DELETE FROM track_regions`，15 行/批）；返回 `{ok:true, count}`；无效 JSON → 400 `{"error":"Invalid JSON body"}` |
| `GET /api/regions/tracks?rids=1,2` | `worker/index.ts:409-437, 830-832` | 最多 80 个去重正整数 rid；返回 `{trackIds:[...]}`（按 `last_ts DESC`）；空/无有效 rid 返回 `{trackIds:[]}` |
| `GET /api/tracks/all-gpsl0` | `worker/index.ts:470-508, 836-838` | 全量轨迹包：`[count:u32 LE]` + 每项 `[idLen:u16 LE][id UTF8][dataLen:u32 LE][data bytes]`，按 `track_id ASC`；iOS 不用（Web 重建迷雾用） |
| `DELETE /api/tracks/{id}` | `worker/index.ts:776-790, 848-851` | 删 `track_tiles`/`track_regions`/`track_blobs`/`tracks` 四表行；返回 `{ok:true, deletedId}`；iOS 无删除 UI |
| `/api/agent/*` | `worker/src/worker/agentApi.ts:1214-1278` | CLI/Agent 只读 API：`/api/agent/me`、`/stats`、`/tracks`、`/tracks/{id}`、`/tracks/{id}/gpsl0`、`/regions`、`/regions/{rid}`、`/spatial/nearby`(POST)、`/where`；带分页（见 2.10） |

### 2.10 分页与增量规则

- **iOS 侧使用的数据面端点没有任何分页/游标参数**：`/api/bootstrap` 一次性返回全部轨迹与全部已访问行政区；`/api/query-spatial` 一次性返回全部匹配；`/api/tracks/{id}/gpsl0` 是单文件二进制；`/api/regions/meta` 是一次性元数据；MVT 按瓦片 z/x/y 天然分片。Android 照搬“全量 bootstrap + 按需 MVT/track blob”即可。
- **增量下载规则**只有两处：
  1. `/api/fog` 用 ETag/`If-None-Match`/`304` 条件请求（`CloudSyncStore.swift:214-227`）；入库成功或任何无 ETag 的 fog 写入后会清空本地 ETag（`167-179, 395`）；
  2. 云端轨迹点按 `CloudCache/tracks/<id>.gpsl0` 磁盘缓存（`423-428`），MVT 按版本前缀+磁盘缓存+内存缓存（`540-576`），`bootstrap.json` 与 `regions-meta.json` 磁盘缓存（`121-141, 486-498`）。
- **增量合并规则**：
  - 本地上传每次都上传**完整**的 `meta.track`（`INSERT OR REPLACE` 语义）与完整 `gpsl0` blob；Worker 会先删该 `track_id` 的旧 `track_tiles` 与 `track_regions` 再写入新值（`worker/index.ts:706-743, 776-790` 的删除在上传时仅针对同 track）；
  - `visitedRegions` 是**增量返回的受影响行政区集合**，Worker 以 `INSERT OR REPLACE` 逐行 upsert、不删除其它行（`handleUploadTrack` → `appendVisitedRegionUpserts(..., replaceAll=false)`，`worker/index.ts:745-752, 159-212`）；iOS 本地同样按 `rid` 合并（`CloudSyncStore.swift:647-657`）；
  - `fog` 上传的是“**服务器最新 fog + 本轨增量**”的完整新包，不是纯增量（`286-299, 371-373`），避免覆盖别人的迷雾；
  - `visit_count` 仅当该 id 不在当前内存 `tracks` 中时 +1（`290, 296`）。
- **Agent API 分页**（Android 若要做“远程只读/CLI 式”能力可参考，iOS 主流程不需要）：`/api/agent/tracks` 默认 `limit=20`（1..100）、`offset=0`（0..100000），返回 `{total, limit, offset, truncated, tracks}`（`agentApi.ts:430-431, 560-566`）；`/api/agent/regions` 默认 `limit=50`（1..200），返回 `{total, limit, offset, truncated, regions}`（`691-692, 765-772`）；`/api/agent/spatial/nearby` `limit` 默认 20（1..100）（`787-788, 945-964`）。

### 2.11 同步状态与错误处理（Android 需对应的状态字段）

`CloudSyncStore` 的 `@Published` 状态（`CloudSyncStore.swift:61-73`）：

| 属性 | 类型 | 语义 |
|---|---|---|
| `stats` | `CloudBootstrapStats?` | 云端汇总（bootstrap 或本地 upsert 重算） |
| `tracks` | `[CloudTrackMetadata]` | 云端轨迹列表（bootstrap 或 upsert 后维护） |
| `visitedRegions` | `[CloudVisitedRegion]` | 已访问行政区 |
| `fogHandle` / `fogRevision` | 句柄 / Int | 迷雾渲染句柄与变更计数（每次重建 `&+= 1`） |
| `regionHandle` / `regionRevision` | 句柄 / Int | 行政区渲染句柄与变更计数 |
| `isRefreshing` | Bool | `refreshFromCloud` 进行中 |
| `lastSyncedAt` | `Date?` | 最近一次成功同步/入库；离线启动时= `bootstrap.json` 修改时间 |
| `activeIngestStage` | `String?` | 入库阶段中文文案（用于 UI 进度提示，文案见 2.5 各阶段） |
| `ingestingRecordIds` | `Set<UUID>` | 正在入库的本地记录 id |
| `syncError` | `String?` | 最近一次同步/入库错误文案；`refreshFromCloud` 开始与 `ingestLocalTrack` 开始都会清空 |

阶段文案完整列表：`"Rust 正在解析、压缩并光栅化轨迹…"`、`"正在拉取最新云端迷雾…"`、`"正在合并 Z15/Z21 全局迷雾…"`、`"正在匹配全球行政区划…"`、`"正在上传至云端…"`（`253, 287, 292, 305, 320`）。

`CloudSyncError`（`CloudSyncStore.swift:4-16`）：

| case | 文案 |
|---|---|
| `httpError(code, msg)` | 云端请求失败 (HTTP <code>): <msg> |
| `emptyTrack` | 轨迹中无有效坐标点 |
| `invalidResponse` | 云端返回数据格式异常 |

边界行为：
- `refreshFromCloud` 在未登录时静默返回；已刷新时并发调用被丢弃（`184-185`）；错误仅写 `syncError` 不抛出。
- `ingestLocalTrack` 可抛错（登录失效、读文件失败、解码失败、空轨迹、网络/HTTP/JSON 解码），由调用方（`FilesView`）显示「入库失败: …」；`ingestAllPending` 不抛错，汇总失败数与最后错误。
- `loadCloudTrackPoints`/`querySpatial` 抛错；`ExploreMapView` 在加载轨迹点失败时静默保留 overview 折线（`ExploreMapView.swift:1141-1152`），空间查询失败显示 `spatialQueryError`（`1257-1275`）；未登录时空间查询提示「请先登录云端账号再使用空间查询」。
- MVT/version/meta 抓取几乎全部“尽力而为”：网络错误返回空 `Data()`/`nil`，不向 UI 抛错（`485-514, 526-584`）。
- `auth.authorizedData` 刷新失败时抛出 `refreshFailed`/`tokenExchangeFailed` 等，由上层 `error.localizedDescription` 呈现。

### 2.12 离线缓存布局与生命周期（`CloudSyncStore.swift:83-165`）

根目录：`<Documents>/CloudCache/`（iOS `.documentDirectory`；`83-88`）。

```
CloudCache/
  bootstrap.json              # CloudBootstrapResponse（stats/tracks/regions），原子写
  global-fog.bin              # FGP1 迷雾包最新副本
  fog.etag                    # 纯文本 ETag（trim 空白后作为 If-None-Match）
  regions-meta.json           # GET /api/regions/meta 原始 JSON（>64B 才缓存）
  tracks/<safeId>.gpsl0       # 按需下载或入库时写入的 GPSL0 全量点
  mvt/<safeVer>_<z>_<x>_<y>.mvt  # 行政区 MVT 瓦片（空瓦片为 0 字节文件）
```

- `loadOfflineCache()`（`121-141`，`init` 末尾调用）：
  - 若 `bootstrap.json` 存在且可解码 → 恢复 `stats/tracks/visitedRegions` 并 `rebuildRegionHandle()`；
  - 若 `global-fog.bin` 存在且非空 → 填 `cachedFogBytes`、新建 `FogRendererHandle`、`fogRevision &+= 1`；
  - 若 `fog.etag` 存在 → 读取并 trim 作为 `cachedFogEtag`；
  - 若 `bootstrap.json` 存在 → `lastSyncedAt = 文件修改时间`（`137-140`）。
- `saveBootstrapCache`（`161-165`）：整包编码覆盖写 `bootstrap.json`（原子）。
- `clearOfflineCache()`（`143-159`）：删除整个 `CloudCache` 目录；`stats=nil`、`tracks=[]`、`visitedRegions=[]`、`cachedFogBytes=Data()`、`cachedFogEtag=nil`、重建空 `FogRendererHandle`/`RegionRendererHandle` 并递增两个 revision；清空内存 MVT 缓存并取消所有 in-flight MVT 任务；`lastSyncedAt=nil`、`syncError=nil`。仅在登出时由 UI 调用（`ToolsView.swift:150-151`）。

---

## 3. 本地轨迹库、文件格式与回放（LocalTrackStore.swift / GpzCodec.swift）

### 3.1 目录布局

`LocalTrackStore`（`ios/Traceveil/Core/LocalTrackStore.swift:32-46`）：

```
<Documents>/Tracks/                 # 首次访问 tracksDir 时自动创建
  index.json                        # [StoredTrackRecord] 的 JSON 数组（原子写）
  <safeBase>_<unixEpochSeconds>.<ext>   # 原始下载文件；ext ∈ {gpz, gpsl0, 或源扩展名}
  <safeBase>.gpx                    # 导出的 GPX 1.1 文本
```

- iOS 将 `Documents` 暴露给文件 App / iTunes：`Info.plist` 的 `UIFileSharingEnabled=true`、`LSSupportsOpeningDocumentsInPlace=true`（`ios/Traceveil/Info.plist:25-28`）。Android 对应使用应用私有 `filesDir/tracks`（不申请存储权限）；导出通过 SAF `ACTION_CREATE_DOCUMENT` 或 `FileProvider` 分享，不要求同样的可写公共目录。
- 文件删除/导出入口（`ios/Traceveil/Views/FilesView.swift:294-307` 菜单）：导出/分享 GPX、导出原始文件、删除本机缓存（`trackStore.delete(rec)`）。
- 路径/文件命名规则（`LocalTrackStore.swift:85-126`）：
  - `baseName = sourceName` 去扩展名（`deletingPathExtension`）；
  - `safeBase = baseName.replacingOccurrences(of: "/", with: "_")`（只替换 `/`，其他字符保留）；
  - `isGpsl0 = TrackCodec.isGpsl0(rawData)`（前 5 字节 `"GPSL0"`，`GpzCodec.swift:41-45`）；
  - `rawExt = isGpsl0 ? "gpsl0" : (sourceName 无扩展名 ? "gpz" : sourceName 的 pathExtension)`；
  - `stamp = Int(Date().timeIntervalSince1970)`；`rawFilename = "\(safeBase)_\(stamp).\(rawExt)"`；
  - 原始文件 `rawData.write(to: rawFile, options: .atomic)`（会抛错给调用方）；
  - `gpxName = "\(safeBase).gpx"`（**不含时间戳**；同名文件重复下载会覆盖前一份 GPX，而原始文件因时间戳不同保留两份；若两条记录同秒下载同名文件则原始文件也会互相覆盖）；
  - GPX 仅在解析出 `points` 非空时写出，否则 `gpxFilename = nil`。

### 3.2 StoredTrackRecord / TrackStats / PreviewCoord 模型与 JSON 编码

`StoredTrackRecord`（`LocalTrackStore.swift:10-30`，`Codable`）：

| 字段 | 类型 | 说明 / JSON 形态 |
|---|---|---|
| `id` | `UUID` | 新建记录时 `UUID()`；JSON 为大写带连字符的 UUID 字符串（Foundation 默认） |
| `sourceName` | `String` | 来自 BLE 目录项名（如 `2025-05-03_Shanghai.gpz`）；`displayTitle` = 去扩展名（`23-25`） |
| `rawFilename` | `String` | 见 3.1；`rawURL(for:) = tracksDir/rawFilename`（`66-68`） |
| `gpxFilename` | `String?` | 可空；编码时若为 `nil` 该 key 被省略 |
| `downloadedAt` | `Date` | **Foundation 默认日期策略**：JSON 为自 `2001-01-01T00:00:00Z` 起的秒数（Double）。Android 若要兼容读取 iOS 旧库，按 `2001-01-01T00:00:00Z` 基准换算；全新实现可自定 ISO-8601，但需放弃与 iOS 文件互通或做双读 |
| `rawByteCount` | `Int` | `rawData.count` |
| `isCompressedSource` | `Bool` | 实际语义是 `isGpsl0`（源文件为 GPSL0 即 true，GPZ 为 false）；字段名历史遗留 |
| `stats` | `TrackStats` | 见下 |
| `previewCoords` | `[PreviewCoord]` | `{ "lat": Double, "lon": Double }` 数组，最多 160 个（`4-8`） |
| `uploadedTrackId` | `String?` | 可空；成功入库后为云端返回的 `track.id` |
| `uploadedAt` | `Date?` | 可空；入库成功时间，或对账时用云端 `created_at` 构造 |

`TrackStats`（`GpzCodec.swift:17-24`，`Codable`）：`pointCount: Int`、`distanceMeters: Double`、`durationSeconds: UInt32`、`elevationGainMeters: Double`、`startTimestamp: UInt32?`、`endTimestamp: UInt32?`。

`isUploaded` = `uploadedTrackId != nil`（`LocalTrackStore.swift:27-29`）。

> 并发工作区已出现 `android/app/src/main/java/moe/mgt/traceveil/core/track/TrackModels.kt`，其中已定义 `PreviewCoord(lat, lon)`、`GpsPoint(timestamp: Long, lat1e7: Int, lon1e7: Int, alt1e1: Int)`、`TrackStats(pointCount, distanceMeters, durationSeconds: Long, elevationGainMeters, startTimestamp: Long?, endTimestamp: Long?)`（`@Serializable`，字段名与 iOS 同名）；实现 `StoredTrackRecord`/索引时应直接复用这些类型，并注意 Kotlin `Long` 时间戳与 iOS `UInt32` 的取值约束（0..4294967295）。

`index.json` 读写（`LocalTrackStore.swift:48-64`）：
- `loadIndex()`：读取并解码 `[StoredTrackRecord]`，失败（不存在/损坏）→ `tracks = []`；按 `downloadedAt` **降序**排序（`52-59`）；
- `persistIndex()`：`JSONEncoder().encode(tracks)` 原子写覆盖（`61-64`）。

### 3.3 保存下载 `saveDownloaded(sourceName:rawData:)`（`LocalTrackStore.swift:84-126`）

步骤（`@discardableResult`，可抛错）：
1. 按 3.1 计算 `safeBase`/`rawExt`，写原始文件；
2. `points = try TrackCodec.decodeTrack(rawData)`（`GpzCodec.swift:48-54`：空数据抛 `emptyInput`；`isGpsl0` 为 true → `decodeGpsl0`，可能抛 `gpsl0DecodeFailed(msg)`；否则 `decodeGpz`，**GPZ 解码异常被吞掉，返回已解出的前缀或空数组**，`106-108` + `RustEtlBridge.swift:467-503`）；
3. `stats = TrackCodec.computeStats(points)`（3.4）；
4. 若 `points` 非空，生成 GPX 字符串 `TrackCodec.toGpxString(points: points, title: safeBase)` 写 `Tracks/<safeBase>.gpx`（UTF-8），记录 `gpxFilename`；否则 `nil`（`99-106`）；
5. `preview = Self.downsamplePreview(points, maxCount: 160)`（3.5）；
6. 构造 `StoredTrackRecord(id: UUID(), sourceName:, rawFilename:, gpxFilename:, downloadedAt: Date(), rawByteCount: rawData.count, isCompressedSource: isGpsl0, stats:, previewCoords: preview, uploadedTrackId: nil, uploadedAt: nil)`；
7. `tracks.insert(record, at: 0)`（新记录置顶）并 `persistIndex()`；返回 record（`109-125`）。

### 3.4 统计 `TrackCodec.computeStats`（`GpzCodec.swift:110-136`）

- `points` 为空 → 全零 + `startTimestamp:nil, endTimestamp:nil`。
- 优先 `RustEtlBridge.computeSummary(points)`（`RustTrackSummary`，见 5.2），映射为 `TrackStats(pointCount: summary.pointCount, distanceMeters: summary.distanceM, durationSeconds: UInt32(max(0, summary.durationS)), elevationGainMeters: summary.elevGainM, startTimestamp: UInt32(max(0, summary.startTime)), endTimestamp: UInt32(max(0, summary.endTime)))`（`114-123`）。
- Rust 调用失败时的 Kotlin 应对齐兜底（`124-135`）：`pointCount = points.count`、`distanceMeters = 0`、`durationSeconds = last.timestamp >= first.timestamp ? last.timestamp - first.timestamp : 0`、`elevationGainMeters = 0`、`startTimestamp = first.timestamp`、`endTimestamp = last.timestamp`（注意此处用首/尾点，而非 Rust 的 min/max）。

### 3.5 预览降采样 `downsamplePreview(_:maxCount:)`（`LocalTrackStore.swift:164-174`）

- 空 → `[]`；`count <= maxCount` → 全部点转 `PreviewCoord(lat, lon)`；
- 否则 `step = Double(count - 1) / Double(maxCount - 1)`；对 `i ∈ 0..<maxCount`：`idx = min(count - 1, Int((Double(i) * step).rounded()))`（四舍五入 `.toNearestOrAwayFromZero`，正数即 half-up），取 `points[idx]` 的 `lat/lon` 转 `PreviewCoord`。结果恰好 160 个（含首尾近似采样：首点 idx=0，末点 idx=count-1）。

### 3.6 云端对账 `reconcileWithCloudTracks(_:)`（`LocalTrackStore.swift:135-153`）

- 空云端列表直接返回；
- `byId = Dictionary(cloudTracks.map { ($0.id, $0) })`；`bySource = Dictionary(cloudTracks.map { ($0.source_file, $0) }, uniquingKeysWith: { a, _ in a })`（同一 `source_file` 保留第一个，即 `/api/bootstrap` 顺序中 date 最新者）；
- 对每条 `uploadedTrackId == nil` 的本地记录：
  - `candidateId = displayTitle.replacingOccurrences(of: "[^a-zA-Z0-9_.-]", with: "_", options: .regularExpression)`（逐字符替换，**不使用 `+`**；注意未转小写、未处理空格连字符等）；
  - `match = byId[candidateId] ?? bySource[record.sourceName]`；
  - 命中则 `uploadedTrackId = match.id`、`uploadedAt = Date(timeIntervalSince1970: TimeInterval(match.created_at))`，标记 `changed`；
- 有改动才 `persistIndex()`。
- 调用点：`refreshFromCloud` 在 bootstrap 解码后立即调用（`CloudSyncStore.swift:211`）。

### 3.7 删除 `delete(_:)`（`LocalTrackStore.swift:155-162`）

删除原始文件；若有 `gpxFilename` 删除 GPX；`tracks.removeAll { $0.id == record.id }`；`persistIndex()`。删除本地记录不影响云端。

### 3.8 GPX 1.1 导出（`GpzCodec.swift:138-176`）

- 仅 `&`、`<`、`>` 转义为 `&amp;`、`&lt;`、`&gt;`（按此顺序；**不转义引号**），用于 `<metadata><name>` 与 `<trk><name>`；
- `startIso` = 首点时间戳的 `ISO8601DateFormatter`（`formatOptions = [.withInternetDateTime]`，UTC，形如 `2025-05-03T08:00:00Z`，无小数秒）；空点列时用当前时间（`139-145`）；
- 逐点仅输出 `lat ∈ [-90, 90] && lon ∈ [-180, 180]` 的点；坐标 `String(format: "%.7f")`，海拔 `pt.altitudeM = alt1e1 / 10.0` 以 `%.1f`，时间同 ISO8601（`161-170`）；
- 完整模板（`147-175`，注意反斜杠转义在 Swift 字符串里）：
```xml
<?xml version="1.0" encoding="UTF-8" standalone="no" ?>
<gpx xmlns="http://www.topografix.com/GPX/1/1" xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance"
  xsi:schemaLocation="http://www.topografix.com/GPX/1/1 http://www.topografix.com/GPX/1/1/gpx.xsd"
  version="1.1" creator="Traceveil iOS">
  <metadata>
    <name>标题（转义后）</name>
    <time>首点ISO时间</time>
  </metadata>
  <trk>
    <name>标题（转义后）</name>
    <trkseg>
      <trkpt lat="31.2304000" lon="121.4737000">
        <ele>15.0</ele>
        <time>2025-05-03T08:00:00Z</time>
      </trkpt>
      ...
    </trkseg>
  </trk>
</gpx>
```
- 小数格式注意：iOS `String(format:)` 使用 POSIX locale（小数点 `.`），Android 必须用 `Locale.US` 格式化，避免地区化逗号。
- 参考：Web 端 `frontend/src/services/gpsCodec.ts:116-152` 与 `gpxConverter.ts:7-51` 生成同结构但 `creator="MGT GPS"`、标题未转义；导入端 `gpsCodec.ts:19-114` 的 GPX 解析规则（仅 Android 若支持“导入外部 GPX”才需要）：正则匹配 `<trkpt>`/`<rtept>`，跳过非有限/越界/`|lat|<1e-6 && |lon|<1e-6` 的点；无 `<time>` 时首点用 `fallbackDateIso T08:00:00Z`（默认 2025-05-03T08:00:00Z），后续每次 +2 s；随后按时间戳稳定排序（若乱序）并仅去除**相邻**完全相同的 `(ts, lat1e7, lon1e7)`；iOS 本地库没有 GPX 导入入口（`Info.plist` 的 `LSSupportsOpeningDocumentsInPlace` 仅用于文件共享展示，iOS 源码中无 `fileImporter`/`UIDocumentPicker`）。

### 3.9 GPZ 二进制格式（V1/V2，`docs/delta_compress_gpx.md:1-288` + `traceveil-etl/src/track.rs:69-338`）

**点结构**（小端，16 字节）：`u32 timestamp`、`i32 lat`、`i32 lon`、`i32 alt`（alt 单位固定 0.1 m = 1e1；V1 经纬度单位 1e5，V2 单位 1e7）。文件 = 若干 Data Block 顺序拼接，每块 `Header(1B) + Payload(变长)`；第一个数据块必须是 Full Block（`docs/delta_compress_gpx.md:77-95`）。

| Header 字节 | 类型 | 版本 | Payload |
|---|---|---|---|
| `0xFF` | Full Block | V1（经纬度 1e5） | 16 B 点结构原样（`delta_compress_gpx.md:111-118`） |
| `0x00..0x0F` | Delta Block | V1 | 低 4 位掩码 flags，按 ts/lat/lon/alt 顺序仅出现非零字段的 `varint_s32` 增量（`120-146`） |
| `0xFE` | Full Block | V2（经纬度 1e7） | 16 B 点结构（`148-155`） |
| `0x10..0x1F` | Delta Block | V2 | bit4=1；低 4 位掩码，同上增量协议（`157-170`） |

- Delta Header 位：`bit3=H_TS`（时间戳增量存在）、`bit2=H_LAT`、`bit1=H_LON`、`bit0=H_ALT`（`124-128, 161-166`）；无增量（值为 0）的字段不写且 bit=0；每个字段 `delta = current - previous`，解码 `current = previous + delta`（`139-146`）。
- `varint_s32`：先 ZigZag 再 LEB128。ZigZag 编码（32 位算术右移）：`u = ((n << 1) ^ (n >> 31)) as u32`；解码：`((u >> 1) as i32) ^ -((u & 1) as i32)`（`track.rs:42-49, 63`；`delta_compress_gpx.md:33-36`）。Varint 每字节低 7 位、最高位续位；最多 5 字节（`track.rs:51-67`）。
- **Rust 解码器的实际行为**（`track.rs:147-338`，与文档文字略有差异，以实现为准）：
  - 维护 `prev_v1`、`prev_v2` 与 `cur_ver`（`1` 或 `2`）；空输入 → `[]`；逐块循环直到 `offset >= len`；
  - `0xFF`：要求剩余 ≥16 B；读 16 B，按 `u32 LE ts / i32 LE lat / lon / alt`，**lat、lon 各 `wrapping_mul(100)`**（1e5→1e7），`cur_ver=1`，`prev_v1=pt`；`0xFE`：同上但 lat/lon 不乘，`cur_ver=2`，`prev_v2=pt`（`163-242`）；
  - `(header & 0xF0) == 0x00`（V1 Delta）：要求 `cur_ver==1` 且 `prev_v1` 存在；flags=`header&0x0F`；按位从 `prev_v1` 复制出点；时间戳增量 `wrapping_add(d as u32)`；纬度/经度增量 `wrapping_add(d.wrapping_mul(100))`；海拔 `wrapping_add(d)`（`243-281`）；
  - `(header & 0xF0) == 0x10`（V2 Delta）：要求 `cur_ver==2` 且 `prev_v2` 存在；经纬度/海拔直接 `wrapping_add(d)`（`282-320`）；
  - 其它 header 或版本不匹配/varint 截断：若本次解析未前进（`offset <= start_off`）则 `offset = start_off + 1` 跳 1 字节继续扫描；否则 `break` 停止。已成功解析出的点保留返回（`325-337`）。因此 **GPZ 解码不容错报错**：坏尾/坏块只会截断结果，FFI `tv_decode_gpz` 也不会返回错误（仅空指针输入会给出错误缓冲）。
- **Rust 编码器 `encode_gpz_v2`**（`track.rs:69-145`，iOS 仅在 `RustEtlBridge.encodeGpzV2` 测试/工具路径使用，云入库不调用）：
  - 常数 `FULL_BLOCK_INTERVAL = 64`（`track.rs:8`）、`INT32_MAX = 0x7FFF_FFFF`（`9`）；
  - 空数组 → 空 `Vec`；遍历点：第 0 个点写 Full Block V2（`0xFE` + 16 B LE），`prev=pt, delta_run=0`；
  - 之后每个点：若 `delta_run >= 64` → 写 Full Block V2，`prev=pt, delta_run=0`，继续；计算 4 个 `i64` 差值；若任一 `|delta| > 0x7FFF_FFFF` → 写 Full Block V2 并重置；否则 `flags`：`d_ts!=0 → 0x08`、`d_lat!=0 → 0x04`、`d_lon!=0 → 0x02`、`d_alt!=0 → 0x01`；写 `0x10 | flags`，按 ts、lat、lon、alt 顺序仅写非零差值的 zigzag varint（转成 `i32`）；`prev=pt; delta_run += 1`。
  - 四差值全为 0 时仍写 `0x10`（无 payload），解码重复上一点；即 **Full Block 出现在索引 0 及每个第 65 个点**（0, 65, 130, …）或大跳变/超界时。
- Rust FFI `tv_encode_gpz_v2` 返回 `make_bytes_ok(encoded)`（`gpsl0-ffi/src/lib.rs:239-261`）；`tv_decode_gpz` 返回 `[total:u32][status:u32][n:u32][t:n×i32][lat:n×i32][lon:n×i32][alt:n×i32]`（SoA，全部 LE；`208-236`）。iOS 侧解析见 `RustEtlBridge.swift:467-503`：`totalLen = ptr[0]`，`body = ptr[4..totalLen)`，`body[0]` 为 status，非 0 时 `body[4]` 为 msgLen、`body[8..8+msgLen]` 为 UTF-8 错误消息；成功时 `body[4] = n`，各数组偏移 `t=8, lat=8+4n, lon=8+8n, alt=8+12n`（相对 body）。

### 3.10 GPSL0 v3（云端与本地 `.gpsl0` 的统一格式）

完整逐位契约以 `docs/gpsl0_v3_format.md:1-298` 为准（v1 兼容见 `docs/gpsl0_format.md:1-390`；参考实现 `gpsl0/gpsl0-core/src/{container,pred,rangecoder,stream,v1,v2}.rs`）。实现要点：

- Magic 8 字节 `"GPSL0\0\0\0"`（`47 50 53 4c 30 00 00 00`；`gpsl0-core/src/container.rs:16`；`docs/gpsl0_v3_format.md:43`）；iOS/JS 以**前 5 字节 `"GPSL0"`** 判断是否 GPSL0（`GpzCodec.swift:41-45`；`frontend/src/services/gpsl0/index.ts:515-531`）。⚠ 不要使用 `traceveil-etl/src/track.rs:38-40` 的 `is_gpsl0_bytes`（它比较前 4 字节 `"GPL0"`，是未被引用的历史死代码，与实际 magic 不符）。
- 默认写档（`gpsl0-ffi/src/lib.rs:165-174`；`track.rs:371-380`；`docs/gpsl0_v3_format.md:14`）：`version=2`、`model_id=22`、`block_points=32768`、`sync_blocks=0`、`coord_quantum=Auto`、`alt_quantum=Auto`（FFI/Rust Auto 语义：`coord_quantum = gcd(所有 |lat|、|lon| 与 1e7)`，全零回退 1e7；`alt_quantum = gcd(所有 |alt| 与 10)`，全零回退 10；两者均**精确整除、逐点无损**；`gpsl0-core/src/lib.rs:108-126, 171-210`）。
  - 注：`EncodeOptions::default()` 是 `alt_quantum = Fixed(10)`（1 m 量化，有损 ≤0.5 m；`lib.rs:52-64`），但 `gpsl0_encode_v3`、WASM 默认（`frontend/src/services/gpsl0/index.ts:328-336`）与 `encode_gpsl0_default` 都用无损 Auto/10；Android 直接调 `gpsl0_encode_v3` 即与 iOS 完全一致。
- 容器（小端）：36 B `FileHeaderV2` + 变长差分 Varint `BlockIndexV2` + 连续块载荷（`docs/gpsl0_v3_format.md:28-56`）：
  - Header 36 B：`magic[8]`、`version:u16(=2)`、`flags:u16`、`coord_quantum:u32`、`n_points:u32`、`block_points:u32`、`sync_blocks:u16`、`alt_quantum:u8`、`model_id:u8(=22)`、`header_crc32:u32 = CRC32(bytes[0..28])`、`index_crc32:u32 = CRC32(bytes[36..index_end])`（`43-53`）。
  - `flags`：bit0 `tier0`（`coord_quantum==1`）、bit1 `has_alt`、bit2 `alt_damped`、bits3..4 `coord_mode`（0=Tn, 1=Naive, 2=Q1SpikeDamped, 3=D1）、bits5..15 必须为 0（`45`）。
  - `n_blocks = n_points==0 ? 0 : ceil(n_points/block_points)`，≤ 2^22（`55`）；索引项按块顺序：`start_ts`（块 0 为 u32；之后 `svarint(start_ts[b]-end_ts[b-1])`）、`dur = uvarint(end_ts - start_ts)`、`byte_length = uvarint(payload_len)`、`crc32_payload:u32`；`point_count` 隐式 `min(rem, block_points)`；`byte_offset[0] = index_end`，之后累加（`65-77`）。
  - 同步块 `sync(b) = b==0 || (sync_blocks>0 && b%sync_blocks==0)`；同步块载荷以 seed 开头（`t0:i32 LE`、`lat0:i32 LE`、`lon0:i32 LE`、`alt0:svarint`，均已除以各自 quantum；`point_count>=2` 时再接 `svarint(dt0, vlat0, vlon0, valt0)`）、概率表复位为 `2048`、自适应计数清零；非同步块继承前块全部状态且无 seed（`79-96`）。`sync_blocks=0` 时只有块 0 复位。编码从块内第 3 个点（`j=2`）开始，前两点由 seed 给出（`91-94`）。
  - 预测器与残差（`100-140`）、联合零标记与上下文（`144-241`）、12-bit 精确乘法 range coder 与双速概率更新（`245-259`）、错误分类（`263-275`）。iOS/Android 不应手写重实现，直接经 FFI 调 `gpsl0_encode_v3` / `gpsl0_decode`。
- 规范测试向量（`docs/gpsl0_v3_format.md:279-298`）：6 点输入 → 71 字节码流，`coord_quantum=100`、`alt_quantum=10`、`coord_mode=2`、`alt_damped=false`、`block_points=32768`、`n_blocks=1`、`header_crc32=0x01f14335`、`index_crc32=0x385fe14e`、`payload_crc32=0xf4ae6197`，hex：
  ```
  4750534c300000000200120064000000060000000080000000000a163543f1014ee15f38
  00f1536506199761aef4
  00f15365207c2f00645ab9001e02020200004e1a437f640000
  ```
- FFI 解码返回布局见 §5.3（`gpsl0_decode` 的 `pack_meta_and_track`）；iOS `TrackCodec.decodeGpsl0`（`GpzCodec.swift:56-104`）读取 `totalLen=ptr[0]`，`body=ptr[4..totalLen)`，`body[0]=status`；成功时 `nBlocks=body[32]`、`outPoints=body[52]`、`arraysStart=56+nBlocks*24`，SoA 四数组各 4 B LE（`t` 按 u32 读、`lat/lon/alt` 按 i32 读）。这与 `gpsl0-ffi/src/lib.rs:92-143` 完全一致（见 §5.3）。
- 错误类别（`gpsl0-core/src/error.rs:12-22`，`Display` 前缀 `"GPSL0: ..."`）：`Truncated`、`BadMagic`、`UnsupportedVersion(u16)`、`CrcMismatch`、`CorruptHeader`、`BadIndex`、`UnsupportedModel(u32)`、`BadWindow`、`InvalidInput`；触发条件见 `docs/gpsl0_v3_format.md:263-275`。
- 测试期望样例（`ios/TraceveilTests/RustEtlTests.swift:22-39`）：120 点经 `encodeGpsl0V3` → 解码点数一致、时间戳逐点相等、坐标误差 ≤ 1 个 quantum（该测试样例数据在 1e7 格点下量化；若输入为自然格点则严格无损）；`encodeGpzV2` 首尾点相等。

### 3.11 回放（Replay）数据与播放行为

- 选中项模型 `ActiveExploreTrack`（`ios/Traceveil/Views/ExploreMapView.swift:41-101`）：`id/title/date/distanceM/elevGainM/minLat/maxLat/minLon/maxLon/isLocalOffline/localRecord?/cloudTrack?`；
  - `fromCloud(track)`：直接用 `CloudTrackMetadata` 的 `id/title/date/distance_m/elev_gain_m/min_lat/max_lat/min_lon/max_lon`；
  - `fromLocal(rec)`：`id="local-"+rec.id.uuidString`、`title=rec.displayTitle`、`distanceM=stats.distanceMeters`、`elevGainM=stats.elevationGainMeters`；bbox 取自 `previewCoords` 的 min/max（空时回退 `lat=31.23, lon=121.47`）；`date`：若 `stats.startTimestamp > 0` 用设备本地时区格式 `yyyy-MM-dd`，否则用 `downloadedAt` 本地化日期。
- 进入回放：
  - 云端：点击轨迹列表 → `selectCloudTrack(tr)`（`1114-1153`）：`stopPlayback()`；`selectedTrack=fromCloud(tr)`；`selectedTrackPoints=nil`；`playbackIndex=0`；`isLoadingTrackPoints=true`；相机飞到 `[min_lat,max_lat,min_lon,max_lon]`（paddingFactor 1.45、minSpan 0.01）；后台 `try await cloudSync.loadCloudTrackPoints(trackId: tr.id)`，成功且仍选中同一 id 则赋点列并回到 `playbackIndex=0`；失败保留 overview 折线，结束 loading；
  - 本地：FilesView 卡片上「在探索地图回放」按钮（仅 `previewCoords.count >= 2` 显示，`FilesView.swift:315-333`）→ 回调设置 `pendingLocalReplay=rec` 并切到「探索」Tab（`RootTabView.swift:34-37`；`ExploreMapView.swift:327-340`）→ `selectLocalTrack(rec)`（`1155-1211`）：置状态，读取 `trackStore.rawURL(for: rec)` 并在后台 `TrackCodec.decodeTrack(data)` 得全量点；成功后用**全量点的 bbox** 设置相机（paddingFactor 1.45、minSpan 0.01），`playbackIndex=0`，结束 loading。
- 播放控制（`1221-1255`；UI `762-831`）：
  - `playbackSpeed` 初值 8；按钮在 `1 → 8 → 32 → 1` 间循环（`785`）；
  - `togglePlayback()`：播放中再按 → 停止；未播放：要求 `selectedTrackPoints.count >= 2`；若 `playbackIndex >= count-1` 先归 0；`isPlaying=true`；启动 `Task`：每 `50_000_000 ns`（50 ms）tick 一次；`next = playbackIndex + max(1, playbackSpeed)`；若 `next >= count-1` → `playbackIndex = count-1` 并 `stopPlayback()`（不循环），否则 `playbackIndex = next`；
  - 拖动条 `Slider(value: Double(playbackIndex), in: 0...Double(count-1))`，取整设置 `playbackIndex`（`819-825`）；当前点 `idx = clamp(playbackIndex, 0, count-1)`（`806`），`pts[idx]`；
  - 当前点显示：本地时间 `HH:mm:ss`、速度（相邻点 CLLocation 距离 / dt × 3.6，`dt>0`，`v<=350` 否则 0）、海拔 `%.0f m`（`808-831`）；
  - 离开页面 `.onDisappear { stopPlayback() }`（`346-348`）；切换选中轨迹先 `stopPlayback()`；
  - 回放仅使用全量 `[GpsPoint]`（云端为完整 GPSL0 解码结果；本地为 GPZ/GPSL0 解码结果），不使用 `overview_coords`；overview 仅用于未加载完成/离线失败时的折线底图。

---

## 4. 坐标转换与瓦片数学（CoordTransform.swift / coord.rs / coordTransform.ts）

### 4.1 原则

- GPZ / GPSL0 / GPX / overview / 云端迷雾位图全部是 **WGS-84**；GCJ-02（火星坐标）只在显示层转换：存储/导出永不变形（`CoordTransform.swift:6-7`；`RustEtlBridge.swift:37` overview 注释 "in WGS-84 [lon, lat]"）。
- 显示纠偏模式 `GcjCorrectionMode`（`CoordTransform.swift:8-30`）：rawValue `"auto"`（label「火星纠偏：自动」，short「纠偏:自动」）、`"on"`（「火星纠偏：开启」/「纠偏:开」）、`"off"`（「原始 WGS-84」/「WGS-84」）。持久化 key `traceveil.map.gcjMode`，默认 `auto`（`MapViews.swift:14`、`ExploreMapView.swift:113`）。

### 4.2 GCJ-02 正变换 `wgs84_to_gcj02(lat, lon, ignoreBounds=false)`（`CoordTransform.swift:56-95`；Rust `coord.rs:6-45`；TS `coordTransform.ts:3-66` 三处公式一致）

常量：`PI = π`；`a = 6378245.0`（Krasovsky 长半轴）；`ee = 0.00669342162296594323`（第一偏心率平方）。

```
outOfChina(lat, lon) = lon < 72.004 || lon > 137.8347 || lat < 0.8293 || lat > 55.8271

transformLat(x, y):
  ret = -100.0 + 2.0*x + 3.0*y + 0.2*y² + 0.1*x*y + 0.2*sqrt(|x|)
  ret += ((20*sin(6*x*π) + 20*sin(2*x*π)) * 2) / 3
  ret += ((20*sin(y*π) + 40*sin((y/3)*π)) * 2) / 3
  ret += ((160*sin((y/12)*π) + 320*sin((y*π)/30)) * 2) / 3

transformLon(x, y):
  ret = 300.0 + x + 2.0*y + 0.1*x² + 0.1*x*y + 0.1*sqrt(|x|)
  ret += ((20*sin(6*x*π) + 20*sin(2*x*π)) * 2) / 3
  ret += ((20*sin(x*π) + 40*sin((x/3)*π)) * 2) / 3
  ret += ((150*sin((x/12)*π) + 300*sin((x/30)*π)) * 2) / 3

wgs84_to_gcj02(lat, lon, ignoreBounds = false):
  if !ignoreBounds && outOfChina(lat, lon): return (lat, lon)
  dLat = transformLat(lon - 105.0, lat - 35.0)
  dLon = transformLon(lon - 105.0, lat - 35.0)
  radLat = lat / 180.0 * PI
  magic = sin(radLat); magic = 1.0 - ee * magic * magic
  sqrtMagic = sqrt(magic)
  dLat = (dLat * 180.0) / (((a * (1.0 - ee)) / (magic * sqrtMagic)) * PI)
  dLon = (dLon * 180.0) / ((a / sqrtMagic) * cos(radLat) * PI)
  return (lat + dLat, lon + dLon)
```

- 逆变换 `gcj02_to_wgs84(lat, lon)`（`CoordTransform.swift:97-103`；`coord.rs:47-53`）是**单步近似**：若 `outOfChina(lat, lon)` 原样返回；否则 `g = wgs84_to_gcj02(lat, lon)`，返回 `(2*lat - g.lat, 2*lon - g.lon)`。不是迭代反解；Android 必须保持同式才能与 iOS 的纠偏/渲染像素一致。
- 模式判定 `shouldApplyGcj(lat, lon, mode)`（`105-111`）：`auto → !outOfChina(lat, lon)`；`on → true`；`off → false`。
- `displayCoordinate(lat, lon, mode)`（`113-124`）：`auto` 调 `wgs84ToGcj02(ignoreBounds:false)`；`on` 调 `wgs84ToGcj02(ignoreBounds:true)`（**即使境外也强制加偏移**）；`off` 原样返回。
- 单测锚点（`traceveil-etl/src/lib.rs:100-111`）：北京 `(39.908722, 116.397499)` 偏移量在 200–800 m；`wgs→gcj→wgs` 误差 < 1e-4 度；东京 `(35.681236, 139.767125)` 因 `outOfChina` 返回原值。

### 4.3 距离与地图相机

- `CoordTransform.haversineMeters`（`126-134`）与 `coord.rs:90-97` 一致：`R = 6_371_000.0 m`；`h = sin²(dLat/2) + cos(lat1)·cos(lat2)·sin²(dLon/2)`；`2R·atan2(√h, √max(0, 1-h))`（TS 版 `coordTransform.ts:129-144` 用 `2R·atan2(√a, √(1-a))`，数值等价）。
- `boundingRegion(for:paddingFactor=1.35)`（`136-158`，MapKit 专用）：取坐标集 min/max；中心为中点；`latSpan = max((maxLat-minLat)*paddingFactor, 0.004)`、`lonSpan = max((maxLon-minLon)*paddingFactor, 0.004)`；再钳制 `min(latSpan,140.0)`、`min(lonSpan,300.0)`。Android 用自己的地图相机实现等价逻辑即可（Explore 相机请求使用 paddingFactor 1.25–1.8、minSpan 0.01–0.05 不等，见 `ExploreMapView.swift:1069-1112`）。
- 地图底图样式枚举 `AppleMapStyleChoice`：`standard`/`hybrid`/`imagery`（label「标准」「卫星混合」「纯卫星」；`CoordTransform.swift:32-54`），存储 key `traceveil.map.style`，默认 `standard`。这属于 iOS MapKit 概念；Android 侧映射为所选地图 SDK 的普通/混合/卫星图层，不影响数据层。
- `pointToSegmentDistanceMeters` 与 `cellAreaKm2AtTileY` 见 `coordTransform.ts:146-180`；`getZ15TilesForBbox` 见 `182-203`。

### 4.4 Web Mercator 瓦片数学（`coord.rs:55-105`；`RustEtlBridge.swift:640-660`；`coordTransform.ts:86-127`）

- `clampMercatorLat(lat) = clamp(lat, -85.05112878, 85.05112878)`。
- `lat_lon_to_tile_fractional(lat, lon, zoom)`：`n = 2^zoom`；`latRad = clamp(lat)·π/180`；`fx = ((lon+180)/360)·n`；`fy = ((1 - ln(tan(latRad) + 1/cos(latRad))/π) / 2)·n`。
- `tile_xy_to_lat_lon(tx, ty, zoom)`：`lon = tx/n·360 - 180`；`latRad = atan(sinh(π·(1 - 2·ty/n)))`；`lat = latRad·180/π`。
- `tile_key = ((tx & 0xFFFF) << 16) | (ty & 0xFFFF)`；解码 `tx = (key >> 16) & 0xFFFF`、`ty = key & 0xFFFF`（`coord.rs:80-87`）。Z15 与 Z21（`gx` 直接是 Z21 全局格号，`tx = gx >> 6`、`ty = gy >> 6`）共用此 32 位键；`tileKey` 在 JSON 中作为无符号 32 位正整数（可达 4294967295，Kotlin 用 `Long` 存，避免 `Int` 负数）。
- 单元格面积 `cell_area_km2_at_tile_y(ty, cell_zoom, tile_zoom)`（`coord.rs:100-105`）：`(lat, _) = tile_xy_to_lat_lon(0.0, ty + 0.5, tile_zoom)`；`cellSideKm = EARTH_CIRCUMFERENCE_KM(40075.016686) · cos(lat·π/180) / 2^cell_zoom`；面积 = `cellSideKm²`。用于 FGP1 的 `explored_area_km2`（迷雾）与行政区面积统计（`FOG_TILE_ZOOM=15, FOG_CELL_ZOOM=21`）。服务端 `/api/bootstrap` 的 `exploredAreaKm2` 则是粗估 `cells × 0.00026 km²`（`worker/index.ts:266`）。

### 4.5 迷雾渲染中的 `use_gcj02` 语义与颜色（`traceveil-etl/src/fog.rs:361-724`）

- `render_fog_tile_rgba(pack, z, x, y, use_gcj02, style, opacity) -> 256*256*4 字节预乘 RGBA8`（`fog.rs:367-724`；FFI `tv_fog_handle_render_tile`，`gpsl0-ffi/src/lib.rs:432-456`）：
  - 参数：`use_gcj02 = true` 表示**地图瓦片坐标系是 GCJ-02（高德/苹果中国地图）**，渲染器把显示瓦片的 GCJ-02 中心用 `gcj02_to_wgs84` 反算到 WGS-84，再在 WGS-84 迷雾位图上采样，使迷雾贴合道路（`400-410`）；`false` 直接按 WGS-84 采样（Google 地图等）。存储数据始终 WGS-84（`fog.rs` 只读位图，不改数据）；
  - 颜色（`377-381`）：`style == 1 → (51,65,85)`，`style == 2 → (2,6,23)`，其余（含 0）`→ (15,23,42)`；`opacity = a ∈ 0..=255`；预乘 `(c*a + 127)/255`；
  - `z`/`x`/`y` 为 Web Mercator 瓦片；opacity=0 或空包 → 返回纯底色预乘像素（`388-398`）；`z >= 13` 走 Z21 密集采样 + 3×3 加权羽化（cardinal=2, diag=1, max=12，权重归一后 ×0.88 上限 0.86）+ 可分离 3-tap 高斯外发光 + 双线性采样 + `core*1.18` 增强（`420-563`）；`z <= 12` 走 Z21 单元 splat（z≤8 半径 2 px，z 9..12 半径 1 px）+ 5-tap 高斯 `[1,4,6,4,1]/16` 模糊（`564-700`）；最终按 `erase` 强度把底色清成全透明或预乘衰减（`703-721`）；
  - 输出给 iOS/Android 都是**预乘 alpha RGBA8**：iOS 用 `CGImageAlphaInfo.premultipliedLast`（`RustEtlBridge.swift:260-275`）。Android `Bitmap.Config.ARGB_8888` 的像素字节按**非预乘**语义解释（`setPixels`/`createBitmap(int[] colors, ...)` 亦为 ARGB 非预乘），因此不能直接把返回的预乘字节塞给 `ARGB_8888`，否则半透明边缘发暗；实现时需先按 alpha 反预乘（`a==0 → 0`，否则 `c' = min(255, round(c * 255 / a))`），或使用自定义 GL 纹理采样并在 shader 中按预乘处理。

### 4.6 行政区 MVT 渲染（`traceveil-etl/src/mvt.rs` + `region.rs`）

- FFI 提供有状态句柄（`gpsl0-ffi/src/lib.rs:460-541`）：`tv_region_state_new(rids, heats, count)` 建立 `rid → heat` 查找表；`tv_render_region_mvt_tile(state, mvt_ptr, mvt_len, layer_id, tile_z, tile_x, tile_y, mvt_z, mvt_x, mvt_y, use_gcj02, shroud_alpha, selected_rid, out_size) -> RGBA`，`layer_id`：`0→"l0"`（国家）、`1→"l1"`（省/州）、`2→"l2"`（城市）、`3→"l3"`（区/县）（`519-524`）。
- 渲染细节在 `mvt.rs:588-1050+`（颜色梯度、选中高亮描边、GCJ 偏移、zoom 缩放、裁剪填充）；iOS 调用处：`FogMapRepresentable.swift:458-505`（`outSize = z<=12 ? 512 : 256`，`shroudAlpha = clamp(round(fogOpacity * shroudFactor), 50, 235)`，具体 `regionLayerId(forZoom:)`/`shroudFactor` 见该文件）。Android 若要做等价的行政区热力底图，可直接复用 Rust `tv_region_state_*` + `tv_render_region_mvt_tile`，将返回的预乘 RGBA 反预乘后写入 `ARGB_8888`（同上注意预乘）。

---

## 5. Rust ETL：功能清单、FFI ABI 与 Android 复用可行性

### 5.1 Crate 结构与构建配置

- Workspace：`gpsl0/Cargo.toml:1-10`，成员 `gpsl0-core`、`traceveil-etl`、`gpsl0-wasm`、`gpsl0-ffi`；`[profile.release]`：`opt-level=3`、`lto=true`、`codegen-units=1`、`panic="abort"`、`strip=true`（`5-10`）。
- `gpsl0-core`（`gpsl0/gpsl0-core/Cargo.toml:1-20`）：`edition 2021`，默认 features `std, v1, decode`；`std=["alloc"]`、`alloc=[]`、`v1=["alloc"]`、`decode=["alloc"]`；`lib name = gpsl0_core`；`#![cfg_attr(not(feature="std"), no_std)]` 与 `#![forbid(unsafe_code)]`（`gpsl0-core/src/lib.rs:1-2`）。仅 `alloc`/`core`，**零第三方依赖**，天然可交叉编译到 Android。
- `traceveil-etl`（`gpsl0/traceveil-etl/Cargo.toml:1-9`）：依赖 `gpsl0-core`（path）、`serde`(derive)、`serde_json`。纯 Rust std，无网络/系统库依赖。模块：`bridge`、`coord`、`fog`、`mvt`、`region`、`track`（`src/lib.rs:10-15`）。
- `gpsl0-ffi`（`gpsl0/gpsl0-ffi/Cargo.toml:1-12`）：`lib name = gpsl0_ffi`，依赖 `gpsl0-core`、`traceveil-etl`；iOS 分支原始提交为 `crate-type = ["staticlib"]`，iOS 通过 `ios/build_gpsl0_ios.sh:8-23` 把 `aarch64-apple-ios` 与 `aarch64-apple-ios-sim` 的 `libgpsl0_ffi.a` + 头文件目录 `ios/Bridging` 打成 `ios/Frameworks/Gpsl0FFI.xcframework`，Swift 以 `import Gpsl0FFI` 调用（`ios/Traceveil/Core/RustEtlBridge.swift:3`；`ios/Bridging/module.modulemap`；`ios/project.yml:24-26`）。**本次分析期间工作区出现并发改动**（非本文档写入）：`gpsl0/gpsl0-ffi/Cargo.toml:8` 已变为 `crate-type = ["staticlib", "cdylib"]`，新增 `scripts/android-linker.cmd`（`clang.exe --target=aarch64-linux-android26` 包装）并已产出 `android/app/src/main/jniLibs/arm64-v8a/libgpsl0_ffi.so`；但 `gpsl0-ffi/src/lib.rs` 仍只有 C ABI `extern "C"`、无任何 JNI 导出（见 §5.4）。
- `gpsl0-wasm`（`gpsl0/gpsl0-wasm/Cargo.toml:1-11`）：`crate-type=["cdylib"]`，浏览器构建 `frontend/scripts/build_gpsl0_wasm.mjs:21-38`（`wasm32-unknown-unknown --release`，产物 `frontend/src/services/gpsl0/gpsl0_wasm.wasm`，并由 `wasmLoader.ts` 加载）。
- 三端共享关系：Web 用 WASM、iOS 用静态库 XCFramework、Android 可复用同一批 crate；`traceveil-etl` 是“单一事实来源”（`traceveil-etl/src/lib.rs:1-8`；`frontend/src/services/rustEtl.ts:1-2`）。

### 5.2 功能列表（模块 → 公开能力 → FFI 暴露）

| 模块/源 | 功能/函数 | 说明 | FFI 导出 |
|---|---|---|---|
| `gpsl0-core` `lib.rs:223-270` | `encode` / `decode` / `decode_window` / `inspect_header` | GPSL0 v1/v3 编解码、窗口解码、仅头部检查 | `gpsl0_encode_v3`、`gpsl0_decode`、`gpsl0_inspect_header`（无 `decode_window`、无通用 `gpsl0_encode`） |
| `track.rs:69-145` | `encode_gpz_v2` | GPZ V2 编码（见 3.9） | `tv_encode_gpz_v2` |
| `track.rs:147-338` | `decode_gpz` | GPZ V1/V2 解码，容错返回前缀 | `tv_decode_gpz` |
| `track.rs:359-382` | `encode_gpsl0_default` | v3 `version=2, model_id=22, block_points=None, sync_blocks=0, Auto, Auto` | 未直接导出（`gpsl0_encode_v3` 等价） |
| `track.rs:435-568` | `compute_track_summary` | 统计 + RDP 简化 overview（算法见下） | `tv_compute_summary_json` |
| `fog.rs:122-191` | `rasterize_track_to_fog_tiles` | 轨迹点 → Z15 瓦片 × 64×64(Z21) 位图 | `tv_rasterize_track_fog` |
| `fog.rs:193-215` | `merge_track_tiles_into_fog_pack` | 合并 TrackTiles 到 FogPack、`visit_count` 可选 +1、OR 位图、重算统计 | `tv_merge_fog_pack` |
| `fog.rs:217-306` | `encode_fog_pack` / `decode_fog_pack` | FGP1 二进制编解码（见 2.4） | 经 `tv_merge_fog_pack`（内部 encode）与 `tv_fog_handle_new`/`_stats_json`（内部 decode）间接暴露；FFI 无独立 encode/decode 函数 |
| `fog.rs:367-724` | `render_fog_tile_rgba` | 256×256 预乘 RGBA 迷雾瓦片渲染（见 4.5） | `tv_fog_handle_new` / `_stats_json` / `_render_tile` / `_free` |
| `mvt.rs:518-563` | `classify_mvt_tile` | 零依赖解析 Z10 MVT 的 `l3` 层多边形，对一批 Z15 tile key 的归一化中心点做点在多边形内判定（含海岸/河口 ~1.2 km 回退，`479-513`），返回 `(tileKey, rid)` | `tv_classify_mvt_tile` |
| `mvt.rs:861+` | `render_region_mvt_tile_rgba` | 指定 layer（l0..l3）MVT → `out_size×out_size` 预乘 RGBA，按 heat 着色、选中高亮、GCJ 纠偏 | `tv_region_state_new` / `_free` / `tv_render_region_mvt_tile` |
| `region.rs:73-94` | `decode_compact_regions_meta` | 解析 `/api/regions/meta` 的 `{rows:[[rid,level,parentRid?,directChildCount,leafChildCount,areaKm2,isLeaf(0/1),country,nameZh,nameEn,bboxMinLon,bboxMinLat,bboxMaxLon,bboxMaxLat],...]}` | 经 `tv_classify_track_regions_json` / `tv_rebuild_visited_regions_json` 间接 |
| `region.rs:133-398` | `classify_uploaded_track_regions` | 单条新入库轨迹的增量行政区归类与父级 rollup（返回 `trackRegions` 4 元组 + 受影响 `visitedRegions`） | `tv_classify_track_regions_json` |
| `region.rs:424-642` | `rebuild_visited_regions` | 从完整 fog + 全量 track tiles 汇总重建全部 visited/track_regions | `tv_rebuild_visited_regions_json`（iOS 不使用；Web 全量重建用） |
| `coord.rs:12-105` | GCJ-02 正逆变换、瓦片分数坐标/反算、tile key、haversine、cell area | 见 §4 | 不单独导出，由 fog/mvt/region 内部使用 |
| `bridge.rs:18-135` | JSON/binary 封包辅助 | `points_from_soa`、`compute_summary_json`、`rasterize_track_fog_bin`、`merge_fog_pack_bin`、`classify_mvt_tile_bin`、`classify_track_regions_json`、`rebuild_visited_regions_json`、`fog_stats_json` | 被 `gpsl0-ffi` 与 `gpsl0-wasm` 共同调用 |

**`compute_track_summary` 精确算法**（`track.rs:435-568`，Android 若重写需逐条复刻；否则直接调 Rust）：
- 空输入 → 全 0、`overview_coords=[]`（`436-452`）。
- 初始化：`distance_m=0, elev_gain_m=0, ele_ref=min_ele=max_ele=首点海拔/10, min_lat=90, max_lat=-90, min_lon=180, max_lon=-180, start_time=end_time=首点时间戳`（`454-467`）。
- 逐点：`lat=lat_1e7/1e7, lon=lon_1e7/1e7, ele=alt_1e1/10.0`；更新 min/max lat/lon/ele；`start_time = min(start_time, ts)`、`end_time = max(end_time, ts)`；
  - 爬升（滞回 3 m）：`if ele - ele_ref >= 3.0 { elev_gain_m += ele - ele_ref; ele_ref = ele } else if ele_ref - ele >= 3.0 { ele_ref = ele }`（`503-508`）；
  - 距离：`i>0` 时 `seg_dist = haversine(prev, cur)`；仅当 `seg_dist <= 5000.0` 才 `distance_m += seg_dist`（`510-520`）；
  - 分段：`if seg_dist > 2000.0 && !current_seg.is_empty()` → 当前段 `len>=2` 则推入 `segments` 并开新段，否则清空当前段；随后把当前点 `[round(lon*1e5)/1e5, round(lat*1e5)/1e5]` 推入 `current_seg`（`521-531`）；
- 收尾：`current_seg.len() >= 2 || (segments.is_empty() && current_seg.len() == 1)` 时推入 `segments`（`532-534`）。
- 简化：`epsilon=0.00015`；对每段做 RDP（`rdp_simplify`，`395-433`：迭代栈，`perpendicular_distance` 为在经纬度平面上的点到线段欧氏距离并 clamp 到 [0,1]，`> epsilon` 才保留最大偏离点）；`total_verts = Σ 各段顶点数`；`while total_verts > 260 && guard < 12 { epsilon *= 1.65; 重新简化; guard += 1 }`（`536-551`）。
- 输出取整（`553-567`）：`distance_m = (distance_m*10).round()/10`；`duration_s = end_time.saturating_sub(start_time)`；`elev_gain_m = (elev_gain_m*10).round()/10`；`min_ele/max_ele = (x*10).round()/10`；`point_count = points.len()`；`overview_coords = simplified`；`start_time/end_time` 为最小/最大时间戳；`min_lat/max_lat/min_lon/max_lon` 为未取整 Double。
- JSON key（`ComputedTrackSummary` `#[serde(rename_all="camelCase")]`，`track.rs:19-35`）：`pointCount, distanceM, durationS, elevGainM, minEle, maxEle, startTime, endTime, minLat, maxLat, minLon, maxLon, overviewCoords`。iOS `RustTrackSummary`（`RustEtlBridge.swift:24-39`）字段一一对应；`overviewCoords: [[[Double]]]` 每点 `[lon, lat]`。

**Fog 光栅化/合并规则**（`fog.rs:11-16, 80-215`）：
- 常量：`FOG_TILE_ZOOM=15`、`FOG_SUBGRID_BITS=6`、`FOG_SUBGRID_SIZE=64`、`FOG_CELL_ZOOM=21`、`FOG_BITMASK_BYTES=512`、`FOG_MAX_SEGMENT_METERS=500.0`（`11-16`）。
- 输入点校验：`lat ∈ [-85.0511, 85.0511]` 且 `lon ∈ [-180, 180]`，否则跳过并重置 `prev_gx=-1`（`139-142`）。
- 每点：Z21 分数坐标 → `gx = clamp(floor(fx), 0, 2^21-1)`、`gy` 同理；`set_global_cell(gx, gy, ts, count_hit=true)`：写入对应 Z15 瓦片（`tx=gx>>6, ty=gy>>6, lx=gx&63, ly=gy&63`，`bit = ly*64+lx`）并置位；`point_count += 1`；更新 `first_ts = min, last_ts = max`（`80-120, 144-148`）。
- 连线：若上一点有效且 `haversine(prev, cur) <= 500 m` 且 Z21 格变化 → 以 Bresenham（带 `safety < 256` 步上限；对角步进时额外补 `(prev_x, y+sy)` 格）填充中间格，`count_hit=false`（不计入 point_count/first_ts/last_ts，只置位）（`150-182`）。
- 合并：同 `tile_key` 的瓦片若不存在则新建；`increment_visit_count` 为 true 时 `visit_count = saturating_add(1)`（u16）；逐字节 OR 位图；最后 `recompute_stats`（`193-215, 60-72`）。
- TrackTiles 内部二进制（`fog.rs:308-359`；Rust FFI 的 `tv_rasterize_track_fog` 输出、`tv_merge_fog_pack` 输入）：`[count:u32 LE]` + `count × 528 B`：`tile_key:u32, point_count:u32, first_ts:u32, last_ts:u32, bitmask[512]`；按 `tile_key` 升序；`decode_track_tiles_bin` 对 `<4 B` / 截断返回错误字符串。

**区域增量分类规则**（`region.rs:133-398`；Android 可直接透传 Rust）：
- `track_regions` 聚合：对每个 Z15 tile，若 `tile_key_to_rid` 有映射则取 `rid` 并沿 `meta.parent_rid` 上溯（`seen` 去环）；每个祖先累计 `cell_count += tile.point_count.max(1)`、`first_ts`（>0 才参与最小值）、`last_ts`（最大值）；输出 `(rid, cell_count, first_ts, last_ts)`（缺省 first_ts 用 `track_start_time`、last_ts 用 `track_end_time`），按 `rid` 升序（`153-221`）。
- 叶子统计：仅对 `meta.is_leaf || meta.direct_child_count == 0` 的 `rid` 计算：`tile_cells = popcount(bitmask)`；`tile_area_km2 = tile_cells * cell_area_km2_at_tile_y(ty, 21, 15)`；累加 `cells`、`area_km2`、`first_ts/last_ts`（`156-178, 232-288`）。
- 已有叶子状态合并（`247-260`）：`explored_area_km2 = round((prev.explored_area_km2 + delta.area_km2)*1000)/1000`；`visit_days = prev.visit_days + (last_ts > prev.last_ts ? 1 : 0)`；`explored_cells += delta.cells`；`track_count += 1`；`first_ts = prev.first_ts>0 ? min(prev.first_ts, first_ts) : first_ts`；`last_ts = max(prev.last_ts, last_ts)`；`heat = compute_leaf_region_heat(explored_area_km2, area_km2, visit_days)`。新叶子：`explored_area_km2 = round(delta.area_km2*1000)/1000`、`visit_days=1`、`track_count=1`、`heat = compute_leaf_region_heat(explored_area_km2, meta.area_km2, 1)`、其余字段来自 meta（`261-287`）。
- `compute_leaf_region_heat`（`96-102`）：`area_score = min(1, ln(1 + explored_area_km2 / max(area_km2, 0.5)) / ln(9))`；`day_score = min(1, ln(1+visit_days)/ln(16))`；`raw = 0.22 + 0.78*(0.75*area_score + 0.25*day_score)`；`heat = round(clamp(raw, 0.2, 1.0)*1000)/1000`。
- 父级 rollup（`290-385`）：对每个叶子沿父链累加 `explored_cells`、`explored_area_km2`（最后按 0.001 取整）；`visit_days = max`；`track_count += leaf.track_count`；`first_ts = min`、`last_ts = max`；`lit_direct_children` = 直接子级中至少有一个被点亮叶子的去重计数，`lit_leaf_children` = 该父下的去重点亮叶子数；`compute_parent_region_heat`（`104-123`）：`direct_ratio = min(1, lit_direct/max(1,direct_child_count))`、`leaf_ratio = min(1, lit_leaves/max(1,leaf_child_count))`、`coverage = 0.7*direct_ratio + 0.3*leaf_ratio`；`area_damp = direct_child_count <= 2 ? min(1, 0.4 + 0.6*min(1, ln(1 + (explored_area_km2/max(area_km2,0.5))*100)/ln(6))) : 1.0`；`raw = 0.2 + 0.8*pow(coverage*area_damp, 0.58)`；`heat = round(clamp(raw,0.2,1.0)*1000)/1000`。
- 输出 `visited_regions` 排序：`level ASC, heat DESC, explored_area_km2 DESC`（`387-392`）；`parentRid` 为 `Option` → JSON `null` 或整数。

### 5.3 FFI ABI 规范（`ios/Bridging/gpsl0_ffi.h:1-135`；实现 `gpsl0/gpsl0-ffi/src/lib.rs:1-541`）

#### 5.3.1 结果缓冲协议（所有返回 `*mut u8` 的函数）

1. **通用字节/JSON 结果**（`make_bytes_ok`/`make_error_buf`，`gpsl0-ffi/src/lib.rs:21-46`）：
   ```
   offset 0  : u32 LE total_len        // 整个缓冲字节数 = 4 + body_len = 12 + payload_len（成功）或 12 + msg_len（错误）
   offset 4  : u32 LE status           // 0 = 成功；1 = 错误
   offset 8  : u32 LE payload_len      // 成功=字节数/JSON 长度；错误=UTF-8 错误消息长度
   offset 12 : u8[payload_len]         // 字节/UTF-8 文本
   ```
   错误消息来自 Rust `Display`（如 `"GPSL0: bad magic"`、`"GPSL0: crc mismatch: ..."`、`"Invalid FGP1 fog pack header"`、`"tv_merge_fog_pack: null pointer"` 等）。分配方式：`vec![0u8; total]` 后 `mem::forget`，指针即 `Vec` 起始地址，`total` 同时是长度与容量。
2. **释放**：`void gpsl0_free_result(uint8_t *ptr)`（`gpsl0-ffi/src/lib.rs:7-19`）：空指针直接返回；否则读取前 4 字节 `total`，`total >= 4` 时以 `Vec::from_raw_parts(ptr, total, total)` 释放。**每个非空返回指针必须且只能调用一次**；不可对非本库分配的指针调用；`gpsl0_free_result(NULL)` 安全。
3. **输入切片规则**（`slice_i32`/`slice_u8`/`slice_u32`，`62-90`）：`len == 0` 时允许 `ptr == NULL` 并视作空切片；`len > 0 && ptr == NULL` 时函数返回错误缓冲（消息含 `"null input pointer"` / `"null i32 pointer"` 等）。
4. **meta+track 结果**（`pack_meta_and_track`，`92-143`；被 `gpsl0_decode`、`gpsl0_inspect_header` 使用）：
   ```
   u32 total_len (at 0) | body starts at 4:
   body+0   u32 status (=0)
   body+4   u32 version
   body+8   u32 flags_mode = (tier0?1:0) | (has_alt?2:0) | (alt_damped?4:0) | ((coord_mode as u32) << 8)
   body+12  u32 coord_quantum
   body+16  u32 alt_quantum
   body+20  u32 n_points
   body+24  u32 block_points
   body+28  u32 sync_blocks
   body+32  u32 n_blocks
   body+36  u32 model_id
   body+40  u32 header_crc32
   body+44  u32 index_crc32
   body+48  u32 byte_length
   body+52  u32 out_points                    // 解码点数；inspect_header 时为 0
   body+56  block_index[n_blocks] : 每项 24 B = start_ts u32, end_ts u32, point_count u32,
                                        byte_offset u32, byte_length u32, crc32 u32
   body+56+24*n_blocks :
            t[out_points]   : i32 LE × n
            lat[out_points] : i32 LE × n
            lon[out_points] : i32 LE × n
            alt[out_points] : i32 LE × n
   ```
   解码失败时走 `make_error_buf`（即 `[total][status=1][msg_len][msg]`，**没有** meta 区）。`body_len = 4 + 52 + 24*n_blocks + 16*out_points`，`total_len = 4 + body_len`。
5. **`tv_decode_gpz` 结果**（`207-236`）：成功 `[total:u32][status:u32=0][n:u32][t:n×i32][lat:n×i32][lon:n×i32][alt:n×i32]`（`total = 12 + 16n`）；仅当输入指针为空且 len>0 时返回通用错误缓冲。空输入（len=0）→ `n=0` 成功。
6. **`tv_classify_mvt_tile` 结果**（`336-354`；`bridge.rs:59-68`）：payload = `[count:u32 LE]` + `count × [tile_key:u32, rid:u32]`。
7. **`tv_rasterize_track_fog` 结果**（`289-311`）：payload = TrackTiles bin（`[count:u32]` + `count × 528 B`，见 5.2）。iOS `parseTrackTileHeaders`（`RustEtlBridge.swift:542-558`）只读前 16 B/项：`tileKey, pointCount, firstTs, lastTs`，步长 `16+512=528`（`418`）；`tileHeaders` 顺序即 Rust `BTreeMap` 的 `tile_key` 升序（`fog.rs:312-323`）。iOS 空点列保护：空点列时 `rasterizeTrackFogBin` 直接返回 `Data([0,0,0,0])`（count=0，4 字节；`RustEtlBridge.swift:535`），不是 528×0 的完整包，但 `parseTrackTileHeaders` 能正确得到 `[]`。
8. **句柄型 API**（不返回结果缓冲，直接返回 `*mut c_void` 裸指针或经结果缓冲返回）：
   - `tv_fog_handle_new(const uint8_t *fog_ptr, uint32_t fog_len) -> void*`（`402-409`）：`fog_len==0` 或空切片 → `FogPack::empty()`；否则 `decode_fog_pack(bytes)` 失败时也落回空包；`Box::into_raw(Box::new(pack))`。`tv_fog_handle_free(void*)`（`411-418`）空指针安全。
   - `tv_fog_handle_stats_json(const void *handle) -> uint8_t*`（`420-430`）：空 handle 返回错误缓冲；否则通用字节结果，payload 为 `FogStatsJson` UTF-8 JSON。
   - `tv_fog_handle_render_tile(const void *handle, z, x, y, use_gcj02, style, opacity) -> uint8_t*`（`432-456`）：空 handle 错误缓冲；成功 payload 长度恒为 `256*256*4 = 262144`；`opacity` 被 `min(255)`；`style` 以 `u8` 传入。句柄内部 `FogPack` 只读，可并发渲染；不得在仍有渲染调用时 `free`。
   - `tv_region_state_new(const uint32_t *rids_ptr, const float *heats_ptr, uint32_t count) -> void*`（`465-481`）：`Box<RegionRenderState{heats: HashMap<u32,f32>}>`；`count==0` 或任一指针为空 → 空表；**不复制输入之外的任何状态**，`rid` 后写覆盖先写。`tv_region_state_free`（`483-490`）。
   - `tv_render_region_mvt_tile(state, mvt_ptr, mvt_len, layer_id, tile_z, tile_x, tile_y, mvt_z, mvt_x, mvt_y, use_gcj02, shroud_alpha, selected_rid, out_size) -> uint8_t*`（`493-541`）：空 state → 错误缓冲；`mvt_len==0 || mvt_ptr==NULL` 视作空字节切片（渲染纯 shroud 底色）；`layer_id` 0/1/2/3 → `"l0"/"l1"/"l2"/"l3"`（其它值映射 `"l3"`）；`shroud_alpha` `min(255)`；`out_size` 传入 `usize`（iOS 传 256/512；iOS `RegionRendererHandle` 预钳到 64..512，`RustEtlBridge.swift:338`，Rust 渲染内部是否再钳制需以 `mvt.rs` 实现为准）；成功 payload 长度 `out_size*out_size*4`。
   - 所有 handle 参数以 `const void*` 传入；`handle == NULL` → 错误缓冲（`tv_fog_handle_free`/`tv_region_state_free` 对 NULL 安全）。

#### 5.3.2 函数签名总表（`ios/Bridging/gpsl0_ffi.h` 与 `gpsl0-ffi/src/lib.rs` 行号）

| C 符号（头文件行） | Rust 行 | 输入 | 输出（成功） |
|---|---|---|---|
| `gpsl0_free_result(uint8_t*)`（11） | 7-19 | 任意本库返回的指针或 NULL | void |
| `gpsl0_encode_v3(t*, lat*, lon*, alt*, n)`（14-20） | 145-179 | 4 个 `const int32_t*` SoA + 点数；固定 v3 无损 Auto 参数 | 字节结果 = GPSL0 v3 码流 |
| `gpsl0_decode(bytes*, len)`（23） | 181-191 | 字节缓冲 | meta+track 结果（`version` 自动 1/2） |
| `gpsl0_inspect_header(bytes*, len)`（26） | 193-203 | 字节缓冲 | meta+track 结果（`out_points=0`，无数组） |
| `tv_decode_gpz(bytes*, len)`（29） | 207-236 | GPZ 字节 | `[status=0][n][t][lat][lon][alt]` |
| `tv_encode_gpz_v2(t*,lat*,lon*,alt*,n)`（32-38） | 238-261 | SoA | 字节结果 = GPZ V2 |
| `tv_compute_summary_json(t*,lat*,lon*,alt*,n)`（41-47） | 263-287 | SoA | 字节结果 = UTF-8 JSON `ComputedTrackSummary` |
| `tv_rasterize_track_fog(t*,lat*,lon*,alt*,n)`（50-56） | 289-311 | SoA | 字节结果 = TrackTiles bin |
| `tv_merge_fog_pack(base*, base_len, tiles*, tiles_len, inc_visit)`（59-65） | 313-334 | FGP1 基线（可空/0） + TrackTiles bin + `inc_visit!=0` | 字节结果 = 新 FGP1 |
| `tv_classify_mvt_tile(mvt*, mvt_len, keys*, keys_len)`（68-73） | 336-354 | MVT 字节 + `const uint32_t*` tileKey 数组 | 字节结果 = `[count][(key,rid)]` |
| `tv_classify_track_regions_json(req*, req_len, tiles*, tiles_len)`（76-81） | 356-376 | UTF-8 JSON 请求 + TrackTiles bin | 字节结果 = UTF-8 JSON `{trackRegions, visitedRegions}` |
| `tv_rebuild_visited_regions_json(req*, req_len, fog*, fog_len)`（84-89） | 378-398 | UTF-8 JSON 请求 + FGP1 | 字节结果 = UTF-8 JSON `{visitedRegions, trackRegions}` |
| `tv_fog_handle_new(fog*, fog_len)`（92） | 402-409 | FGP1 或空 | `void*` 句柄 |
| `tv_fog_handle_free(void*)`（93） | 411-418 | 句柄或 NULL | void |
| `tv_fog_handle_stats_json(void*)`（94） | 420-430 | 句柄 | 字节结果 = `FogStats` JSON |
| `tv_fog_handle_render_tile(handle,z,x,y,use_gcj02,style,opacity)`（95-103） | 432-456 | 句柄 + 6 个 u32 | 字节结果 = 262144 B 预乘 RGBA |
| `tv_region_state_new(rids*, heats*, count)`（106-110） | 465-481 | `const uint32_t*` + `const float*` + count | `void*` 句柄 |
| `tv_region_state_free(void*)`（111） | 483-490 | 句柄 | void |
| `tv_render_region_mvt_tile(state, mvt*, mvt_len, layer_id, tile_z,x,y, mvt_z,x,y, use_gcj02, shroud_alpha, selected_rid, out_size)`（114-129） | 493-541 | 句柄 + 字节 + 12 个 u32（其中 `mvt_len==0` 可空） | 字节结果 = `out_size*out_size*4` 预乘 RGBA |

**`tv_classify_track_regions_json` 的请求 JSON**（`traceveil-etl/src/bridge.rs:70-98`；iOS 构造 `RustEtlBridge.swift:610-628`）：
```json
{
  "trackStartTime": 1746259200,
  "trackEndTime": 1746262800,
  "tileKeyToRid": [[tileKey, rid]],
  "metaFile": { "rows": [[123, 3, null, 0, 0, 1210.4, 1, "CN", "浦东新区", "Pudong", 121.4, 31.0, 121.9, 31.4]] },
  "existingVisited": [CloudVisitedRegion]
}
```
- `tileKeyToRid` 由 `Dictionary<UInt32,UInt32>` 映射为数组（顺序无意义，Rust 收进 `HashMap`）；`metaFile` 是把 `/api/regions/meta` 原始 JSON 对象字节**原样嵌入**（避免 Swift 重新解析数万行紧凑数组，`RustEtlBridge.swift:610-621`）；`existingVisited` 用 `JSONEncoder` 编码（Swift 的 `CloudVisitedRegion` 显式含 `parentRid:null`，`612-621`；Rust 反序列化 `VisitedRegion` 时接受 `parentRid` 缺失或 null）。
- 返回 JSON：`{ "trackRegions": [[rid, cellCount, firstTs, lastTs], ...], "visitedRegions": [VisitedRegion, ...] }`；key 顺序无意义；`parentRid` 在 Rust 序列化中显式为 `null` 或数字。

**`tv_rebuild_visited_regions_json` 请求**（`bridge.rs:100-116`）：`{ "tracks": [{ "trackId": "...", "date": "YYYY-MM-DD", "tiles": [{ "tileKey": u32, "pointCount": u32, "firstTs": u32, "lastTs": u32 }, ...] }, ...], "tileKeyToRid": [[k,v]...], "metaFile": {...} }`；返回 `{ "visitedRegions": [...], "trackRegions": [[rid, trackId, cellCount, firstTs, lastTs], ...] }`。iOS 无调用。

### 5.4 Android 复用可行性与 JNI 集成方案

**结论**：Rust ETL 完全可复用于 Android；但**现有产物不是开箱即用的 Android `.so`**，需要新增一层薄 JNI 壳与 NDK 构建。纯 Kotlin 重写只适合局部（GPX/JSON/缓存/认证）。

**现状证据（本次只读检查；工作区有其他代理并发写入，以下为检查时点状态）**：
- iOS 分支原始提交中 `gpsl0-ffi/Cargo.toml:8` 为 `crate-type = ["staticlib"]`；本次分析期间已被并发改为 `["staticlib", "cdylib"]`，且已出现 `android/app/src/main/jniLibs/arm64-v8a/libgpsl0_ffi.so` 与 `scripts/android-linker.cmd`。但 Rust 源码（`gpsl0-ffi/src/lib.rs`，未改）中仍然**没有任何 `jni`/`Java_*` 导出**，全部是 C ABI `extern "C"`；因此现有 `.so` 只暴露 C 函数（`gpsl0_encode_v3`、`tv_*` 等），**不能直接**被 Kotlin `external fun` 调用（`external fun` 需要 `Java_<类>_<方法>` 符号或 `RegisterNatives`），`System.loadLibrary("gpsl0_ffi")` 只会加载库而无法解析 C 名方法；Android 侧还需要薄 JNI 层（或 JNA）。
- 检查时 `android/app/src/main/java/moe/mgt/traceveil/core/` 下已有其他代理并发新增的 `ble/`、`epo/`、`gnss/`、`track/TrackModels.kt` 等 Kotlin 文件（包名已开始从 `com.example.traceveil` 迁到 `moe.mgt.traceveil`），但尚无 `external fun` / `loadLibrary` / 数据层 `CloudAuthManager`/`CloudSyncStore`/`LocalTrackStore` 实现；`android/app/build.gradle.kts` 无 `externalNativeBuild`/NDK 配置。本规格建议的包路径应与 `moe.mgt.traceveil.core.*` 对齐。
- 本机已装 Rust target：`aarch64-linux-android`（以及 `thumbv7em-none-eabihf`、wasm targets、`x86_64-pc-windows-msvc`）；**未装** `armv7-linux-androideabi`、`x86_64-linux-android`；未装 `cargo-ndk`。Android SDK：`C:\Users\mgt\AppData\Local\Android\Sdk`（`android/local.properties`），NDK 已装 `26.3.11579264`。`minSdk = 26`（`android/app/build.gradle.kts:10`）。
- `traceveil-etl` 仅依赖 `gpsl0-core` + `serde`/`serde_json`，无 `std` 以外的系统依赖、无网络、无平台 API，交叉编译到 Android 无结构性障碍。

**推荐方案 A（首选）：新增 `gpsl0/gpsl0-android`（或直接给 `gpsl0-ffi` 增加 `cdylib` + JNI 模块）**

1. Workspace 增加成员（包名示例 `moe.mgt.traceveil.core.etl.NativeEtl`，由其他代理的包路径迁移趋势推断，可自定）：
   ```toml
   [package]
   name = "gpsl0-android"
   version = "0.2.0"
   edition = "2021"
   [lib]
   name = "gpsl0_android"
   crate-type = ["cdylib"]
   [dependencies]
   jni = "0.21"
   gpsl0-core = { path = "../gpsl0-core" }
   traceveil-etl = { path = "../traceveil-etl" }
   ```
   在 `src/lib.rs` 中把现有 C ABI 逻辑包装为 `#[no_mangle] pub extern "system" fn Java_moe_mgt_traceveil_core_etl_NativeEtl_<method>(mut env: JNIEnv, _class: JClass, ...) -> jbyteArray/jstring/jlong`（JNI 符号名：包名点换 `_`、下划线换 `_1`，类名/方法名原样，以 `javac -h` 生成的头为准）；每个方法内部：取输入 → 调 `gpsl0_core`/`traceveil_etl` → 返回 `jbyteArray`/`jstring`（失败时 `env.throw_new("java/lang/IllegalArgumentException", msg)` 或返回 `null` 让 Kotlin 抛统一异常）。也可直接依赖 `gpsl0-ffi` 的库代码（现 crate-type 已含 cdylib，作依赖时建议同时声明 `"rlib"` 或直接依赖两个底层 crate）。
2. Kotlin 侧一个 `object NativeEtl`：
   ```kotlin
   object NativeEtl {
     init { System.loadLibrary("gpsl0_android") }
     external fun decodeGpz(bytes: ByteArray): ByteArray      // [n][t...][lat...][lon...][alt...] 小端
     external fun encodeGpzV2(t: IntArray, lat: IntArray, lon: IntArray, alt: IntArray): ByteArray
     external fun encodeGpsl0V3(t: IntArray, lat: IntArray, lon: IntArray, alt: IntArray): ByteArray
     external fun decodeGpsl0(bytes: ByteArray): ByteArray    // 直接映射 pack_meta_and_track 布局
     external fun computeSummaryJson(t: IntArray, lat: IntArray, lon: IntArray, alt: IntArray): String
     external fun rasterizeTrackFog(t: IntArray, lat: IntArray, lon: IntArray, alt: IntArray): ByteArray
     external fun mergeFogPack(baseFog: ByteArray, trackTiles: ByteArray, incVisit: Boolean): ByteArray
     external fun classifyMvtTile(mvt: ByteArray, keys: IntArray): ByteArray // [count][(key,rid)]
     external fun classifyTrackRegionsJson(req: ByteArray, trackTiles: ByteArray): ByteArray
     external fun rebuildVisitedRegionsJson(req: ByteArray, fog: ByteArray): ByteArray
     external fun newFogHandle(fog: ByteArray): Long
     external fun freeFogHandle(h: Long)
     external fun fogStatsJson(h: Long): ByteArray
     external fun renderFogTile(h: Long, z: Int, x: Int, y: Int, useGcj02: Boolean, style: Int, opacity: Int): ByteArray
     external fun newRegionHandle(rids: IntArray, heats: FloatArray): Long
     external fun freeRegionHandle(h: Long)
     external fun renderRegionTile(h: Long, mvt: ByteArray, layerId: Int, tileZ: Int, tileX: Int, tileY: Int, mvtZ: Int, mvtX: Int, mvtY: Int, useGcj02: Boolean, shroudAlpha: Int, selectedRid: Int, outSize: Int): ByteArray
   }
   ```
   （方法名/包名可自定；`Long` 句柄由 Rust `Box::into_raw` 得到；Kotlin 用 `AutoCloseable`/`Cleaner` 保证释放。Rust 侧必须在 `catch_unwind` 内执行（release 配置 `panic="abort"`，`gpsl0/Cargo.toml:9`，一旦 panic 进程直接退出），或保证不 panic。）
3. 构建：`cargo ndk -t arm64-v8a -t x86_64 -t armeabi-v7a -p 26 -o android/app/src/main/jniLibs build --release -p gpsl0-android`（先 `cargo install cargo-ndk` 与 `rustup target add armv7-linux-androideabi x86_64-linux-android`；本机已具备 `aarch64-linux-android` 与 NDK 26.3）；Gradle 默认从 `app/src/main/jniLibs/<abi>/libgpsl0_android.so` 打包，无需 CMake。可写一个 Gradle `Exec` 任务挂到 `preBuild.dependsOn`（或把 `.so` 交由 CI 产物/`jniLibs` 提交策略决定）。不想新增 `cargo-ndk` 时可在 `gpsl0/.cargo/config.toml` 配 `linker` 指向 `%ANDROID_NDK_HOME%\toolchains\llvm\prebuilt\windows-x86_64\bin\aarch64-linux-android26-clang.cmd` 等并直接 `cargo build --target aarch64-linux-android --release`。
4. ProGuard/R8：保留 `external` 方法所在类（`-keepclasseswithmembernames,includedescriptorclasses class * { native <methods>; }` 或 `@Keep`）；本工程当前 release 未开 minify（`android/app/build.gradle.kts:18-23`），但建议先加规则。
5. 测试：`ios/TraceveilTests/RustEtlTests.swift` 的 4 个用例可翻译为 Android instrumentation 测试（`androidTest`，加载 .so 验证 120 点 GPSL0/GPZ 往返、summary、fog 合并与 256×256 RGBA、URL 规范化、`parentRid: null`）；或在桌面用 `x86_64-pc-windows-msvc` 构建同一 JNI/FFI 逻辑做 JVM 单测（需要把平台相关部分抽象）。

**方案 B：保留 C ABI，在现有 `libgpsl0_ffi.so` 之上加 JNI 胶水（与并发中的 cdylib + 链接脚本做法兼容）**

- 并发改动已把 `gpsl0-ffi/Cargo.toml` 的 `crate-type` 改为 `["staticlib", "cdylib"]` 并用 `scripts/android-linker.cmd` 产出 `arm64-v8a/libgpsl0_ffi.so`。该 `.so` 直接导出 `gpsl0_*`/`tv_*` C 符号，但**没有** `Java_*` 导出，仍必须补 JNI 胶水：要么在 `gpsl0-ffi` 里加 `jni` 依赖与 `Java_...` 包装（重新编 `.so`），要么用 NDK CMake 另编一个 `libgpsl0_jni.so` 链接它/在 `System.loadLibrary` 顺序上先加载 `gpsl0_ffi`，然后 `add_library(gpsl0_jni SHARED gpsl0_jni.c)` + `target_link_libraries(gpsl0_jni gpsl0_ffi log)`。Kotlin `external fun` 绑定的符号名必须是 `Java_<mangled class>_<method>` 或经 `RegisterNatives` 注册；C ABI 函数名如 `tv_decode_gpz` 不会自动映射。JNA 可直接按 C 函数名映射，但引入运行时依赖与额外拷贝，不推荐。

**方案 C：纯 Kotlin 替代评估**

| 能力 | 纯 Kotlin 重写可行性 | 建议 |
|---|---|---|
| 本地 `index.json`/DTO/GPX 导出/文件名/缓存目录/对账 | 高（几十~几百行） | Kotlin 实现，逐条按 §2–§3 规格 |
| GPZ V1/V2 编解码 | 中（~250 行，注意 ZigZag/LEB128、V1×100、容错前缀语义） | 可 Kotlin，但为一致性建议仍走 Rust `decode_gpz` |
| 云认证/HTTP/multipart/JSON | 高（Kotlin + OkHttp/Retrofit 或 Ktor） | Kotlin 实现（§1–§2） |
| GPSL0 v3 编解码、summary、Z15/Z21 迷雾光栅化与合并、MVT 解码/分类/渲染、Fog/Region 渲染 | **低**：`gpsl0-core`+`traceveil-etl` 约 360 KB Rust 源码；v3 有 3,219 / 30,805 槽概率表、12-bit 精确乘法 range coder、双速自适应、3 种坐标预测器 + 自动选择、块索引差分 varint + 双层 CRC；MVT 是手写 protobuf 解码 + 扫描线填充；逐字节复刻风险极高（`docs/gpsl0_v3_format.md:1-298`、`docs/gpsl0_format.md:1-390`） | **复用 Rust**（方案 A） |
| 云端上传 | 依赖 GPSL0 编码 + fog 合并 + MVT 分类 | 若不接 Rust，需把整条 ETL 从 Kotlin 重写，不建议 |

**替代边界**：Rust 不可替代的是 Android 平台层（OAuth 浏览器/回环、加密存储、HTTP、JSON、文件、协程调度、地图 SDK 渲染与瓦片层）。任何“纯 Kotlin 实现全部对等”的方案都等于重新实现一个已被 Web(WASM) 与 iOS(XCFramework) 共用的压缩/ETL 引擎，与“单源事实”原则冲突，不建议作为首选；若因包体/构建限制必须去 Rust，至少要保留 Rust 生成的 GPSL0/fog 规范测试向量（`docs/gpsl0_v3_format.md:279-298`、`docs/gpsl0_verification.md`）做对拍。

---

## 6. 常量与键值速查

### 6.1 UserDefaults / SharedPreferences 键（iOS 全量扫描；Android 同名映射即可）

| key | 类型 | 默认 | 定义/使用处 |
|---|---|---|---|
| `traceveil.cloud.serverUrl` | String | `""` | `CloudAuthManager.swift:400-406, 424-428` |
| `traceveil.map.gcjMode` | String (`auto`/`on`/`off`) | `"auto"` | `MapViews.swift:14, 86, 406`；`ExploreMapView.swift:113`；`CoordTransform.swift:8-12` |
| `traceveil.map.style` | String (`standard`/`hybrid`/`imagery`) | `"standard"` | `MapViews.swift:15`；`CoordTransform.swift:32-54` |
| `traceveil.fog.style` | Int（`FogRenderStyle` raw：0 dark/1 midnight/2 paper） | `0` | `ExploreMapView.swift:115, 159-160`；`RustEtlBridge.swift:63-77` |
| `traceveil.fog.lodPref` | String (`hybrid`/`fine`) | `"hybrid"` | `ExploreMapView.swift:21-26, 116, 164-165` |
| `traceveil.fog.opacity` | Double | `215` | `ExploreMapView.swift:117` |
| `traceveil.keepAlive.customMin` | Int | `180` | `DashboardView.swift:12` |
| `traceveil.picker.showAllNus` | Bool | `false` | `DevicePickerSheet.swift:7` |
| `traceveil.lastPeripheralUUID` | String | — | `BleManager.swift:131, 323, 1615` |
| `traceveil.lastPeripheralName` | String | — | `BleManager.swift:132, 138, 1616, 1806` |
| `traceveil.autoReconnect` | Bool | `true` | `BleManager.swift:133, 240` |
| `traceveil.agnss.autoRenew` | Bool | `true` | `BleManager.swift:134, 241` |
| `traceveil.agnss.profile` | String | `EpoProfile.threeDay.rawValue = "3d"` | `BleManager.swift:135, 919`；`EpoCodec.swift:6-8`；`DeviceHubView.swift:51` |

（与数据层直接相关的只有 `traceveil.cloud.serverUrl`、`traceveil.map.gcjMode`、`traceveil.map.style`、`traceveil.fog.style`、`traceveil.fog.lodPref`、`traceveil.fog.opacity`；其余为 BLE/A-GNSS，列出以便 Android 设置迁移时 key 对齐。）

### 6.2 文件与缓存名

| 相对路径（iOS `Documents/` 下） | 写入处 | 说明 |
|---|---|---|
| `Tracks/index.json` | `LocalTrackStore.swift:44-46, 61-64` | `[StoredTrackRecord]` JSON |
| `Tracks/<safeBase>_<unixSec>.<ext>` | `LocalTrackStore.swift:86-94` | 原始 GPZ/GPSL0/其它扩展名 |
| `Tracks/<safeBase>.gpx` | `LocalTrackStore.swift:99-106` | GPX 1.1；同名覆盖 |
| `CloudCache/bootstrap.json` | `CloudSyncStore.swift:102, 161-165, 210` | `CloudBootstrapResponse` |
| `CloudCache/global-fog.bin` | `CloudSyncStore.swift:103, 167-179` | FGP1 最新包 |
| `CloudCache/fog.etag` | `CloudSyncStore.swift:104, 167-179` | ETag 文本 |
| `CloudCache/regions-meta.json` | `CloudSyncStore.swift:105, 485-499` | `/api/regions/meta` 原样 JSON |
| `CloudCache/tracks/<safeId>.gpsl0` | `CloudSyncStore.swift:90-94, 394, 423, 441` | 解码缓存 |
| `CloudCache/mvt/<ver>_<z>_<x>_<y>.mvt` | `CloudSyncStore.swift:96-100, 541-575` | 空瓦片为 0 字节文件 |

### 6.3 数值/协议常量

| 常量 | 值 | 来源 |
|---|---|---|
| 云同步默认端口/回调端口 | `8400..8410` 再回退临时端口；回调路径 `/callback`，host `localhost` | `CloudAuthManager.swift:123-128, 607-609` |
| 授权等待超时 / 回调 HTTP 读超时 / poll 间隔 | 300 s / 2 s / 150 ms | `CloudAuthManager.swift:206, 222, 247-248` |
| PKCE verifier 随机字节 / state 随机字节 | 48 B / 16 B | `CloudAuthManager.swift:469, 617` |
| Token 默认 TTL（无 exp、无 expires_in） | 900 s | `CloudAuthManager.swift:932` |
| Token 提前刷新余量 | 60 s | `CloudAuthManager.swift:697` |
| 云请求超时（bootstrap/fog/upload/gpsl0/query-spatial/regions-meta/tile-version/mvt） | 30 / 45 / 120 / 30 / 20 / 30 / 10 / 20 s | `CloudSyncStore.swift` 对应行（见 2.1） |
| 探测/身份请求超时 | 15 s / 10 s | `CloudAuthManager.swift:516, 903` |
| MVT 内存缓存条数 | 256 | `CloudSyncStore.swift:41-44` |
| MVT 缩放 | `0..10`（iOS 强制 clamp）；父 Z10 ← `tx15>>5, ty15>>5` | `CloudSyncStore.swift:518, 527, 605-607` |
| MVT 空响应状态 | `204`、`404` 当空 | `CloudSyncStore.swift:567` |
| 空间查询单次最大 tileKeys（服务端） | 1600 | `worker/index.ts:32-33` |
| Fog 瓦片/子格 | Z15 / 64×64 / Z21 / 512 B / 256×256 渲染 | `fog.rs:11-16, 376` |
| Fog 连线最大段长 | 500 m | `fog.rs:16` |
| 本地预览点数上限 | 160 | `LocalTrackStore.swift:108` |
| GPZ Full Block 间隔 | 64 个 delta | `track.rs:8, 92-96` |
| GPZ `INT32_MAX` 跳变阈值 / 里程有效段 | `0x7FFF_FFFF` / 5 km（summary 里程） | `track.rs:9, 518` |
| Summary RDP 初始 epsilon / 总顶点上限 / 放大倍数 / 最多迭代 | `0.00015` / `260` / `1.65` / `12` | `track.rs:536-551` |
| Summary 分段阈值 | 相邻点距离 `> 2000 m` 分段；爬升滞回 `3.0 m` | `track.rs:503-527` |
| 回放 tick / 速度档位 | `50 ms`；`1×/8×/32×`（默认 8×） | `ExploreMapView.swift:131, 785, 1233, 1239` |
| GCJ 常量 | `a=6378245.0`、`ee=0.00669342162296594323`、边界 `lon∈[72.004,137.8347] ∧ lat∈[0.8293,55.8271]` | `CoordTransform.swift:57-64`；`coord.rs:8-14` |
| 地球半径 / 周长 | `6_371_000 m` / `40_075.016686 km` | `coord.rs:6-7` |

### 6.4 枚举与显示文案

- `GcjCorrectionMode`：`auto`/`on`/`off`（见 4.1）。
- `FogRenderStyle`：`dark=0`「暗幕」、`midnight=1`「深海蓝」、`paper=2`「羊皮纸」（`RustEtlBridge.swift:63-77`）；实际输出颜色由 Rust `render_fog_tile_rgba` 的 `0→(15,23,42), 1→(51,65,85), 2→(2,6,23)` 决定（见 4.5，枚举名与像素颜色以 Rust 代码为准）。
- `CloudVisitRegion.levelLabel`：0 国家/地区、1 省/州、2 城市、其余 区/县（`RustEtlBridge.swift:144-151`）。
- `FogLodPreference`：`hybrid`、`fine`（`ExploreMapView.swift:21-26`）。

---

## 7. 移植差异、坑点与验收清单

### 7.1 iOS 实现中的“非直觉”行为（Android 必须有意选择：照搬或明确改进）

1. **Date 时间基准**：`Tracks/index.json` 的 `Date` 默认是 Apple 参考日期秒数（2001-01-01），非 Unix 秒。若 Android 只写自己的库可换成 epoch 毫秒/ISO-8601，但需版本字段或独立文件名；若要与 iOS 导出互通必须按参考日期解析（§3.2）。
2. **`parentRid: null` 必须显式输出**（§2.2）；Kotlin 序列化库默认常省略 null。`/api/tracks/upload` 的 `visitedRegions` 若漏掉该 key，Worker 的 D1 绑定可能报 `D1_TYPE_ERROR`。
3. **`meta` 多段表单字段无 Content-Type**；`gpsl0`、`fog` 带 `application/octet-stream`（§2.5）。Worker 以 `typeof metaEntry === "string"` 判断 meta，其他写法（例如把 meta 当 Blob 上传）会被 400 拒绝（`worker/index.ts:617-618`）。
4. **上传响应 `track` 可缺省**：iOS 用 `parsed.track ?? trackMeta` 并只校验 2xx；不校验 `ok` 字段（§2.1）。Android 建议同样以响应 `track.id` 为准，因为 Worker 会重写 `id`（清洗）与 `r2_key`。
5. **iOS 的 `sanitizeTrackId` 与 Worker/前端不同**：iOS/前端 clientEtl 用 `[^a-z0-9_-]+`（不含 `.`），Worker 用 `[^a-z0-9_.-]+`（含 `.`）（§2.5.1）。Android 可沿用 iOS 规则以保持本地 id 稳定；无论哪种都应接受响应返回的 id。
6. **`inferTrackIdentity` 的日期兜底固定 UTC+8**（§2.5.1）；不要用设备时区，否则同一文件在不同地区入库得到不同 `date`。文件名正则只要求 `YYYY[-_]?MM[-_]?DD` 形式且不校验月份范围。
7. **上传后清空 ETag**（§2.4）；如果 Android 保留旧 ETag，下一次 `GET /api/fog` 会拿 304 从而保留过期本地迷雾（与服务端不一致）。
8. **`refreshFromCloud` 的 fog 失败不回滚 bootstrap**（§2.3）；`syncError` 是最后错误，不区分阶段。若 Android 想原子化更新，需要自行设计，但不能改变 API 语义。
9. **`authorizedData` 只在 401 时刷新并重试一次，不处理 302**（§1.6）；若 Cloudflare Access 边缘对 Bearer 失效返回 302 登录页，iOS 会把 302 响应当失败/HTML 交给业务解码而报错。Android 可做得更稳健（401/302 都触发一次刷新，或检测 `Location` 到 Access 登录域并抛“需重新登录”），这属于改进而非对等 bug 复刻；至少 401 行为必须一致。
10. **`URLSession.shared` 默认跟随重定向**用于 discovery/token；Android OkHttp 默认也跟随。但 `LoopbackOAuthServer` 是纯 POSIX 手写 HTTP，只读一次 ≤8192 B；Android 回环实现同样只需解析请求行与 query，不必实现完整 HTTP 服务器。
11. **`isGpsl0` 检查前 5 字节 `"GPSL0"`**；Rust `track.rs:38-40` 的 `"GPL0"` 是死代码错误，勿照搬（§3.10）。
12. **GPZ 解码的容错是“截断/跳字节继续”，不抛错**（§3.9）；本地 `decodeTrack` 对 GPZ 永不因损坏报错，只可能得到较短或空的点列。GPSL0 解码错误则会抛 `gpsl0DecodeFailed`。`saveDownloaded` 对空点列仍会保存原始文件与记录（`gpxFilename=nil`，stats 全零）。
13. **同名 GPX 覆盖**：`<safeBase>.gpx` 不带时间戳（§3.1）。
14. **`reconcileWithCloudTracks` 的候选 id 规则**（逐字符替换为 `_`、不转小写）与 `source_file` 精确匹配（§3.6）；只处理尚未标记上传的本地记录。
15. **`ingestAllPending` 是串行且失败继续**；`ingestingRecordIds` 是全局并发闸（任何一条在入库时所有按钮禁用）（§2.5.2）。
16. **`fog` 渲染输出预乘 RGBA**（§4.5/§4.6）；Android Bitmap 写入前需反预乘。
17. **`/api/regions/meta` 有缓存即不再请求**（`>64 B` 磁盘缓存直到清缓存），而 `/api/regions/tiles/version` 仅内存缓存（进程内首次获取）——若服务端更换 PMTiles 归档，长生命周期进程可能继续用旧版本号拼 MVT 文件名（磁盘缓存命中旧瓦片）。Android 可增加版本刷新策略（改进项，需注意本地 `mvt/` 旧版本文件残留）。
18. **`fogHandle.stats` 在 `upsertTrackLocally` 里用来填 `stats.visitedTilesZ15/exploredCellsZ21/exploredAreaKm2`**（`CloudSyncStore.swift:669-671`），所以 fog 写入顺序必须在重算 stats 之前（iOS 先 `saveFogCache` 再 `upsertTrackLocally`，`395-396`）；Android 若用异步更新，注意顺序。
19. **JSON 数值类型**：`overview_coords` 每点为 `[lon, lat]`（经度在前），`min_lat/max_lat/min_lon/max_lon` 是普通数字；`duration_s/start_time/end_time/created_at/first_ts/last_ts/tileKey` 都是整数；Kotlin 用 `Long` 解析 `tileKey`，用 `Double` 解析统计值。
20. **网络安全**：iOS `Info.plist` 仅声明 `NSAllowsLocalNetworking=true`（`ios/Traceveil/Info.plist:29-33`），允许 `localhost`/局域网明文（本地开发）；其他请求为 HTTPS。Android 的 `network_security_config` 若只为 `localhost`/`127.0.0.1` 开 cleartext 即可支撑本地开发模式与回环。

### 7.2 Android 侧实现映射建议（类/文件清单）

| iOS 源 | Android 建议 |
|---|---|
| `CloudAuthManager.swift` | `moe.mgt.traceveil.core.auth/CloudAuthManager.kt`（`StateFlow<CloudAuthState>`）、`LoopbackOAuthServer.kt`、`CloudCredentialStore.kt`（Keystore/EncryptedSharedPreferences）、`OAuthDiscovery.kt`、`Pkce.kt` |
| `CloudSyncStore.swift` | `moe.mgt.traceveil.core.sync/CloudSyncStore.kt`（`StateFlow<CloudSyncState>` + `Mutex`）、`CloudApi.kt`（OkHttp 拦截器加 Bearer + 401 刷新重试）、`CloudCache.kt`、`RegionTileRepository.kt` |
| `LocalTrackStore.swift` + `GpzCodec.swift` | `moe.mgt.traceveil.core.track/TrackStore.kt`、`TrackIndex.kt`（Kotlinx Serialization 或 Moshi，注意 §7.1-1/2）、`GpxExporter.kt`、`TrackCodec.kt`（并发中已出现 `core/track/TrackModels.kt`，可先核对其字段定义） |
| `RustEtlBridge.swift` | `moe.mgt.traceveil.core.etl/NativeEtl.kt`（JNI external）+ `RustEtlBridge.kt`（封装结果缓冲/异常、DTO 映射）+ `FogRendererHandle.kt`/`RegionRendererHandle.kt`（`AutoCloseable`） |
| `CoordTransform.swift` | `moe.mgt.traceveil.core.geo/CoordTransform.kt`（Kotlin 双精度 `Double`，公式同 §4；`toRadians`/`atan2`/`hypot` 均 IEEE-754 双精度，与 Swift 一致；不要用 `Float`） |
| `EpoCodec.swift` 的端点（仅参考） | `moe.mgt.traceveil.core.epo/EpoEndpoints.kt`（`https://agnss.mgt.moe/api/...`，并发中已出现 `core/epo/EpoModels.kt`）不在本次云同步范围 |

### 7.3 对等验收清单（数据层）

- [ ] `normalizeBaseUrl` 四个单测（`RustEtlTests.swift:90-95`）全部通过。
- [ ] 本地开发模式：`/api/agent/me` 返回 `{local_dev:true}` 时进入 `localDev` 凭证、请求不带 `Authorization`、`expiresAt=Long.MAX_VALUE`。
- [ ] Managed OAuth 全流程对真实 Cloudflare Access 域名可走通：DCR → Custom Tabs → 回环 `/callback` → token → `/api/agent/me`；PKCE `code_challenge` 首字符为字母数字；`state` 不匹配被拒绝；300 s 超时；取消能关闭监听端口；`client_secret` 若返回则在换 token/刷新/撤销中携带。
- [ ] 刷新：`expiresAt-now <= 60` 或 forceRefresh 触发；并发刷新只打一次 token 端点；响应无新 `refresh_token` 时保留旧值；401 时刷新并重放一次。
- [ ] 登出：先清本地凭证再撤销 refresh/access token，清 `CloudCache`。
- [ ] 用真实 `/api/bootstrap` 响应解码 `CloudBootstrapResponse`；`CloudVisitedRegion` 序列化输出 `"parentRid":null`；未知字段忽略；`firstDate:null`/`lastDate:null` 可解码。
- [ ] `GET /api/fog`：带 If-None-Match 的 304 不覆盖本地；200 写 `global-fog.bin`+`fog.etag`；无 ETag 时清除旧 etag；上传后 ETag 清除。
- [ ] 入库：GPZ 与 GPSL0 两种源文件；已是 GPSL0 的源文件不重编码；空轨迹抛 `emptyTrack`；multipart 三个 part 名称/文件名/Content-Type 正确；`meta` JSON 字段与 §2.2 一致；响应 `track.id` 与 `r2_key` 以服务端为准；失败可重试（`uploadedTrackId` 保持空）。
- [ ] 幂等：同一轨迹二次入库 `incrementVisitCount=false`（fog `visit_count` 不重复 +1）；首次 `true`。
- [ ] 行政区：`/api/regions/meta` + Z10 MVT 分类成功后 `meta` 带 `trackRegions`/`visitedRegions`；任一步失败时两个 key 缺失且上传继续成功。
- [ ] 按需加载：`/api/tracks/{id}/gpsl0` 首次下载写 `CloudCache/tracks/<id>.gpsl0`，二次离线可读。
- [ ] 空间查询：3×3 Z15 tileKey（x 环绕、y 不环绕）与服务端返回匹配排序 `firstTs DESC`。
- [ ] 本地库：`Tracks/index.json` 读写往返；新下载置顶；`previewCoords` ≤160 且首尾取样；GPX 字节与 iOS 逐字符一致（时间格式、`%.7f`、`%.1f`、转义）；删除同时清 raw+gpx+index。
- [ ] Rust FFI：用 `docs/gpsl0_v3_format.md:279-298` 的 6 点向量得到 71 字节完全一致码流；`ios/TraceveilTests/RustEtlTests.swift` 的 120 点往返、summary、fog 合并、Z14/Z12/Z4 瓦片渲染在 Android 通过；`gpsl0_free_result` 不泄漏（LeakCanary/ASan 验证）。
- [ ] 坐标：北京/东京 GCJ 锚点、三种模式 `auto/on/off`、`ignoreBounds` 的 `on` 行为与 iOS 数值误差 < 1e-12。
- [ ] 内存与线程：入库 ETL 在后台线程；Fog/Region 句柄渲染可在瓦片线程并发调用；离开页面/清理缓存时正确释放句柄。
