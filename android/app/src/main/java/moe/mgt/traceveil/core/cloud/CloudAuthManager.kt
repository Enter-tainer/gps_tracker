package moe.mgt.traceveil.core.cloud

import android.app.Activity
import android.content.Context
import android.content.Intent
import android.content.SharedPreferences
import android.net.Uri
import android.security.keystore.KeyGenParameterSpec
import android.security.keystore.KeyProperties
import androidx.browser.customtabs.CustomTabsIntent
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.TimeoutCancellationException
import kotlinx.coroutines.currentCoroutineContext
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.update
import kotlinx.coroutines.isActive
import kotlinx.coroutines.suspendCancellableCoroutine
import kotlinx.coroutines.withContext
import kotlinx.coroutines.withTimeout
import kotlinx.coroutines.withTimeoutOrNull
import kotlinx.serialization.encodeToString
import kotlinx.serialization.json.JsonPrimitive
import kotlinx.serialization.json.buildJsonArray
import kotlinx.serialization.json.buildJsonObject
import kotlinx.serialization.json.put
import okhttp3.Call
import okhttp3.Callback
import okhttp3.HttpUrl.Companion.toHttpUrlOrNull
import okhttp3.MediaType.Companion.toMediaType
import okhttp3.OkHttpClient
import okhttp3.Request
import okhttp3.RequestBody.Companion.toRequestBody
import okhttp3.Response
import java.io.IOException
import java.net.InetAddress
import java.net.InetSocketAddress
import java.net.ServerSocket
import java.net.Socket
import java.net.SocketException
import java.net.SocketTimeoutException
import java.security.KeyStore
import java.security.SecureRandom
import java.util.concurrent.TimeUnit
import javax.crypto.Cipher
import javax.crypto.KeyGenerator
import javax.crypto.SecretKey
import javax.crypto.spec.GCMParameterSpec
import kotlin.coroutines.resume
import kotlin.coroutines.resumeWithException
import android.util.Base64 as AndroidBase64

// ---------------------------------------------------------------------------
// Errors (CloudAuthManager.swift:30-54) — messages match iOS verbatim
// ---------------------------------------------------------------------------

sealed class CloudAuthError(
    message: String,
) : Exception(message) {
    object InvalidServerUrl : CloudAuthError("请输入有效的服务器地址（例如 https://your-domain.com）")

    object NotSignedIn : CloudAuthError("尚未登录云端账号")

    object Cancelled : CloudAuthError("已取消登录")

    class DiscoveryFailed(
        detail: String,
    ) : CloudAuthError("OAuth 发现失败：$detail")

    class RegistrationFailed(
        detail: String,
    ) : CloudAuthError("客户端动态注册失败：$detail")

    class CallbackFailed(
        detail: String,
    ) : CloudAuthError("登录回调失败：$detail")

    class TokenExchangeFailed(
        detail: String,
    ) : CloudAuthError("换取 Token 失败：$detail")

    class RefreshFailed(
        detail: String,
    ) : CloudAuthError("刷新 Token 失败：$detail")

    class NetworkError(
        detail: String,
    ) : CloudAuthError("网络错误：$detail")
}

// ---------------------------------------------------------------------------
// State / value types
// ---------------------------------------------------------------------------

data class CloudAuthState(
    val serverUrlInput: String = "",
    val credentials: CloudCredentials? = null,
    val isAuthenticating: Boolean = false,
    val authStatusMessage: String? = null,
    val authError: String? = null,
) {
    val isSignedIn: Boolean get() = credentials != null
    val baseUrl: String? get() = credentials?.url
}

/** Result of [CloudAuthManager.validAccessToken] (iOS `(baseUrl, token?)`). */
data class AccessToken(
    val baseUrl: String,
    val token: String?,
)

// ---------------------------------------------------------------------------
// Pluggable Android boundaries (kept small so the OAuth logic is unit-testable)
// ---------------------------------------------------------------------------

interface CloudCredentialStore {
    fun load(): CloudCredentials?

    fun save(credentials: CloudCredentials)

    fun clear()
}

interface CloudServerUrlStore {
    fun get(): String?

    fun set(value: String)
}

fun interface CloudBrowserLauncher {
    fun open(url: String)
}

interface CloudHttpEngine {
    suspend fun execute(request: Request): Response

    /** Same as [execute] without following redirects (probe of `/api/agent/me`). */
    suspend fun executeNoRedirect(request: Request): Response = execute(request)
}

fun defaultCloudHttpClient(): OkHttpClient =
    OkHttpClient
        .Builder()
        .connectTimeout(20, TimeUnit.SECONDS)
        .readTimeout(120, TimeUnit.SECONDS)
        .writeTimeout(120, TimeUnit.SECONDS)
        .followRedirects(true)
        .build()

private suspend fun Call.awaitResponse(): Response =
    suspendCancellableCoroutine { cont ->
        cont.invokeOnCancellation { runCatching { cancel() } }
        enqueue(
            object : Callback {
                override fun onFailure(
                    call: Call,
                    e: IOException,
                ) {
                    if (cont.isActive) cont.resumeWithException(e)
                }

                override fun onResponse(
                    call: Call,
                    response: Response,
                ) {
                    if (cont.isActive) {
                        try {
                            cont.resume(response)
                        } catch (_: Throwable) {
                            response.close()
                        }
                    } else {
                        response.close()
                    }
                }
            },
        )
    }

class OkHttpCloudEngine(
    private val client: OkHttpClient,
) : CloudHttpEngine {
    override suspend fun execute(request: Request): Response = client.newCall(request).awaitResponse()

    override suspend fun executeNoRedirect(request: Request): Response {
        val noRedirect =
            client
                .newBuilder()
                .followRedirects(false)
                .followSslRedirects(false)
                .build()
        return noRedirect.newCall(request).awaitResponse()
    }
}

