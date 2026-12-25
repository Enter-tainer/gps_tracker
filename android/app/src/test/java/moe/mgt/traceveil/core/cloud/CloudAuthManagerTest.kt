package moe.mgt.traceveil.core.cloud

import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.async
import kotlinx.coroutines.delay
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.withTimeout
import kotlinx.coroutines.withTimeoutOrNull
import kotlinx.coroutines.yield
import okhttp3.HttpUrl.Companion.toHttpUrl
import okhttp3.MediaType.Companion.toMediaType
import okhttp3.Protocol
import okhttp3.Request
import okhttp3.Response
import okhttp3.ResponseBody.Companion.toResponseBody
import okio.Buffer
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test
import java.net.HttpURLConnection
import java.net.URL
import java.security.SecureRandom
import java.util.concurrent.CopyOnWriteArrayList
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicInteger

class CloudAuthManagerTest {
    private class MemoryCredentialStore(
        var creds: CloudCredentials? = null,
    ) : CloudCredentialStore {
        var saves = 0
        var clears = 0

        override fun load(): CloudCredentials? = creds

        override fun save(credentials: CloudCredentials) {
            creds = credentials
            saves++
        }

        override fun clear() {
            creds = null
            clears++
        }
    }

    private class MemoryUrlStore(
        var value: String? = null,
    ) : CloudServerUrlStore {
        override fun get(): String? = value

        override fun set(value: String) {
            this.value = value
        }
    }

    private inner class FakeEngine(
        private val handler: suspend (Request) -> Response,
    ) : CloudHttpEngine {
        val requests = CopyOnWriteArrayList<Request>()
        val bodies = CopyOnWriteArrayList<String>()

        override suspend fun execute(request: Request): Response {
            requests.add(request)
            bodies.add(bodyText(request))
            return handler(request)
        }

        override suspend fun executeNoRedirect(request: Request): Response = execute(request)

        fun countPath(pathSuffix: String): Int = requests.count { it.url.encodedPath.endsWith(pathSuffix) }
    }

    private val fixedNowMs = 1_700_000_000_000L
    private val fixedNowSec = 1_700_000_000L

    private fun bodyText(request: Request): String {
        val body = request.body ?: return ""
        val buffer = Buffer()
        body.writeTo(buffer)
        return buffer.readUtf8()
    }

    private fun response(
        request: Request,
        code: Int,
        body: String = "",
        contentType: String = "application/json",
        headers: Map<String, String> = emptyMap(),
    ): Response {
        val builder =
            Response
                .Builder()
                .request(request)
                .protocol(Protocol.HTTP_1_1)
                .code(code)
                .message(if (code in 200..299) "OK" else "ERR")
        headers.forEach { (k, v) -> builder.header(k, v) }
        builder.body(body.toResponseBody(contentType.toMediaType()))
        return builder.build()
    }

    private fun sampleCredentials(
        accessToken: String = "old-access",
        refreshToken: String? = "old-refresh",
        expiresAt: Long = fixedNowSec + 3600L,
        localDev: Boolean = false,
    ) = CloudCredentials(
        url = "https://host.example",
        localDev = localDev,
        resource = "https://host.example",
        issuer = "https://team.cloudflareaccess.com",
        clientId = "cid",
        clientSecret = "csecret",
        authorizationEndpoint = "https://team.cloudflareaccess.com/cdn-cgi/access/oauth/authorize",
        tokenEndpoint = "https://team.cloudflareaccess.com/cdn-cgi/access/oauth/token",
        registrationEndpoint = "https://team.cloudflareaccess.com/cdn-cgi/access/oauth/register",
        revocationEndpoint = "https://team.cloudflareaccess.com/cdn-cgi/access/oauth/revoke",
        redirectUri = "http://localhost:8400/callback",
        accessToken = accessToken,
        refreshToken = refreshToken,
        expiresAt = expiresAt,
        email = "old@example.com",
        sub = "old-sub",
        updatedAt = 1000L,
    )

    private fun manager(
        store: CloudCredentialStore,
        urlStore: CloudServerUrlStore = MemoryUrlStore(),
        engine: CloudHttpEngine,
        launcher: CloudBrowserLauncher? = null,
        clock: () -> Long = { fixedNowMs },
        probeTimeoutMs: Long? = null,
        tokenTimeoutMs: Long? = null,
        dcrTimeoutMs: Long? = null,
    ): CloudAuthManager =
        CloudAuthManager(
            credentialStore = store,
            urlStore = urlStore,
            engine = engine,
            browserLauncher = launcher,
            clock = clock,
            random = SecureRandom(),
            probeTimeoutMs = probeTimeoutMs ?: 15_000L,
            tokenTimeoutMs = tokenTimeoutMs ?: 60_000L,
            dcrTimeoutMs = dcrTimeoutMs ?: 30_000L,
        )

    private fun missingJwtPayload(
        exp: Long = fixedNowSec + 3600L,
        email: String = "jwt@example.com",
        sub: String = "jwt-sub",
    ): String {
        val header = base64Url("{\"alg\":\"RS256\",\"typ\":\"JWT\"}".toByteArray())
        val payload = base64Url("{\"exp\":$exp,\"email\":\"$email\",\"sub\":\"$sub\"}".toByteArray())
        return "$header.$payload.sig"
    }

    private suspend fun expectCloudAuthError(block: suspend () -> Unit): CloudAuthError {
        try {
            block()
        } catch (e: CloudAuthError) {
            return e
        }
        throw AssertionError("Expected CloudAuthError")
    }

    // -----------------------------------------------------------------------
    // validAccessToken
    // -----------------------------------------------------------------------

    @Test
    fun validAccessToken_notSignedIn_localDev_andCached() =
        runBlocking {
            val engine = FakeEngine { error("no network expected") }
            val store = MemoryCredentialStore(null)
            val m = manager(store, engine = engine)

            val notSignedIn = expectCloudAuthError { m.validAccessToken(false) }
            assertTrue(notSignedIn is CloudAuthError.NotSignedIn)
            assertEquals("尚未登录云端账号", notSignedIn.message)

            store.creds = sampleCredentials(localDev = true, accessToken = "", refreshToken = null, expiresAt = 0L)
            val m2 = manager(store, engine = engine)
            val local = m2.validAccessToken(forceRefresh = false)
            assertEquals("https://host.example", local.baseUrl)
            assertNull(local.token)

            store.creds = sampleCredentials()
            val m3 = manager(store, engine = engine)
            val cached = m3.validAccessToken(forceRefresh = false)
            assertEquals("https://host.example", cached.baseUrl)
            assertEquals("old-access", cached.token)
            assertTrue(engine.requests.isEmpty())
        }

    @Test
    fun validAccessToken_within60sOfExpiry_refreshesAndKeepsOldRefreshTokenWhenOmitted() =
        runBlocking {
            val store =
                MemoryCredentialStore(
                    sampleCredentials(expiresAt = fixedNowSec + 30L), // within 60s margin
                )
            val newAccess = missingJwtPayload(exp = fixedNowSec + 7200L, email = "jwt@example.com", sub = "jwt-sub")
            val engine =
                FakeEngine { req ->
                    when {
                        req.url.encodedPath.endsWith("/oauth/token") -> {
                            response(
                                req,
                                200,
                                """{"access_token":"$newAccess","expires_in":3600,"token_type":"Bearer"}""",
                            )
                        }

                        req.url.encodedPath.endsWith("/api/agent/me") -> {
                            response(
                                req,
                                200,
                                """{"email":"me@example.com","sub":"sub-1","user":{"email":"me@example.com","sub":"sub-1"}}""",
                            )
                        }

                        else -> {
                            error("unexpected ${req.url}")
                        }
                    }
                }
            val m = manager(store, engine = engine)
            val token = m.validAccessToken(forceRefresh = false)
            assertEquals(newAccess, token.token)
            assertEquals("https://host.example", token.baseUrl)
            assertEquals(2, engine.requests.size)
            assertEquals("/cdn-cgi/access/oauth/token", engine.requests[0].url.encodedPath)
            val form = engine.bodies[0]
            assertTrue(form.contains("grant_type=refresh_token"))
            assertTrue(form.contains("refresh_token=old-refresh"))
            assertTrue(form.contains("client_id=cid"))
            assertTrue(form.contains("resource=https%3A%2F%2Fhost.example"))
            assertTrue(form.contains("client_secret=csecret"))
            assertEquals("/api/agent/me", engine.requests[1].url.encodedPath)
            assertEquals("Bearer $newAccess", engine.requests[1].header("Authorization"))

            val updated = store.creds!!
            assertEquals(newAccess, updated.accessToken)
            assertEquals("old-refresh", updated.refreshToken) // response omitted refresh_token
            // JWT exp (fixedNowSec + 7200) takes precedence over expires_in per buildCloudCredentials
            assertEquals(fixedNowSec + 7200L, updated.expiresAt)
            assertEquals("me@example.com", updated.email)
            assertEquals("sub-1", updated.sub)
            assertEquals(fixedNowSec, updated.updatedAt)
            assertEquals(1, store.saves)
            // state flow reflects the refreshed credentials
            assertEquals(newAccess, m.credentials?.accessToken)
        }

    @Test
    fun validAccessToken_forceRefresh_refreshesEvenWhenFresh() =
        runBlocking {
            val store = MemoryCredentialStore(sampleCredentials(expiresAt = fixedNowSec + 3600L))
            val engine =
                FakeEngine { req ->
                    when {
                        req.url.encodedPath.endsWith("/oauth/token") -> {
                            response(
                                req,
                                200,
                                """{"access_token":"new-access","refresh_token":"new-refresh","expires_in":1200}""",
                            )
                        }

                        req.url.encodedPath.endsWith("/api/agent/me") -> {
                            response(req, 200, """{"email":"me@example.com"}""")
                        }

                        else -> {
                            error("unexpected")
                        }
                    }
                }
            val m = manager(store, engine = engine)
            val token = m.validAccessToken(forceRefresh = true)
            assertEquals("new-access", token.token)
            assertEquals("new-refresh", store.creds?.refreshToken)
            assertEquals(fixedNowSec + 1200L, store.creds?.expiresAt)
            assertEquals("me@example.com", store.creds?.email)
            assertEquals("old-sub", store.creds?.sub) // identity response has no sub -> preserve old
        }

    @Test
    fun refreshCredentials_singleFlight_issuesOneTokenRequest() =
        runBlocking {
            val store = MemoryCredentialStore(sampleCredentials(expiresAt = fixedNowSec + 3600L))
            val gate = CompletableDeferred<Unit>()
            val tokenCalls = AtomicInteger(0)
            val engine =
                FakeEngine { req ->
                    when {
                        req.url.encodedPath.endsWith("/oauth/token") -> {
                            tokenCalls.incrementAndGet()
                            gate.await()
                            response(req, 200, """{"access_token":"new-access","refresh_token":"rt-2","expires_in":3600}""")
                        }

                        req.url.encodedPath.endsWith("/api/agent/me") -> {
                            response(req, 200, """{"email":"x@example.com","sub":"s"}""")
                        }

                        else -> {
                            error("unexpected")
                        }
                    }
                }
            val m = manager(store, engine = engine)
            val first = async(Dispatchers.Default) { m.refreshCredentials() }
            val second = async(Dispatchers.Default) { m.refreshCredentials() }
            withTimeout(5000) {
                while (tokenCalls.get() == 0) yield()
            }
            delay(80)
            assertEquals("only one in-flight refresh", 1, tokenCalls.get())
            gate.complete(Unit)
            val a = first.await()
            val b = second.await()
            assertEquals("new-access", a.accessToken)
            assertEquals("new-access", b.accessToken)
            assertEquals(1, tokenCalls.get())
            assertEquals(1, engine.countPath("/api/agent/me"))
            // Rotated refresh_token is saved immediately before fetchIdentity, then again with identity.
            assertEquals(2, store.saves)
        }