// ---------------------------------------------------------------------------
// Android implementations
// ---------------------------------------------------------------------------

private const val CLOUD_PREFS = "traceveil_cloud"
private const val KEY_SERVER_URL = "traceveil.cloud.serverUrl"
private const val KEY_CREDENTIALS = "traceveil.cloud.credentials.v1"
private const val KEYSTORE_ALIAS = "traceveil_cloud_credentials_v1"
private const val GCM_TAG_BITS = 128

/** Stores the server URL in SharedPreferences under the same key as iOS UserDefaults. */
class AndroidServerUrlStore(
    context: Context,
) : CloudServerUrlStore {
    private val prefs: SharedPreferences =
        context.applicationContext.getSharedPreferences(CLOUD_PREFS, Context.MODE_PRIVATE)

    override fun get(): String? = prefs.getString(KEY_SERVER_URL, null)

    override fun set(value: String) {
        prefs.edit().putString(KEY_SERVER_URL, value).apply()
    }
}

/**
 * Encrypts the JSON credential blob with an AES-256-GCM key held in the Android
 * Keystore (alias `traceveil_cloud_credentials_v1`) and stores `[ivLen:1][iv][ciphertext]`
 * Base64 in private SharedPreferences. Mirrors the iOS Keychain entry
 * service `moe.mgt.traceveil.cloud` / account `cf_access_oauth_credentials_v1`.
 */
class AndroidKeystoreCredentialStore(
    context: Context,
) : CloudCredentialStore {
    private val prefs: SharedPreferences =
        context.applicationContext.getSharedPreferences(CLOUD_PREFS, Context.MODE_PRIVATE)

    override fun load(): CloudCredentials? {
        val encoded = prefs.getString(KEY_CREDENTIALS, null) ?: return null
        return try {
            val payload = AndroidBase64.decode(encoded, AndroidBase64.NO_WRAP)
            if (payload.size < 2) return null
            val ivLen = payload[0].toInt() and 0xFF
            if (ivLen <= 0 || 1 + ivLen >= payload.size) return null
            val iv = payload.copyOfRange(1, 1 + ivLen)
            val ciphertext = payload.copyOfRange(1 + ivLen, payload.size)
            val cipher = Cipher.getInstance("AES/GCM/NoPadding")
            cipher.init(Cipher.DECRYPT_MODE, getOrCreateKey(), GCMParameterSpec(GCM_TAG_BITS, iv))
            val plain = cipher.doFinal(ciphertext)
            CloudJson.decodeFromString(CloudCredentials.serializer(), String(plain, Charsets.UTF_8))
        } catch (_: Throwable) {
            null
        }
    }

    override fun save(credentials: CloudCredentials) {
        val json = CloudJson.encodeToString(CloudCredentials.serializer(), credentials).toByteArray(Charsets.UTF_8)
        try {
            val payload = encrypt(json, getOrCreateKey())
            prefs
                .edit()
                .putString(KEY_CREDENTIALS, AndroidBase64.encodeToString(payload, AndroidBase64.NO_WRAP))
                .apply()
        } catch (_: Throwable) {
            // Key may have been invalidated/removed: regenerate once and retry.
            try {
                val ks = KeyStore.getInstance("AndroidKeyStore").apply { load(null) }
                runCatching { ks.deleteEntry(KEYSTORE_ALIAS) }
                val payload = encrypt(json, getOrCreateKey())
                prefs
                    .edit()
                    .putString(KEY_CREDENTIALS, AndroidBase64.encodeToString(payload, AndroidBase64.NO_WRAP))
                    .apply()
            } catch (_: Throwable) {
                // Best effort, matching iOS `guard let data = try? encode else { return }`.
            }
        }
    }

    override fun clear() {
        prefs.edit().remove(KEY_CREDENTIALS).apply()
    }

    private fun encrypt(
        plain: ByteArray,
        key: SecretKey,
    ): ByteArray {
        val cipher = Cipher.getInstance("AES/GCM/NoPadding")
        cipher.init(Cipher.ENCRYPT_MODE, key)
        val iv = cipher.iv
        val ct = cipher.doFinal(plain)
        val out = ByteArray(1 + iv.size + ct.size)
        out[0] = iv.size.toByte()
        System.arraycopy(iv, 0, out, 1, iv.size)
        System.arraycopy(ct, 0, out, 1 + iv.size, ct.size)
        return out
    }

    private fun getOrCreateKey(): SecretKey {
        val keyStore = KeyStore.getInstance("AndroidKeyStore").apply { load(null) }
        val existing =
            try {
                keyStore.getKey(KEYSTORE_ALIAS, null) as? SecretKey
            } catch (_: Throwable) {
                null
            }
        if (existing != null) return existing
        val generator = KeyGenerator.getInstance(KeyProperties.KEY_ALGORITHM_AES, "AndroidKeyStore")
        generator.init(
            KeyGenParameterSpec
                .Builder(
                    KEYSTORE_ALIAS,
                    KeyProperties.PURPOSE_ENCRYPT or KeyProperties.PURPOSE_DECRYPT,
                ).setBlockModes(KeyProperties.BLOCK_MODE_GCM)
                .setEncryptionPaddings(KeyProperties.ENCRYPTION_PADDING_NONE)
                .setKeySize(256)
                .setRandomizedEncryptionRequired(true)
                .build(),
        )
        return generator.generateKey()
    }
}