    @Test
    fun refreshCredentials_noRefreshToken_throwsRefreshFailed() =
        runBlocking {
            val store = MemoryCredentialStore(sampleCredentials(refreshToken = null, expiresAt = fixedNowSec))
            val engine = FakeEngine { error("no network expected") }
            val m = manager(store, engine = engine)
            val e = expectCloudAuthError { m.refreshCredentials() }
            assertTrue(e is CloudAuthError.RefreshFailed)
            assertEquals("刷新 Token 失败：无 refresh_token，请重新登录", e.message)
            assertTrue(engine.requests.isEmpty())
        }

    @Test
    fun refreshCredentials_grantNotFound_clearsSessionAndThrowsRefreshFailed() =
        runBlocking {
            val store = MemoryCredentialStore(sampleCredentials(expiresAt = fixedNowSec))
            val engine =
                FakeEngine { req ->
                    response(req, 400, """{"error":"invalid_grant","error_description":"grant not found"}""")
                }
            val m = manager(store, engine = engine)
            assertTrue(m.isSignedIn)
            val e = expectCloudAuthError { m.refreshCredentials() }
            assertTrue("expected RefreshFailed, got $e", e is CloudAuthError.RefreshFailed)
            assertFalse("dead session must not remain signed in", m.isSignedIn)
            assertNull(store.creds)
            assertEquals(1, store.clears)
            assertNotNull(m.state.value.authError)
        }

    @Test
    fun refreshCredentials_rotatedTokenSavedBeforeIdentityCancel() =
        runBlocking {
            val store = MemoryCredentialStore(sampleCredentials(expiresAt = fixedNowSec))
            val engine =
                FakeEngine { req ->
                    when {
                        req.url.encodedPath.endsWith("/oauth/token") -> {
                            response(
                                req,
                                200,
                                """{"access_token":"new-access","refresh_token":"rotated-rt","expires_in":3600}""",
                            )
                        }

                        req.url.encodedPath.endsWith("/api/agent/me") -> {
                            throw kotlinx.coroutines.CancellationException("app backgrounded")
                        }

                        else -> {
                            error("unexpected ${req.url}")
                        }
                    }
                }
            val m = manager(store, engine = engine)
            try {
                m.refreshCredentials()
            } catch (_: kotlinx.coroutines.CancellationException) {
                // expected
            }
            assertEquals(
                "rotated refresh_token must be persisted before fetchIdentity can cancel",
                "rotated-rt",
                store.creds?.refreshToken,
            )
            assertEquals("new-access", store.creds?.accessToken)
        }

    @Test
    fun refreshCredentials_errorBody_clearsSessionAndThrowsRefreshFailed() =
        runBlocking {
            val store = MemoryCredentialStore(sampleCredentials(expiresAt = fixedNowSec))
            val engine =
                FakeEngine { req ->
                    response(req, 200, """{"error":"invalid_grant","error_description":"refresh token expired"}""")
                }
            val m = manager(store, engine = engine)
            val e = expectCloudAuthError { m.refreshCredentials() }
            assertTrue(e is CloudAuthError.RefreshFailed)
            assertTrue(e.message!!.contains("refresh token expired"))
            assertFalse(m.isSignedIn)
            assertNull(store.creds)
            assertEquals(1, store.clears)
        }

    @Test
    fun refreshCredentials_responseWithoutAccessTokenOrError_throwsRefreshFailed() =
        runBlocking {
            val store = MemoryCredentialStore(sampleCredentials(expiresAt = fixedNowSec))
            val engine =
                FakeEngine { req ->
                    response(req, 200, """{"token_type":"Bearer","expires_in":3600}""")
                }
            val m = manager(store, engine = engine)
            val e = expectCloudAuthError { m.refreshCredentials() }
            assertTrue(e is CloudAuthError.RefreshFailed)
            assertEquals("刷新 Token 失败：刷新失败", e.message)
        }

    @Test
    fun refreshCredentials_httpFailure_clearsSessionOnTerminalGrantError() =
        runBlocking {
            val store = MemoryCredentialStore(sampleCredentials(expiresAt = fixedNowSec))
            val engine =
                FakeEngine { req ->
                    response(req, 400, """{"error":"invalid_grant","error_description":"bad token"}""")
                }
            val m = manager(store, engine = engine)
            val e = expectCloudAuthError { m.refreshCredentials() }
            assertTrue(e is CloudAuthError.RefreshFailed)
            assertTrue(e.message!!.contains("bad token"))
            assertFalse(m.isSignedIn)
            assertNull(store.creds)
            assertEquals(1, store.clears)
        }

    // -----------------------------------------------------------------------
    // authorizedData (401 -> refresh -> retry exactly once)
    // -----------------------------------------------------------------------

    @Test
    fun authorizedData_401_refreshesAndRetriesOriginalRequestOnce() =
        runBlocking {
            val store = MemoryCredentialStore(sampleCredentials(expiresAt = fixedNowSec + 3600L))
            val dataCalls = AtomicInteger(0)
            val engine =
                FakeEngine { req ->
                    when {
                        req.url.encodedPath.endsWith("/api/data") -> {
                            if (dataCalls.incrementAndGet() == 1) {
                                response(req, 401, """{"error":"expired"}""")
                            } else {
                                response(req, 200, """{"ok":true}""")
                            }
                        }

                        req.url.encodedPath.endsWith("/oauth/token") -> {
                            response(
                                req,
                                200,
                                """{"access_token":"new-access","expires_in":3600}""",
                            )
                        }

                        req.url.encodedPath.endsWith("/api/agent/me") -> {
                            response(req, 200, """{"email":"me@example.com"}""")
                        }

                        else -> {
                            error("unexpected ${req.url}")
                        }
                    }
                }
            val m = manager(store, engine = engine)
            val request =
                Request
                    .Builder()
                    .url("https://host.example/api/data")
                    .header("X-Custom", "v")
                    .get()
                    .build()
            val result =
                m.authorizedData(request).use { resp ->
                    assertEquals(200, resp.code)
                    resp.body!!.string()
                }
            assertEquals("""{"ok":true}""", result)
            assertEquals(2, dataCalls.get())
            assertEquals(1, engine.countPath("/oauth/token"))
            val dataRequests = engine.requests.filter { it.url.encodedPath.endsWith("/api/data") }
            assertEquals(2, dataRequests.size)
            assertEquals("Bearer old-access", dataRequests[0].header("Authorization"))
            assertEquals("Bearer new-access", dataRequests[1].header("Authorization"))
            assertEquals("v", dataRequests[0].header("X-Custom"))
            assertEquals("v", dataRequests[1].header("X-Custom"))
            assertEquals("new-access", store.creds?.accessToken)
        }

    @Test
    fun authorizedData_retryAlso401_returnsSecond401WithoutSecondRefresh() =
        runBlocking {
            val store = MemoryCredentialStore(sampleCredentials(expiresAt = fixedNowSec + 3600L))
            val dataCalls = AtomicInteger(0)
            val engine =
                FakeEngine { req ->
                    when {
                        req.url.encodedPath.endsWith("/api/data") -> {
                            dataCalls.incrementAndGet()
                            response(req, 401, """{"error":"still unauthorized"}""")
                        }

                        req.url.encodedPath.endsWith("/oauth/token") -> {
                            response(
                                req,
                                200,
                                """{"access_token":"new-access","expires_in":3600}""",
                            )
                        }

                        req.url.encodedPath.endsWith("/api/agent/me") -> {
                            response(req, 200, """{}""")
                        }

                        else -> {
                            error("unexpected")
                        }
                    }
                }
            val m = manager(store, engine = engine)
            val request =
                Request
                    .Builder()
                    .url("https://host.example/api/data")
                    .get()
                    .build()
            val code = m.authorizedData(request).use { it.code }
            assertEquals(401, code)
            assertEquals(2, dataCalls.get())
            assertEquals(1, engine.countPath("/oauth/token"))
        }

    @Test
    fun authorizedData_401WithoutRefreshToken_doesNotRefreshOrRetry() =
        runBlocking {
            val store = MemoryCredentialStore(sampleCredentials(refreshToken = null, expiresAt = fixedNowSec + 3600L))
            val dataCalls = AtomicInteger(0)
            val engine =
                FakeEngine { req ->
                    dataCalls.incrementAndGet()
                    response(req, 401, """{"error":"expired"}""")
                }
            val m = manager(store, engine = engine)
            val code =
                m
                    .authorizedData(
                        Request
                            .Builder()
                            .url("https://host.example/api/data")
                            .get()
                            .build(),
                    ).use { it.code }
            assertEquals(401, code)
            assertEquals(1, dataCalls.get())
            assertEquals(1, engine.requests.size)
        }

    @Test
    fun authorizedData_localDev_sendsNoAuthorizationHeader() =
        runBlocking {
            val store = MemoryCredentialStore(sampleCredentials(localDev = true, accessToken = "", refreshToken = null, expiresAt = 0L))
            val engine = FakeEngine { req -> response(req, 200, "[]") }
            val m = manager(store, engine = engine)
            m
                .authorizedData(
                    Request
                        .Builder()
                        .url("https://host.example/api/bootstrap")
                        .get()
                        .build(),
                ).use { resp ->
                    assertEquals(200, resp.code)
                    assertNull(engine.requests.single().header("Authorization"))
                }
        }

    // -----------------------------------------------------------------------
    // logout
    // -----------------------------------------------------------------------

    @Test
    fun logout_clearsCredentialsAndRevokesRefreshThenAccessTokens() =
        runBlocking {
            val store = MemoryCredentialStore(sampleCredentials())
            val engine = FakeEngine { req -> response(req, 200, "{}") }
            val m = manager(store, engine = engine)
            m.authStatusMessage = "已登录 old@example.com"
            m.authError = "some error"
            m.logout()
            assertNull(store.creds)
            assertEquals(1, store.clears)
            assertNull(m.credentials)
            assertFalse(m.isSignedIn)
            assertNull(m.authStatusMessage)
            assertNull(m.authError)
            assertEquals(2, engine.requests.size)
            assertTrue(engine.requests.all { it.url.toString() == "https://team.cloudflareaccess.com/cdn-cgi/access/oauth/revoke" })
            val bodies = engine.bodies
            assertTrue(bodies[0].contains("token=old-refresh"))
            assertTrue(bodies[0].contains("client_id=cid"))
            assertTrue(bodies[0].contains("client_secret=csecret"))
            assertTrue(bodies[1].contains("token=old-access"))
            assertTrue(engine.requests.all { it.method == "POST" && it.header("Content-Type") == "application/x-www-form-urlencoded" })
        }

    @Test
    fun logout_withoutRevocationEndpoint_orLocalDev_onlyClearsLocally() =
        runBlocking {
            val store = MemoryCredentialStore(sampleCredentials().copy(revocationEndpoint = null))
            val engine = FakeEngine { error("no network expected") }
            val m = manager(store, engine = engine)
            m.logout()
            assertNull(store.creds)
            assertTrue(engine.requests.isEmpty())
        }

    // -----------------------------------------------------------------------
    // startLogin
    // -----------------------------------------------------------------------