/** Opens the authorization URL in Chrome Custom Tabs (SFSafariViewController equivalent). */
class AndroidCustomTabsLauncher(
    private val context: Context,
) : CloudBrowserLauncher {
    override fun open(url: String) {
        val customTabs = CustomTabsIntent.Builder().build()
        customTabs.intent.data = Uri.parse(url)
        if (context !is Activity) {
            customTabs.intent.addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
        }
        context.startActivity(customTabs.intent)
    }
}

// ---------------------------------------------------------------------------
// Loopback callback server (CloudAuthManager.swift:116-320)
// ---------------------------------------------------------------------------

internal class LoopbackOAuthServer {
    private val servers = ArrayList<ServerSocket>()
    val port: Int

    @Volatile
    private var cancelled = false

    init {
        var bound4: ServerSocket? = null
        var boundPort = 0
        val candidates: List<Int> = (0 until 11).map { 8400 + it } + 0
        for (candidate in candidates) {
            try {
                val socket = ServerSocket()
                socket.reuseAddress = true
                socket.bind(InetSocketAddress(InetAddress.getByName("127.0.0.1"), candidate), 8)
                bound4 = socket
                boundPort = socket.localPort
                break
            } catch (_: Exception) {
                // try next port
            }
        }
        if (bound4 == null || boundPort <= 0) {
            throw CloudAuthError.CallbackFailed("无法在本地回环端口监听 OAuth 回调")
        }
        servers.add(bound4)
        port = boundPort
        // Best-effort IPv6 loopback listener on the same port (iOS binds ::1 too).
        try {
            val socket6 = ServerSocket()
            socket6.reuseAddress = true
            socket6.bind(InetSocketAddress(InetAddress.getByName("::1"), boundPort), 8)
            servers.add(socket6)
        } catch (_: Exception) {
            // IPv6 loopback unavailable; IPv4 127.0.0.1 is sufficient.
        }
    }

    fun cancel() {
        cancelled = true
        closeAll()
    }

    private fun closeAll() {
        synchronized(servers) {
            for (s in servers) runCatching { s.close() }
        }
    }

    suspend fun waitForCode(
        expectedState: String,
        timeoutMs: Long = 300_000L,
    ): String =
        withContext(Dispatchers.IO) {
            val deadlineNanos = System.nanoTime() + timeoutMs * 1_000_000L
            try {
                while (!cancelled) {
                    if (System.nanoTime() > deadlineNanos) {
                        throw CloudAuthError.CallbackFailed("等待登录回调超时")
                    }
                    var accepted: Socket? = null
                    val snapshot = synchronized(servers) { servers.toList() }
                    for (server in snapshot) {
                        if (server.isClosed) continue
                        try {
                            server.soTimeout = 150
                            accepted = server.accept()
                            if (accepted != null) break
                        } catch (_: SocketTimeoutException) {
                            // poll next listener / check cancellation
                        } catch (_: SocketException) {
                            if (cancelled) throw CloudAuthError.Cancelled
                        } catch (_: Exception) {
                            if (cancelled) throw CloudAuthError.Cancelled
                        }
                    }
                    val client = accepted ?: continue
                    val outcome = handleClient(client, expectedState)
                    if (outcome != null) return@withContext outcome
                }
                throw CloudAuthError.Cancelled
            } finally {
                closeAll()
            }
        }

    private fun handleClient(
        client: Socket,
        expectedState: String,
    ): String? {
        try {
            client.soTimeout = 2000
            val input = client.getInputStream()
            val buf = ByteArray(8192)
            val n =
                try {
                    input.read(buf)
                } catch (_: Exception) {
                    return null
                }
            if (n <= 0) return null
            val reqText = String(buf, 0, n, Charsets.UTF_8)
            val firstLine = reqText.split("\r\n", limit = 2).firstOrNull() ?: return null
            val parts = firstLine.split(" ")
            if (parts.size < 2) return null
            val rawTarget = parts[1]
            val httpUrl = ("http://localhost" + rawTarget).toHttpUrlOrNull()
            if (httpUrl == null) {
                writeHttp(client, "400 Bad Request", "<h3>无效回调请求</h3>")
                return null
            }
            if (httpUrl.encodedPath != "/callback") {
                writeHttp(client, "404 Not Found", "Not found")
                return null
            }
            val oauthError = httpUrl.queryParameter("error")
            val errorDesc = httpUrl.queryParameter("error_description") ?: ""
            if (oauthError != null) {
                writeHttp(client, "400 Bad Request", "<h2>授权失败</h2><p>$oauthError: $errorDesc</p>")
                throw CloudAuthError.CallbackFailed("$oauthError $errorDesc")
            }
            val code = httpUrl.queryParameter("code")
            if (code.isNullOrEmpty()) {
                writeHttp(client, "400 Bad Request", "<h2>缺少授权码</h2>")
                return null
            }
            val state = httpUrl.queryParameter("state")
            if (state != null && expectedState.isNotEmpty() && state != expectedState) {
                writeHttp(client, "400 Bad Request", "<h2>State 校验失败</h2>")
                throw CloudAuthError.CallbackFailed("OAuth state 不匹配")
            }
            writeHttp(client, "200 OK", OK_HTML)
            return code
        } finally {
            runCatching { client.close() }
        }
    }

    private fun writeHttp(
        client: Socket,
        status: String,
        html: String,
    ) {
        val body = html.toByteArray(Charsets.UTF_8)
        val header =
            "HTTP/1.1 $status\r\n" +
                "Content-Type: text/html; charset=utf-8\r\n" +
                "Content-Length: ${body.size}\r\n" +
                "Connection: close\r\n\r\n"
        runCatching {
            val out = client.getOutputStream()
            out.write(header.toByteArray(Charsets.UTF_8))
            out.write(body)
            out.flush()
        }
    }