    @Test
    fun startLogin_invalidServerUrl_throwsAndDoesNotTouchNetwork() =
        runBlocking {
            val urlStore = MemoryUrlStore("ftp://bad.example")
            val engine = FakeEngine { error("no network expected") }
            val m = manager(MemoryCredentialStore(), urlStore, engine)
            val e = expectCloudAuthError { m.startLogin(null) }
            assertTrue(e is CloudAuthError.InvalidServerUrl)
            assertEquals("请输入有效的服务器地址（例如 https://your-domain.com）", e.message)
            assertTrue(engine.requests.isEmpty())
            assertFalse(m.isAuthenticating)
        }

    @Test
    fun startLogin_localDevProbe_createsLocalCredentialsAndPersistsNormalizedUrl() =
        runBlocking {
            val urlStore = MemoryUrlStore("http://127.0.0.1:8787/")
            val store = MemoryCredentialStore()
            var browserOpened = false
            val engine =
                FakeEngine { req ->
                    assertEquals("http://127.0.0.1:8787/api/agent/me", req.url.toString())
                    assertEquals("application/json", req.header("Accept"))
                    response(req, 200, """{"local_dev":true,"email":"local@dev","sub":"local-dev"}""")
                }
            val m = manager(store, urlStore, engine, launcher = { browserOpened = true })
            val creds = m.startLogin(null)
            assertFalse(browserOpened)
            assertTrue(creds.localDev)
            assertEquals("http://127.0.0.1:8787", creds.url)
            assertEquals("http://127.0.0.1:8787", creds.resource)
            assertEquals("local-dev", creds.clientId)
            assertEquals("", creds.accessToken)
            assertNull(creds.refreshToken)
            assertEquals(Long.MAX_VALUE, creds.expiresAt)
            assertEquals("local-dev", creds.email)
            assertNull(creds.sub)
            assertEquals("http://127.0.0.1:8787", m.serverUrlInput)
            assertEquals("http://127.0.0.1:8787", urlStore.value)
            assertEquals("已连接本地开发服务器", m.authStatusMessage)
            assertNull(m.authError)
            assertFalse(m.isAuthenticating)
            assertTrue(m.isSignedIn)
            assertEquals(creds, store.creds)
            assertEquals(1, store.saves)
        }

    @Test
    fun startLogin_probe200WithoutLocalDev_throwsDiscoveryFailedAndClearsFlags() =
        runBlocking {
            val urlStore = MemoryUrlStore("host.example/")
            val engine = FakeEngine { req -> response(req, 200, """{"local_dev":false,"email":"a@b.c"}""") }
            val m = manager(MemoryCredentialStore(), urlStore, engine)
            val e = expectCloudAuthError { m.startLogin(null) }
            assertTrue(e is CloudAuthError.DiscoveryFailed)
            assertEquals("OAuth 发现失败：目标返回 200 但未启用 Cloudflare Access 保护", e.message)
            assertFalse(m.isAuthenticating)
            assertEquals(e.message, m.authError)
            assertEquals(
                "https://host.example/api/agent/me",
                engine.requests
                    .single()
                    .url
                    .toString(),
            )
        }

    @Test
    fun startLogin_redirectWithoutWwwAuthenticate_throwsDiscoveryFailed() =
        runBlocking {
            val urlStore = MemoryUrlStore("host.example")
            val engine = FakeEngine { req -> response(req, 302, "") }
            val m = manager(MemoryCredentialStore(), urlStore, engine)
            val e = expectCloudAuthError { m.startLogin(null) }
            assertTrue(e is CloudAuthError.DiscoveryFailed)
            assertTrue(e.message!!.contains("重定向但缺少 OAuth 元数据"))
        }

    @Test
    fun startLogin_fullManagedOAuthFlow_withLoopbackCallbackAndDcr() =
        runBlocking {
            val urlStore = MemoryUrlStore("host.example")
            val store = MemoryCredentialStore()
            val jwtExp = fixedNowSec + 5400L
            val accessToken = missingJwtPayload(exp = jwtExp, email = "jwt@example.com", sub = "jwt-sub")
            val dcrAttempts = AtomicInteger(0)
            val tokenForms = CopyOnWriteArrayList<String>()
            val tokenRequestCount = AtomicInteger(0)

            val engine =
                FakeEngine { req ->
                    when {
                        req.url.encodedPath == "/api/agent/me" && req.method == "GET" -> {
                            when {
                                req.header("Authorization") == null -> {
                                    response(
                                        req,
                                        401,
                                        "",
                                        headers =
                                            mapOf(
                                                "WWW-Authenticate" to
                                                    "Bearer realm=\"cloudflare-access\", resource_metadata=\"https://host.example/.well-known/cloudflare-access-protected-resource\"",
                                            ),
                                    )
                                }

                                req.header("Authorization") == "Bearer $accessToken" -> {
                                    response(
                                        req,
                                        200,
                                        """{"email":"me@example.com","sub":"sub-1","user":{"email":"me@example.com","sub":"sub-1"}}""",
                                    )
                                }

                                else -> {
                                    response(req, 401, """{"error":"bad token"}""")
                                }
                            }
                        }

                        req.url.host == "host.example" && req.url.encodedPath == "/.well-known/cloudflare-access-protected-resource" -> {
                            response(
                                req,
                                200,
                                """{"resource":"https://host.example","team_domain":"team.cloudflareaccess.com","authorization_servers":["https://team.cloudflareaccess.com/"]}""",
                            )
                        }

                        req.url.host == "team.cloudflareaccess.com" && req.url.encodedPath == "/.well-known/oauth-authorization-server" -> {
                            response(
                                req,
                                200,
                                """{"issuer":"https://team.cloudflareaccess.com","authorization_endpoint":"https://team.cloudflareaccess.com/cdn-cgi/access/oauth/authorize","token_endpoint":"https://team.cloudflareaccess.com/cdn-cgi/access/oauth/token","registration_endpoint":"https://team.cloudflareaccess.com/cdn-cgi/access/oauth/register","revocation_endpoint":"https://team.cloudflareaccess.com/cdn-cgi/access/oauth/revoke"}""",
                            )
                        }

                        req.url.host == "team.cloudflareaccess.com" && req.url.encodedPath == "/cdn-cgi/access/oauth/register" -> {
                            dcrAttempts.incrementAndGet()
                            response(req, 201, """{"client_id":"dyn-client-1","token_endpoint_auth_method":"none"}""")
                        }

                        req.url.host == "team.cloudflareaccess.com" && req.url.encodedPath == "/cdn-cgi/access/oauth/token" -> {
                            tokenRequestCount.incrementAndGet()
                            tokenForms.add(bodyText(req))
                            response(
                                req,
                                200,
                                """{"access_token":"$accessToken","refresh_token":"rt-1","expires_in":3600,"token_type":"Bearer"}""",
                            )
                        }

                        else -> {
                            error("unexpected request ${req.method} ${req.url}")
                        }
                    }
                }

            var capturedAuthUrl: String? = null
            var callbackStatus: Int = -1
            val launcher =
                CloudBrowserLauncher { authUrl ->
                    capturedAuthUrl = authUrl
                    Thread {
                        try {
                            Thread.sleep(120)
                            val u = authUrl.toHttpUrl()
                            val redirectUri = u.queryParameter("redirect_uri")!!
                            val state = u.queryParameter("state")!!
                            val conn = URL("$redirectUri?code=AUTHCODE-123&state=$state").openConnection() as HttpURLConnection
                            conn.connectTimeout = 3000
                            conn.readTimeout = 3000
                            callbackStatus = conn.responseCode
                            conn.inputStream.readBytes()
                            conn.disconnect()
                        } catch (_: Exception) {
                        }
                    }.start()
                }

            val m = manager(store, urlStore, engine, launcher)
            val creds = m.startLogin(null)

            // Discovery / DCR / token requests
            val regReq = engine.requests.first { it.url.encodedPath.endsWith("/oauth/register") }
            assertEquals("POST", regReq.method)
            assertEquals("application/json", regReq.header("Content-Type"))
            val regBody = bodyText(regReq)
            assertTrue(regBody.contains("\"client_name\":\"Traceveil Android\""))
            assertTrue(regBody.contains("\"token_endpoint_auth_method\":\"none\""))
            assertTrue(regBody.contains("\"response_types\":[\"code\"]"))
            assertTrue(regBody.contains("\"resource\":\"https://host.example\""))
            assertTrue(regBody.contains("\"redirect_uris\":[\"http://localhost:"))
            assertTrue(regBody.contains("\"grant_types\":[\"authorization_code\",\"refresh_token\"]"))
            assertEquals(1, dcrAttempts.get())

            // Authorization URL matches iOS query parameters
            assertNotNull(capturedAuthUrl)
            val authUrl = capturedAuthUrl!!.toHttpUrl()
            assertEquals("team.cloudflareaccess.com", authUrl.host)
            assertEquals("/cdn-cgi/access/oauth/authorize", authUrl.encodedPath)
            assertEquals("dyn-client-1", authUrl.queryParameter("client_id"))
            assertEquals("code", authUrl.queryParameter("response_type"))
            assertEquals("S256", authUrl.queryParameter("code_challenge_method"))
            assertEquals("https://host.example", authUrl.queryParameter("resource"))
            val redirectUri = authUrl.queryParameter("redirect_uri")!!
            assertTrue(redirectUri.matches(Regex("http://localhost:(8400|840[1-9]|8410|\\d{1,5})/callback")))
            assertTrue(authUrl.queryParameter("code_challenge")!!.matches(Regex("[A-Za-z0-9_-]{43}")))
            assertTrue(authUrl.queryParameter("state")!!.matches(Regex("[A-Za-z0-9_-]{22}")))
            assertEquals(200, callbackStatus)

            // Token exchange form
            assertEquals(1, tokenRequestCount.get())
            val form = tokenForms.single()
            assertTrue(form.contains("grant_type=authorization_code"))
            assertTrue(form.contains("code=AUTHCODE-123"))
            assertTrue(form.contains("client_id=dyn-client-1"))
            assertTrue(form.contains("redirect_uri=" + percentEncodeFormComponent(redirectUri)))
            assertTrue(form.contains("resource=https%3A%2F%2Fhost.example"))
            val verifier = form.substringAfter("code_verifier=").substringBefore("&")
            assertEquals(64, verifier.length)
            assertEquals(base64Url(sha256(verifier.toByteArray(Charsets.UTF_8))), authUrl.queryParameter("code_challenge"))
            assertFalse("first DCR attempt succeeded so client_secret must be absent", form.contains("client_secret="))

            // Resulting credentials
            assertEquals("https://host.example", creds.url)
            assertFalse(creds.localDev)
            assertEquals("https://host.example", creds.resource)
            assertEquals("dyn-client-1", creds.clientId)
            assertNull(creds.clientSecret)
            assertEquals(accessToken, creds.accessToken)
            assertEquals("rt-1", creds.refreshToken)
            assertEquals(jwtExp, creds.expiresAt)
            assertEquals("me@example.com", creds.email)
            assertEquals("sub-1", creds.sub)
            assertEquals("https://team.cloudflareaccess.com", creds.issuer)
            assertEquals(redirectUri, creds.redirectUri)
            assertEquals("https://team.cloudflareaccess.com/cdn-cgi/access/oauth/revoke", creds.revocationEndpoint)
            assertEquals(fixedNowSec, creds.updatedAt)
            assertEquals(creds, store.creds)
            assertEquals("已登录 me@example.com", m.authStatusMessage)
            assertNull(m.authError)
            assertFalse(m.isAuthenticating)
            assertTrue(m.isSignedIn)
            // identity endpoint called once with the new access token (probe + identity = 2 total)
            assertEquals(2, engine.countPath("/api/agent/me"))
        }