    private companion object {
        const val OK_HTML = """<!doctype html><html><head><meta charset="utf-8"><meta name="viewport" content="width=device-width,initial-scale=1">
<style>body{font-family:-apple-system,sans-serif;display:flex;align-items:center;justify-content:center;min-height:100vh;margin:0;background:#0f172a;color:#f8fafc;text-align:center;padding:24px;}
.card{max-width:340px;padding:28px;border-radius:18px;background:rgba(30,41,59,0.9);border:1px solid rgba(148,163,184,0.2);}
h2{margin:0 0 8px;font-size:20px;color:#38bdf8;}p{margin:0;font-size:14px;color:#cbd5e1;}</style></head>
<body><div class="card"><h2>Traceveil 授权成功</h2><p>正在自动返回 App…</p></div></body></html>"""
    }
}

// ---------------------------------------------------------------------------
// CloudAuthManager (CloudAuthManager.swift:399-967)
// ---------------------------------------------------------------------------

class CloudAuthManager internal constructor(
    private val credentialStore: CloudCredentialStore,
    private val urlStore: CloudServerUrlStore,
    private val engine: CloudHttpEngine,
    private val browserLauncher: CloudBrowserLauncher?,
    private val clock: () -> Long = System::currentTimeMillis,
    private val random: SecureRandom = SecureRandom(),
    private val probeTimeoutMs: Long = 15_000L,
    private val tokenTimeoutMs: Long = 60_000L,
    private val dcrTimeoutMs: Long = 30_000L,
) {
    constructor(context: Context, client: OkHttpClient = defaultCloudHttpClient()) : this(
        credentialStore = AndroidKeystoreCredentialStore(context),
        urlStore = AndroidServerUrlStore(context),
        engine = OkHttpCloudEngine(client),
        browserLauncher = AndroidCustomTabsLauncher(context),
    )

    private val _state: MutableStateFlow<CloudAuthState>
    val state: StateFlow<CloudAuthState>

    private val refreshLock = Any()
    private var inFlightRefresh: CompletableDeferred<CloudCredentials>? = null

    @Volatile
    private var activeLoopback: LoopbackOAuthServer? = null

    init {
        val loaded = runCatching { credentialStore.load() }.getOrNull()
        val savedUrl = runCatching { urlStore.get() }.getOrNull().orEmpty()
        val input = if (savedUrl.isEmpty()) (loaded?.url ?: "") else savedUrl
        _state = MutableStateFlow(CloudAuthState(serverUrlInput = input, credentials = loaded))
        state = _state.asStateFlow()
    }

    /** Mirrors `CloudAuthManager.serverUrlInput` with its `didSet` persistence. */
    var serverUrlInput: String
        get() = _state.value.serverUrlInput
        set(value) {
            urlStore.set(value)
            _state.update { it.copy(serverUrlInput = value) }
        }

    val credentials: CloudCredentials? get() = _state.value.credentials
    val isSignedIn: Boolean get() = credentials != null
    val baseUrl: String? get() = credentials?.url
    val isAuthenticating: Boolean get() = _state.value.isAuthenticating

    var authStatusMessage: String?
        get() = _state.value.authStatusMessage
        set(value) {
            _state.update { it.copy(authStatusMessage = value) }
        }

    var authError: String?
        get() = _state.value.authError
        set(value) {
            _state.update { it.copy(authError = value) }
        }

    // -----------------------------------------------------------------------
    // Login flow (CloudAuthManager.swift:492-680)
    // -----------------------------------------------------------------------

    /**
     * Runs Cloudflare Access Managed OAuth: probe -> discovery -> DCR -> PKCE ->
     * Custom Tabs -> loopback callback -> token exchange -> identity -> encrypted save.
     *
     * @param context optional Activity/Context used to launch Custom Tabs when this
     *   manager was constructed with the public Android constructor; ignored when a
     *   [CloudBrowserLauncher] was injected.
     */
    suspend fun startLogin(context: Context? = null): CloudCredentials {
        val baseUrl = normalizeBaseUrl(serverUrlInput) ?: throw CloudAuthError.InvalidServerUrl
        serverUrlInput = baseUrl
        _state.update {
            it.copy(
                isAuthenticating = true,
                authError = null,
                authStatusMessage = "正在探测 Cloudflare Access OAuth…",
            )
        }
        try {
            val creds = runLoginFlow(baseUrl, context)
            runCatching { credentialStore.save(creds) }
            _state.update {
                it.copy(
                    credentials = creds,
                    authStatusMessage =
                        if (creds.localDev) {
                            "已连接本地开发服务器"
                        } else {
                            "已登录 ${creds.email ?: baseUrl}"
                        },
                )
            }
            return creds
        } catch (e: CancellationException) {
            activeLoopback?.cancel()
            throw e
        } catch (e: CloudAuthError.Cancelled) {
            _state.update { it.copy(authStatusMessage = null, authError = null) }
            throw e
        } catch (e: Exception) {
            _state.update { it.copy(authError = e.message ?: e.toString()) }
            throw e
        } finally {
            activeLoopback?.cancel()
            activeLoopback = null
            _state.update { it.copy(isAuthenticating = false) }
        }
    }

    /** Cancels an in-flight loopback listener; the waiting [startLogin] throws [CloudAuthError.Cancelled]. */
    fun cancelLogin() {
        activeLoopback?.cancel()
    }

    private suspend fun runLoginFlow(
        baseUrl: String,
        context: Context?,
    ): CloudCredentials {
        // 1. Probe /api/agent/me without following redirects.
        val probeRequest =
            Request
                .Builder()
                .url("$baseUrl/api/agent/me")
                .header("Accept", "application/json")
                .get()
                .build()
        val probeCode: Int
        val probeBody: ByteArray
        val wwwAuthenticate: String?
        val probeResponse =
            try {
                withTimeout(probeTimeoutMs) { engine.executeNoRedirect(probeRequest) }
            } catch (e: TimeoutCancellationException) {
                if (!currentCoroutineContext().isActive) throw e
                throw CloudAuthError.DiscoveryFailed("探测 /api/agent/me 超时")
            }
        probeResponse.use { resp ->
            probeCode = resp.code
            wwwAuthenticate = resp.header("WWW-Authenticate")
            probeBody = resp.body?.bytes() ?: ByteArray(0)
        }
        if (probeCode == 200) {
            val me =
                runCatching {
                    CloudJson.decodeFromString(AgentMeResponse.serializer(), probeBody.utf8Text())
                }.getOrNull()
            if (me?.localDev == true) {
                val nowSec = clock() / 1000L
                return CloudCredentials(
                    url = baseUrl,
                    localDev = true,
                    resource = baseUrl,
                    issuer = null,
                    clientId = "local-dev",
                    clientSecret = null,
                    authorizationEndpoint = "",
                    tokenEndpoint = "",
                    registrationEndpoint = null,
                    revocationEndpoint = null,
                    redirectUri = "",
                    accessToken = "",
                    refreshToken = null,
                    expiresAt = Long.MAX_VALUE,
                    email = "local-dev",
                    sub = null,
                    updatedAt = nowSec,
                )
            }
            throw CloudAuthError.DiscoveryFailed("目标返回 200 但未启用 Cloudflare Access 保护")
        }

        // 2. Discover protected resource metadata.
        var prMetaUrl = "$baseUrl/.well-known/cloudflare-access-protected-resource/"
        if (wwwAuthenticate != null) {
            val match = Regex("resource_metadata=\"([^\"]+)\"", RegexOption.IGNORE_CASE).find(wwwAuthenticate)
            if (match != null) prMetaUrl = match.groupValues[1]
        } else if (probeCode in 300..399) {
            throw CloudAuthError.DiscoveryFailed(
                "收到 $probeCode 重定向但缺少 OAuth 元数据，请确认 Cloudflare Access 已开启 Managed OAuth",
            )
        }
        val prUrl = prMetaUrl.toHttpUrlOrNull() ?: throw CloudAuthError.DiscoveryFailed("无效的 resource_metadata URL")
        val prMeta = fetchJson(prUrl.toString(), ProtectedResourceMetadata.serializer(), "获取 protected-resource 元数据失败")
        val rawAuthServer =
            prMeta.authorizationServers?.firstOrNull()
                ?: prMeta.teamDomain?.let { "https://$it" }
                ?: ""
        if (rawAuthServer.isEmpty()) {
            throw CloudAuthError.DiscoveryFailed("protected-resource 缺少 authorization_servers")
        }
        val authServer = rawAuthServer.trimEnd('/')

        // 3. Authorization server metadata.
        val asUrl =
            "$authServer/.well-known/oauth-authorization-server".toHttpUrlOrNull()
                ?: throw CloudAuthError.DiscoveryFailed("无效的 authorization server 地址")
        val asMeta =
            fetchJson(
                asUrl.toString(),
                OAuthAsMetadata.serializer(),
                "获取 oauth-authorization-server 失败",
            )
        val regEndpoint = asMeta.registrationEndpoint
        if (regEndpoint.isNullOrEmpty()) {
            throw CloudAuthError.RegistrationFailed("认证服务器未提供 registration_endpoint")
        }

        val resource = resourceOrigin(prMeta.resource) ?: baseUrl

        // 4. Loopback callback listener.
        val loopback = LoopbackOAuthServer()
        activeLoopback = loopback
        val redirectUri = "http://localhost:${loopback.port}/callback"

        // 5. Dynamic client registration.
        _state.update { it.copy(authStatusMessage = "正在注册临时 OAuth 客户端…") }
        val registration = registerDynamicClient(regEndpoint, redirectUri, resource)

        // 6. PKCE + authorization URL.
        val pkce = generatePkcePair(random)
        val state = generateState(random)
        val endpointUrl =
            asMeta.authorizationEndpoint.toHttpUrlOrNull()
                ?: throw CloudAuthError.DiscoveryFailed("无效的 authorization_endpoint")
        val authUrl =
            endpointUrl
                .newBuilder()
                .addQueryParameter("client_id", registration.first)
                .addQueryParameter("redirect_uri", redirectUri)
                .addQueryParameter("response_type", "code")
                .addQueryParameter("code_challenge", pkce.challenge)
                .addQueryParameter("code_challenge_method", "S256")
                .addQueryParameter("resource", resource)
                .addQueryParameter("state", state)
                .build()
                .toString()

        _state.update { it.copy(authStatusMessage = "请在弹出的页面完成 Cloudflare Access 登录…") }
        val launcher =
            browserLauncher ?: context?.let { AndroidCustomTabsLauncher(it) }
                ?: throw CloudAuthError.CallbackFailed("无法打开系统浏览器完成登录")
        try {
            launcher.open(authUrl)
        } catch (e: Exception) {
            throw CloudAuthError.CallbackFailed("无法打开系统浏览器完成登录：${e.message ?: ""}")
        }

        val code = loopback.waitForCode(expectedState = state, timeoutMs = 300_000L)

        // 7. Exchange authorization code for tokens.
        _state.update { it.copy(authStatusMessage = "正在换取访问凭证…") }
        val tokens =
            exchangeCode(
                tokenEndpoint = asMeta.tokenEndpoint,
                clientId = registration.first,
                clientSecret = registration.second,
                code = code,
                redirectUri = redirectUri,
                codeVerifier = pkce.verifier,
                resource = resource,
            )
        val accessToken = tokens.accessToken
        if (accessToken.isNullOrEmpty()) {
            throw CloudAuthError.TokenExchangeFailed("响应缺少 access_token")
        }

        val identity = fetchIdentity(baseUrl, accessToken)
        return buildCloudCredentials(
            baseUrl = baseUrl,
            resource = resource,
            issuer = asMeta.issuer ?: authServer,
            clientId = registration.first,
            clientSecret = registration.second,
            authorizationEndpoint = asMeta.authorizationEndpoint,
            tokenEndpoint = asMeta.tokenEndpoint,
            registrationEndpoint = asMeta.registrationEndpoint,
            revocationEndpoint = asMeta.revocationEndpoint,
            redirectUri = redirectUri,
            accessToken = accessToken,
            refreshToken = tokens.refreshToken,
            expiresIn = tokens.expiresIn,
            identityEmail = identity.first,
            identitySub = identity.second,
            nowSec = clock() / 1000L,
        )
    }

    private suspend fun <T> fetchJson(
        url: String,
        serializer: kotlinx.serialization.KSerializer<T>,
        failureMessage: String,
    ): T {
        val request =
            Request
                .Builder()
                .url(url)
                .header("Accept", "application/json")
                .get()
                .build()
        val (code, body) =
            withTimeoutOrNull(30_000L) {
                engine.execute(request).use { resp -> resp.code to (resp.body?.bytes() ?: ByteArray(0)) }
            } ?: throw CloudAuthError.DiscoveryFailed(failureMessage)
        if (code !in 200..299) throw CloudAuthError.DiscoveryFailed(failureMessage)
        return try {
            CloudJson.decodeFromString(serializer, body.utf8Text())
        } catch (_: Exception) {
            throw CloudAuthError.DiscoveryFailed(failureMessage)
        }
    }

    private fun resourceOrigin(resource: String?): String? {
        val r = resource?.trim().orEmpty()
        if (r.isEmpty()) return null
        return try {
            val uri = java.net.URI(r)
            val scheme = uri.scheme ?: return null
            val host = uri.host ?: return null
            if (host.isEmpty()) return null
            val port = if (uri.port >= 0) ":${uri.port}" else ""
            "$scheme://$host$port"
        } catch (_: Exception) {
            null
        }
    }

    private suspend fun registerDynamicClient(
        endpoint: String,
        redirectUri: String,
        resource: String,
    ): Pair<String, String?> {
        val url =
            endpoint.toHttpUrlOrNull()
                ?: throw CloudAuthError.RegistrationFailed("无效的 registration_endpoint")
        val attempt1 =
            buildJsonObject {
                put("redirect_uris", buildJsonArray { add(JsonPrimitive(redirectUri)) })
                put("token_endpoint_auth_method", "none")
                put(
                    "grant_types",
                    buildJsonArray {
                        add(JsonPrimitive("authorization_code"))
                        add(JsonPrimitive("refresh_token"))
                    },
                )
                put("response_types", buildJsonArray { add(JsonPrimitive("code")) })
                put("client_name", "Traceveil Android")
                put("resource", resource)
            }.toString()
        val attempt2 =
            buildJsonObject {
                put("redirect_uris", buildJsonArray { add(JsonPrimitive(redirectUri)) })
                put("token_endpoint_auth_method", "none")
                put("grant_types", buildJsonArray { add(JsonPrimitive("authorization_code")) })
                put("response_types", buildJsonArray { add(JsonPrimitive("code")) })
                put("client_name", "Traceveil Android")
            }.toString()

        var lastErr = ""
        for (bodyJson in listOf(attempt1, attempt2)) {
            val request =
                Request
                    .Builder()
                    .url(url)
                    .header("Content-Type", "application/json")
                    .header("Accept", "application/json")
                    .post(bodyJson.toRequestBody("application/json".toMediaType()))
                    .build()
            val (code, body) =
                try {
                    withTimeout(dcrTimeoutMs) {
                        engine.execute(request).use { resp -> resp.code to (resp.body?.bytes() ?: ByteArray(0)) }
                    }
                } catch (e: TimeoutCancellationException) {
                    if (!currentCoroutineContext().isActive) throw e
                    lastErr = "请求超时"
                    continue
                } catch (e: CancellationException) {
                    throw e
                } catch (e: Exception) {
                    lastErr = e.message ?: e.toString()
                    continue
                }
            val parsed =
                if (code in 200..299) {
                    runCatching {
                        CloudJson.decodeFromString(DynamicClientResponse.serializer(), body.utf8Text())
                    }.getOrNull()
                } else {
                    null
                }
            val clientId = parsed?.clientId
            if (code in 200..299 && !clientId.isNullOrEmpty()) {
                return clientId to parsed.clientSecret
            }
            lastErr = "HTTP $code: ${body.utf8Text().take(200)}"
        }
        throw CloudAuthError.RegistrationFailed(lastErr)
    }

    // -----------------------------------------------------------------------
    // Token access / refresh (CloudAuthManager.swift:689-782)
    // -----------------------------------------------------------------------

    suspend fun validAccessToken(forceRefresh: Boolean = false): AccessToken {
        val creds = credentials ?: throw CloudAuthError.NotSignedIn
        if (creds.localDev) return AccessToken(creds.url, null)
        val now = clock() / 1000L
        if (!forceRefresh && creds.expiresAt - now > 60L) {
            return AccessToken(creds.url, creds.accessToken)
        }
        val refreshed = refreshCredentials()
        return AccessToken(refreshed.url, refreshed.accessToken)
    }

    /**
     * Single-flight refresh: concurrent callers await the same in-flight attempt.
     * Keeps the previous refresh token when the response omits `refresh_token`.
     */
    suspend fun refreshCredentials(): CloudCredentials {
        val (deferred, mine) =
            synchronized(refreshLock) {
                val existing = inFlightRefresh
                if (existing != null) {
                    existing to false
                } else {
                    val created = CompletableDeferred<CloudCredentials>()
                    inFlightRefresh = created
                    created to true
                }
            }
        if (!mine) return deferred.await()
        return try {
            val updated = performRefresh()
            runCatching { credentialStore.save(updated) }
            _state.update { it.copy(credentials = updated, authError = null) }
            deferred.complete(updated)
            updated
        } catch (t: Throwable) {
            deferred.completeExceptionally(t)
            throw t
        } finally {
            synchronized(refreshLock) {
                if (inFlightRefresh === deferred) inFlightRefresh = null
            }
        }
    }

    private fun clearExpiredSession(message: String) {
        runCatching { credentialStore.clear() }
        _state.update {
            it.copy(
                credentials = null,
                authStatusMessage = null,
                authError = message,
            )
        }
    }

    private suspend fun performRefresh(): CloudCredentials {
        val creds = credentials ?: throw CloudAuthError.NotSignedIn
        if (creds.localDev) return creds
        val refreshToken = creds.refreshToken
        if (refreshToken.isNullOrEmpty()) {
            clearExpiredSession("登录会话已失效（缺少 refresh_token），请重新登录")
            throw CloudAuthError.RefreshFailed("无 refresh_token，请重新登录")
        }
        val pairs =
            mutableListOf(
                "grant_type" to "refresh_token",
                "refresh_token" to refreshToken,
                "client_id" to creds.clientId,
                "resource" to creds.resource,
            )
        if (!creds.clientSecret.isNullOrEmpty()) {
            pairs.add("client_secret" to creds.clientSecret)
        }
        val tokens =
            postFormToken(
                endpoint = creds.tokenEndpoint,
                pairs = pairs,
                isRefresh = true,
                timeoutError = { detail -> CloudAuthError.RefreshFailed(detail) },
            )
        val newAccess = tokens.accessToken
        if (newAccess.isNullOrEmpty()) {
            throw CloudAuthError.RefreshFailed(tokens.errorDescription ?: tokens.error ?: "刷新失败")
        }
        val nextRefresh = tokens.refreshToken ?: creds.refreshToken
        // Persist a newly rotated refresh_token immediately before the optional
        // /api/agent/me identity probe so cancellation/backgrounding cannot strand
        // storage on an already-consumed refresh grant.
        if (!tokens.refreshToken.isNullOrEmpty() && tokens.refreshToken != creds.refreshToken) {
            val provisional =
                buildCloudCredentials(
                    baseUrl = creds.url,
                    resource = creds.resource,
                    issuer = creds.issuer,
                    clientId = creds.clientId,
                    clientSecret = creds.clientSecret,
                    authorizationEndpoint = creds.authorizationEndpoint,
                    tokenEndpoint = creds.tokenEndpoint,
                    registrationEndpoint = creds.registrationEndpoint,
                    revocationEndpoint = creds.revocationEndpoint,
                    redirectUri = creds.redirectUri,
                    accessToken = newAccess,
                    refreshToken = nextRefresh,
                    expiresIn = tokens.expiresIn,
                    identityEmail = creds.email,
                    identitySub = creds.sub,
                    nowSec = clock() / 1000L,
                )
            runCatching { credentialStore.save(provisional) }
            _state.update { it.copy(credentials = provisional, authError = null) }
        }
        val identity = fetchIdentity(creds.url, newAccess)
        return buildCloudCredentials(
            baseUrl = creds.url,
            resource = creds.resource,
            issuer = creds.issuer,
            clientId = creds.clientId,
            clientSecret = creds.clientSecret,
            authorizationEndpoint = creds.authorizationEndpoint,
            tokenEndpoint = creds.tokenEndpoint,
            registrationEndpoint = creds.registrationEndpoint,
            revocationEndpoint = creds.revocationEndpoint,
            redirectUri = creds.redirectUri,
            accessToken = newAccess,
            refreshToken = nextRefresh,
            expiresIn = tokens.expiresIn,
            identityEmail = identity.first ?: creds.email,
            identitySub = identity.second ?: creds.sub,
            nowSec = clock() / 1000L,
        )
    }

    /**
     * Executes an authenticated request: attaches `Authorization: Bearer <token>`,
     * and on HTTP 401 refreshes the token once and replays the original request once.
     * Caller owns the returned [Response] and must close it.
     */
    suspend fun authorizedData(request: Request): Response {
        val auth = validAccessToken(forceRefresh = false)
        val first =
            request
                .newBuilder()
                .apply {
                    if (auth.token != null) header("Authorization", "Bearer ${auth.token}")
                }.build()
        val response = engine.execute(first)
        if (response.code == 401 && credentials?.refreshToken != null) {
            response.close()
            val refreshed = validAccessToken(forceRefresh = true)
            val retry =
                request
                    .newBuilder()
                    .apply {
                        if (refreshed.token != null) header("Authorization", "Bearer ${refreshed.token}")
                    }.build()
            return engine.execute(retry)
        }
        return response
    }

    // -----------------------------------------------------------------------
    // HTTP helpers
    // -----------------------------------------------------------------------

    private suspend fun fetchIdentity(
        baseUrl: String,
        accessToken: String,
    ): Pair<String?, String?> {
        val request =
            try {
                Request
                    .Builder()
                    .url("$baseUrl/api/agent/me")
                    .header("Authorization", "Bearer $accessToken")
                    .header("Accept", "application/json")
                    .get()
                    .build()
            } catch (_: Exception) {
                return null to null
            }
        return try {
            val pair =
                withTimeoutOrNull(10_000L) {
                    engine.execute(request).use { resp -> resp.code to (resp.body?.bytes() ?: ByteArray(0)) }
                } ?: return null to null
            if (pair.first !in 200..299) return null to null
            val me = CloudJson.decodeFromString(AgentMeResponse.serializer(), pair.second.utf8Text())
            (me.email ?: me.user?.email) to (me.sub ?: me.user?.sub)
        } catch (e: CancellationException) {
            throw e
        } catch (_: Exception) {
            null to null
        }
    }

    private suspend fun exchangeCode(
        tokenEndpoint: String,
        clientId: String,
        clientSecret: String?,
        code: String,
        redirectUri: String,
        codeVerifier: String,
        resource: String,
    ): TokenEndpointResponse {
        val pairs =
            mutableListOf(
                "grant_type" to "authorization_code",
                "code" to code,
                "client_id" to clientId,
                "redirect_uri" to redirectUri,
                "code_verifier" to codeVerifier,
                "resource" to resource,
            )
        if (!clientSecret.isNullOrEmpty()) pairs.add("client_secret" to clientSecret)
        return postFormToken(tokenEndpoint, pairs) { detail ->
            CloudAuthError.TokenExchangeFailed(detail)
        }
    }

    private suspend fun postFormToken(
        endpoint: String,
        pairs: List<Pair<String, String>>,
        isRefresh: Boolean = false,
        timeoutError: (String) -> CloudAuthError = { detail ->
            CloudAuthError.NetworkError(detail)
        },
    ): TokenEndpointResponse {
        val url =
            endpoint.toHttpUrlOrNull()
                ?: throw if (isRefresh) {
                    CloudAuthError.RefreshFailed("无效的 token_endpoint")
                } else {
                    CloudAuthError.TokenExchangeFailed("无效的 token_endpoint")
                }
        val request =
            Request
                .Builder()
                .url(url)
                .header("Content-Type", "application/x-www-form-urlencoded")
                .header("Accept", "application/json")
                .post(encodeForm(pairs).toRequestBody("application/x-www-form-urlencoded".toMediaType()))
                .build()
        val (code, body) =
            try {
                withTimeout(tokenTimeoutMs) {
                    engine.execute(request).use { resp -> resp.code to (resp.body?.bytes() ?: ByteArray(0)) }
                }
            } catch (e: TimeoutCancellationException) {
                if (!currentCoroutineContext().isActive) throw e
                throw timeoutError("请求超时")
            } catch (e: CancellationException) {
                throw e
            } catch (e: Exception) {
                throw CloudAuthError.NetworkError(e.message ?: e.toString())
            }
        val text = body.utf8Text()
        val parsed =
            try {
                CloudJson.decodeFromString(TokenEndpointResponse.serializer(), text)
            } catch (_: Exception) {
                val detail = "HTTP $code: ${text.take(200)}"
                throw if (isRefresh) {
                    CloudAuthError.RefreshFailed(detail)
                } else {
                    CloudAuthError.TokenExchangeFailed(detail)
                }
            }
        if (code !in 200..299 || parsed.error != null) {
            val detail = parsed.errorDescription ?: parsed.error ?: "HTTP $code"
            if (isRefresh) {
                if (isTerminalRefreshGrantError(parsed.error, parsed.errorDescription)) {
                    val message = "登录会话已过期（$detail），请重新登录"
                    clearExpiredSession(message)
                    throw CloudAuthError.RefreshFailed(message)
                }
                throw CloudAuthError.RefreshFailed(detail)
            }
            throw CloudAuthError.TokenExchangeFailed(detail)
        }
        return parsed
    }

    private fun isTerminalRefreshGrantError(
        errorCode: String?,
        description: String?,
    ): Boolean {
        val code = errorCode?.trim()?.lowercase()
        if (code == "invalid_grant" || code == "invalid_client" || code == "unauthorized_client") {
            return true
        }
        val desc = description?.lowercase() ?: return false
        return desc.contains("grant not found") ||
            desc.contains("invalid_grant") ||
            desc.contains("refresh token") ||
            desc.contains("revoked")
    }

    // -----------------------------------------------------------------------
    // Logout / revocation (CloudAuthManager.swift:784-804)
    // -----------------------------------------------------------------------

    suspend fun logout() {
        val old = credentials
        runCatching { credentialStore.clear() }
        _state.update { it.copy(credentials = null, authStatusMessage = null, authError = null) }
        val revokeEndpoint = old?.revocationEndpoint
        if (old != null && !revokeEndpoint.isNullOrEmpty()) {
            val tokens = listOfNotNull(old.refreshToken, old.accessToken).filter { it.isNotEmpty() }
            for (token in tokens) {
                try {
                    val pairs = mutableListOf("token" to token, "client_id" to old.clientId)
                    if (!old.clientSecret.isNullOrEmpty()) pairs.add("client_secret" to old.clientSecret)
                    val request =
                        Request
                            .Builder()
                            .url(revokeEndpoint)
                            .header("Content-Type", "application/x-www-form-urlencoded")
                            .post(encodeForm(pairs).toRequestBody("application/x-www-form-urlencoded".toMediaType()))
                            .build()
                    withTimeoutOrNull(10_000L) {
                        engine.execute(request).use { /* ignore body */ }
                    }
                } catch (e: CancellationException) {
                    throw e
                } catch (_: Exception) {
                    // Revocation is best effort.
                }
            }
        }
    }
}