    @Test
    fun startLogin_dcrFallsBackToSecondAttemptWithoutResourceOrRefreshGrant() =
        runBlocking {
            val urlStore = MemoryUrlStore("host.example")
            val store = MemoryCredentialStore()
            val accessToken = missingJwtPayload(exp = fixedNowSec + 1000L)
            val dcrBodies = CopyOnWriteArrayList<String>()
            val engine =
                FakeEngine { req ->
                    when {
                        req.url.encodedPath == "/api/agent/me" -> {
                            if (req.header("Authorization") == null) {
                                response(
                                    req,
                                    401,
                                    "",
                                    headers = mapOf("WWW-Authenticate" to "Bearer resource_metadata=\"https://host.example/prm\""),
                                )
                            } else {
                                response(req, 200, """{"email":"second@example.com","sub":"s2"}""")
                            }
                        }

                        req.url.host == "host.example" && req.url.encodedPath == "/prm" -> {
                            response(req, 200, """{"resource":"https://host.example/api","authorization_servers":["https://as.example"]}""")
                        }

                        req.url.host == "as.example" && req.url.encodedPath == "/.well-known/oauth-authorization-server" -> {
                            response(
                                req,
                                200,
                                """{"authorization_endpoint":"https://as.example/auth","token_endpoint":"https://as.example/token","registration_endpoint":"https://as.example/register"}""",
                            )
                        }

                        req.url.host == "as.example" && req.url.encodedPath == "/register" -> {
                            val body = bodyText(req)
                            dcrBodies.add(body)
                            if (dcrBodies.size == 1) {
                                response(req, 400, """{"error":"invalid_client_metadata"}""")
                            } else {
                                response(req, 200, """{"client_id":"cid-2","client_secret":"shh-secret"}""")
                            }
                        }

                        req.url.host == "as.example" && req.url.encodedPath == "/token" -> {
                            val form = bodyText(req)
                            assertTrue("client_secret must be sent when DCR returned one", form.contains("client_secret=shh-secret"))
                            response(req, 200, """{"access_token":"$accessToken","refresh_token":"rt-2","expires_in":600}""")
                        }

                        else -> {
                            error("unexpected ${req.url}")
                        }
                    }
                }
            val launcher =
                CloudBrowserLauncher { authUrl ->
                    Thread {
                        try {
                            Thread.sleep(100)
                            val u = authUrl.toHttpUrl()
                            val conn =
                                URL("${u.queryParameter("redirect_uri")}?code=C2&state=${u.queryParameter("state")}")
                                    .openConnection() as HttpURLConnection
                            conn.connectTimeout = 3000
                            conn.readTimeout = 3000
                            conn.inputStream.readBytes()
                            conn.disconnect()
                        } catch (_: Exception) {
                        }
                    }.start()
                }
            val m = manager(store, urlStore, engine, launcher)
            val creds = m.startLogin(null)
            assertEquals(2, dcrBodies.size)
            assertTrue(dcrBodies[0].contains("\"resource\":"))
            assertTrue(dcrBodies[0].contains("\"refresh_token\""))
            assertFalse(dcrBodies[1].contains("\"resource\":"))
            assertFalse(dcrBodies[1].contains("\"refresh_token\""))
            assertEquals("shh-secret", creds.clientSecret)
            assertEquals("cid-2", creds.clientId)
            assertEquals("https://as.example", creds.issuer)
            assertEquals("https://as.example/token", creds.tokenEndpoint)
            assertEquals("https://host.example", creds.resource) // resource_metadata.resource reduced to origin
            assertEquals("second@example.com", creds.email)
            assertEquals("s2", creds.sub)
        }

    // -----------------------------------------------------------------------
    // Timeout vs cancellation
    // -----------------------------------------------------------------------

    @Test
    fun startLogin_probeTimeout_throwsDiscoveryFailedInsteadOfCancellation() =
        runBlocking {
            val urlStore = MemoryUrlStore("host.example")
            val engine =
                FakeEngine { req ->
                    delay(10_000)
                    response(req, 200, """{"local_dev":true}""")
                }
            val m = manager(MemoryCredentialStore(), urlStore, engine, probeTimeoutMs = 60L)

            val started = System.nanoTime()
            val e = expectCloudAuthError { m.startLogin(null) }
            val elapsedMs = (System.nanoTime() - started) / 1_000_000L

            assertTrue("probe timeout should fail quickly, took ${elapsedMs}ms", elapsedMs < 3_000L)
            assertTrue("probe timeout must be DiscoveryFailed, got ${e.javaClass.simpleName}", e is CloudAuthError.DiscoveryFailed)
            assertTrue(e.message!!.contains("超时"))
            assertEquals(e.message, m.authError)
            assertFalse(m.isAuthenticating)
        }

    @Test
    fun startLogin_parentCancellationStillCancels() =
        runBlocking {
            val engine =
                FakeEngine { req ->
                    delay(10_000)
                    response(req, 200, """{"local_dev":true}""")
                }
            val m = manager(MemoryCredentialStore(), MemoryUrlStore("host.example"), engine)

            val outcome =
                withTimeoutOrNull(60L) {
                    m.startLogin(null)
                    "completed"
                }

            assertNull("outer cancellation must not be converted into a normal result", outcome)
            assertNull(m.authError)
            assertFalse(m.isAuthenticating)
        }

    @Test
    fun refreshCredentials_tokenTimeout_throwsRefreshFailedAndNextRefreshWorks() =
        runBlocking {
            val store = MemoryCredentialStore(sampleCredentials(expiresAt = fixedNowSec + 30L))
            val newAccess = missingJwtPayload(exp = fixedNowSec + 7200L)
            val tokenCalls = AtomicInteger(0)
            val engine =
                FakeEngine { req ->
                    when {
                        req.url.encodedPath.endsWith("/oauth/token") -> {
                            if (tokenCalls.incrementAndGet() == 1) {
                                delay(10_000)
                                response(req, 200, "{}")
                            } else {
                                response(
                                    req,
                                    200,
                                    """{"access_token":"$newAccess","refresh_token":"rt-timeout","expires_in":3600}""",
                                )
                            }
                        }

                        req.url.encodedPath.endsWith("/api/agent/me") -> {
                            response(req, 200, """{"email":"timeout@example.com"}""")
                        }

                        else -> {
                            error("unexpected ${req.url}")
                        }
                    }
                }
            val m = manager(store, engine = engine, tokenTimeoutMs = 60L)

            val started = System.nanoTime()
            val e = expectCloudAuthError { m.refreshCredentials() }
            val elapsedMs = (System.nanoTime() - started) / 1_000_000L

            assertTrue("token timeout should fail quickly, took ${elapsedMs}ms", elapsedMs < 3_000L)
            assertTrue("token timeout must be RefreshFailed, got ${e.javaClass.simpleName}", e is CloudAuthError.RefreshFailed)
            assertEquals("刷新 Token 失败：请求超时", e.message)
            assertEquals(1, tokenCalls.get())

            // The single-flight slot clears after a timeout so the caller can retry immediately.
            val updated = m.refreshCredentials()
            assertEquals(newAccess, updated.accessToken)
            assertEquals("rt-timeout", updated.refreshToken)
            assertEquals("timeout@example.com", updated.email)
            assertEquals(2, tokenCalls.get())
            assertEquals(updated, store.creds)
            assertEquals(updated, m.credentials)
        }

    @Test
    fun startLogin_dcrFirstAttemptTimeoutFallsThroughToSecondShape() =
        runBlocking {
            val urlStore = MemoryUrlStore("host.example")
            val store = MemoryCredentialStore()
            val accessToken = missingJwtPayload(exp = fixedNowSec + 1000L)
            val dcrRequests = CopyOnWriteArrayList<Request>()
            val dcrBodies = CopyOnWriteArrayList<String>()
            val engine =
                FakeEngine { req ->
                    when {
                        req.url.encodedPath == "/api/agent/me" -> {
                            if (req.header("Authorization") == null) {
                                response(
                                    req,
                                    401,
                                    "",
                                    headers = mapOf("WWW-Authenticate" to "Bearer resource_metadata=\"https://host.example/prm\""),
                                )
                            } else {
                                response(req, 200, """{"email":"dcr-timeout@example.com","sub":"s3"}""")
                            }
                        }

                        req.url.host == "host.example" && req.url.encodedPath == "/prm" -> {
                            response(req, 200, """{"resource":"https://host.example","authorization_servers":["https://as.example"]}""")
                        }

                        req.url.host == "as.example" && req.url.encodedPath == "/.well-known/oauth-authorization-server" -> {
                            response(
                                req,
                                200,
                                """{"authorization_endpoint":"https://as.example/auth","token_endpoint":"https://as.example/token","registration_endpoint":"https://as.example/register"}""",
                            )
                        }

                        req.url.host == "as.example" && req.url.encodedPath == "/register" -> {
                            dcrRequests.add(req)
                            dcrBodies.add(bodyText(req))
                            if (dcrRequests.size == 1) {
                                delay(10_000)
                                response(req, 200, """{"client_id":"never"}""")
                            } else {
                                response(req, 200, """{"client_id":"cid-dcr-timeout","client_secret":"sec-timeout"}""")
                            }
                        }

                        req.url.host == "as.example" && req.url.encodedPath == "/token" -> {
                            val form = bodyText(req)
                            assertTrue("client_secret must be sent when DCR returned one", form.contains("client_secret=sec-timeout"))
                            response(req, 200, """{"access_token":"$accessToken","refresh_token":"rt-3","expires_in":600}""")
                        }

                        else -> {
                            error("unexpected ${req.url}")
                        }
                    }
                }
            val launcher =
                CloudBrowserLauncher { authUrl ->
                    Thread {
                        try {
                            Thread.sleep(120)
                            val u = authUrl.toHttpUrl()
                            val conn =
                                URL("${u.queryParameter("redirect_uri")}?code=DCRTIMEOUT&state=${u.queryParameter("state")}")
                                    .openConnection() as HttpURLConnection
                            conn.connectTimeout = 3_000
                            conn.readTimeout = 3_000
                            conn.inputStream.readBytes()
                            conn.disconnect()
                        } catch (_: Exception) {
                        }
                    }.start()
                }
            val m = manager(store, urlStore, engine, launcher, dcrTimeoutMs = 60L)

            val started = System.nanoTime()
            val creds = m.startLogin(null)
            val elapsedMs = (System.nanoTime() - started) / 1_000_000L

            assertTrue("DCR timeout should fail over quickly, took ${elapsedMs}ms", elapsedMs < 3_000L)
            assertEquals(2, dcrRequests.size)
            assertEquals(2, dcrBodies.size)
            assertTrue(dcrBodies[0].contains("\"resource\":"))
            assertTrue(dcrBodies[0].contains("\"refresh_token\""))
            assertFalse(dcrBodies[1].contains("\"resource\":"))
            assertFalse(dcrBodies[1].contains("\"refresh_token\""))
            assertEquals("cid-dcr-timeout", creds.clientId)
            assertEquals("sec-timeout", creds.clientSecret)
            assertEquals("https://as.example", creds.issuer)
            assertEquals("https://host.example", creds.resource)
            assertEquals("dcr-timeout@example.com", creds.email)
            assertEquals("s3", creds.sub)
            assertEquals("已登录 dcr-timeout@example.com", m.authStatusMessage)
            assertNull(m.authError)
            assertFalse(m.isAuthenticating)
        }
}
