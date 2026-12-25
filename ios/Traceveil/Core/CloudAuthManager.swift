import CryptoKit
import Darwin
import Foundation
import SafariServices
import Security
import SwiftUI

// MARK: - Stored Cloud Credentials (Keychain)

struct CloudCredentials: Codable, Equatable, Sendable {
    let url: String
    let localDev: Bool
    let resource: String
    let issuer: String?
    let clientId: String
    let clientSecret: String?
    let authorizationEndpoint: String
    let tokenEndpoint: String
    let registrationEndpoint: String?
    let revocationEndpoint: String?
    let redirectUri: String
    var accessToken: String
    var refreshToken: String?
    var expiresAt: Int
    var email: String?
    var sub: String?
    var updatedAt: Int
}

enum CloudAuthError: LocalizedError {
    case invalidServerUrl
    case notSignedIn
    case cancelled
    case discoveryFailed(String)
    case registrationFailed(String)
    case callbackFailed(String)
    case tokenExchangeFailed(String)
    case refreshFailed(String)
    case networkError(String)

    var errorDescription: String? {
        switch self {
        case .invalidServerUrl: "请输入有效的服务器地址（例如 https://your-domain.com）"
        case .notSignedIn: "尚未登录云端账号"
        case .cancelled: "已取消登录"
        case let .discoveryFailed(m): "OAuth 发现失败：\(m)"
        case let .registrationFailed(m): "客户端动态注册失败：\(m)"
        case let .callbackFailed(m): "登录回调失败：\(m)"
        case let .tokenExchangeFailed(m): "换取 Token 失败：\(m)"
        case let .refreshFailed(m): "刷新 Token 失败：\(m)"
        case let .networkError(m): "网络错误：\(m)"
        }
    }
}

// MARK: - Keychain Helper

private enum CloudKeychain {
    private static let service = "moe.mgt.traceveil.cloud"
    private static let account = "cf_access_oauth_credentials_v1"

    static func save(_ creds: CloudCredentials) {
        guard let data = try? JSONEncoder().encode(creds) else { return }
        let query: [String: Any] = [
            kSecClass as String: kSecClassGenericPassword,
            kSecAttrService as String: service,
            kSecAttrAccount as String: account
        ]
        SecItemDelete(query as CFDictionary)
        var item = query
        item[kSecValueData as String] = data
        item[kSecAttrAccessible as String] = kSecAttrAccessibleAfterFirstUnlockThisDeviceOnly
        SecItemAdd(item as CFDictionary, nil)
    }

    static func load() -> CloudCredentials? {
        let query: [String: Any] = [
            kSecClass as String: kSecClassGenericPassword,
            kSecAttrService as String: service,
            kSecAttrAccount as String: account,
            kSecReturnData as String: true,
            kSecMatchLimit as String: kSecMatchLimitOne
        ]
        var result: AnyObject?
        let status = SecItemCopyMatching(query as CFDictionary, &result)
        guard status == errSecSuccess, let data = result as? Data else { return nil }
        return try? JSONDecoder().decode(CloudCredentials.self, from: data)
    }

    static func clear() {
        let query: [String: Any] = [
            kSecClass as String: kSecClassGenericPassword,
            kSecAttrService as String: service,
            kSecAttrAccount as String: account
        ]
        SecItemDelete(query as CFDictionary)
    }
}

// MARK: - Non-Redirecting URLSession Delegate (for 401/302 WWW-Authenticate inspection)

private final class NoRedirectDelegate: NSObject, URLSessionTaskDelegate {
    func urlSession(
        _: URLSession,
        task _: URLSessionTask,
        willPerformHTTPRedirection _: HTTPURLResponse,
        newRequest _: URLRequest,
        completionHandler: @escaping (URLRequest?) -> Void
    ) {
        completionHandler(nil)
    }
}

// MARK: - OAuth Discovery & Token Models

private struct ProtectedResourceMetadata: Decodable {
    let resource: String?
    let team_domain: String?
    let authorization_servers: [String]?
}

private struct OAuthAsMetadata: Decodable {
    let issuer: String?
    let authorization_endpoint: String
    let token_endpoint: String
    let registration_endpoint: String?
    let revocation_endpoint: String?
}

private struct DynamicClientResponse: Decodable {
    let client_id: String?
    let client_secret: String?
}

private struct TokenEndpointResponse: Decodable {
    let access_token: String?
    let refresh_token: String?
    let expires_in: Int?
    let error: String?
    let error_description: String?
}

private struct AgentMeResponse: Decodable {
    let local_dev: Bool?
    let email: String?
    let sub: String?
    let user: AgentMeUser?

    struct AgentMeUser: Decodable {
        let email: String?
        let sub: String?
    }
}

/// Discovery results shared by the login and refresh flows when `CloudCredentials` is assembled.
private struct OAuthClientContext { let baseUrl: String
    let resource: String
    let issuer: String?
    let clientId: String
    let clientSecret: String?
    let authorizationEndpoint: String
    let tokenEndpoint: String
    let registrationEndpoint: String?
    let revocationEndpoint: String?
    let redirectUri: String
}

/// Metadata discovered for one Cloudflare Access OAuth login.
private struct OAuthDiscovery {
    let protectedResource: ProtectedResourceMetadata
    let authorizationServer: OAuthAsMetadata
    let authorizationServerUrl: String
}

// MARK: - Safari Sheet Presenter

struct SafariAuthURL: Identifiable {
    let id = UUID()
    let url: URL
}

struct SafariAuthSheet: UIViewControllerRepresentable {
    let url: URL
    let onDismiss: () -> Void

    func makeCoordinator() -> Coordinator { Coordinator(onDismiss: onDismiss) }

    func makeUIViewController(context: Context) -> SFSafariViewController {
        let cfg = SFSafariViewController.Configuration()
        cfg.entersReaderIfAvailable = false
        let vc = SFSafariViewController(url: url, configuration: cfg)
        vc.dismissButtonStyle = .cancel
        vc.delegate = context.coordinator
        return vc
    }

    func updateUIViewController(_: SFSafariViewController, context _: Context) {}

    final class Coordinator: NSObject, SFSafariViewControllerDelegate {
        let onDismiss: () -> Void
        init(onDismiss: @escaping () -> Void) { self.onDismiss = onDismiss }
        func safariViewControllerDidFinish(_: SFSafariViewController) {
            onDismiss()
        }
    }
}

// MARK: - CloudAuthManager

@MainActor
final class CloudAuthManager: ObservableObject {
    private static let serverUrlDefaultsKey = "traceveil.cloud.serverUrl"

    @Published var serverUrlInput: String {
        didSet {
            UserDefaults.standard.set(serverUrlInput, forKey: Self.serverUrlDefaultsKey)
        }
    }

    @Published private(set) var credentials: CloudCredentials?
    @Published var activeSafariAuth: SafariAuthURL?
    @Published private(set) var isAuthenticating = false
    @Published var authStatusMessage: String?
    @Published var authError: String?

    private var activeLoopback: LoopbackOAuthServer?
    private var inFlightRefresh: Task<CloudCredentials, Error>?

    var isSignedIn: Bool {
        credentials != nil
    }

    var baseUrl: String? {
        credentials?.url
    }

    init() {
        let savedUrl = UserDefaults.standard.string(forKey: Self.serverUrlDefaultsKey) ?? ""
        let loaded = CloudKeychain.load()
        credentials = loaded
        serverUrlInput = savedUrl.isEmpty ? (loaded?.url ?? "") : savedUrl
    }

    nonisolated static func normalizeBaseUrl(_ raw: String) -> String? {
        var trimmed = raw.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmed.isEmpty else { return nil }
        if !trimmed.contains("://") {
            trimmed = "https://\(trimmed)"
        }
        guard var comps = URLComponents(string: trimmed),
              let scheme = comps.scheme?.lowercased(),
              scheme == "https" || scheme == "http",
              let host = comps.host, !host.isEmpty else {
            return nil
        }
        comps.query = nil
        comps.fragment = nil
        var path = comps.path
        while path.hasSuffix("/") { path.removeLast() }
        comps.path = path
        return comps.url?.absoluteString
    }
}

// MARK: - OAuth flow

extension CloudAuthManager {
    // MARK: - PKCE + Base64URL Helpers

    private static func base64Url(_ data: Data) -> String {
        data.base64EncodedString()
            .replacingOccurrences(of: "+", with: "-")
            .replacingOccurrences(of: "/", with: "_")
            .replacingOccurrences(of: "=", with: "")
    }

    private static func randomBytes(_ count: Int) -> Data {
        var bytes = [UInt8](repeating: 0, count: count)
        _ = SecRandomCopyBytes(kSecRandomDefault, count, &bytes)
        return Data(bytes)
    }

    /// Cloudflare Access Managed OAuth requires `code_challenge` to start with `[a-zA-Z0-9]`.
    private static func generatePkcePair() -> (verifier: String, challenge: String) {
        while true {
            let verifier = base64Url(randomBytes(48))
            let digest = SHA256.hash(data: Data(verifier.utf8))
            let challenge = base64Url(Data(digest))
            if let first = challenge.first, first.isLetter || first.isNumber {
                return (verifier, challenge)
            }
        }
    }

    private static func decodeJwtPayload(_ token: String) -> [String: Any]? {
        let parts = token.split(separator: ".")
        guard parts.count == 3 else { return nil }
        var b64 = String(parts[1])
            .replacingOccurrences(of: "-", with: "+")
            .replacingOccurrences(of: "_", with: "/")
        let pad = (4 - (b64.count % 4)) % 4
        if pad > 0 { b64 += String(repeating: "=", count: pad) }
        guard let data = Data(base64Encoded: b64) else { return nil }
        return (try? JSONSerialization.jsonObject(with: data)) as? [String: Any]
    }

    // MARK: - Login Flow (Cloudflare Access Managed OAuth)

    func startLogin() async throws -> CloudCredentials {
        guard let baseUrl = Self.normalizeBaseUrl(serverUrlInput) else {
            throw CloudAuthError.invalidServerUrl
        }
        serverUrlInput = baseUrl
        isAuthenticating = true
        authError = nil
        authStatusMessage = "正在探测 Cloudflare Access OAuth…"
        defer {
            isAuthenticating = false
            activeSafariAuth = nil
            activeLoopback?.cancel()
            activeLoopback = nil
        }

        // 1. Probe /api/agent/me without following redirects
        let noRedirectSession = URLSession(configuration: .ephemeral, delegate: NoRedirectDelegate(), delegateQueue: nil)
        defer { noRedirectSession.invalidateAndCancel() }

        guard let probeUrl = URL(string: "\(baseUrl)/api/agent/me") else {
            throw CloudAuthError.invalidServerUrl
        }
        var probeReq = URLRequest(url: probeUrl)
        probeReq.setValue("application/json", forHTTPHeaderField: "Accept")
        probeReq.timeoutInterval = 15

        let (probeData, probeRespAny) = try await noRedirectSession.data(for: probeReq)
        guard let probeResp = probeRespAny as? HTTPURLResponse else {
            throw CloudAuthError.discoveryFailed("无效的 HTTP 响应")
        }

        if probeResp.statusCode == 200 {
            if let me = try? JSONDecoder().decode(AgentMeResponse.self, from: probeData), me.local_dev == true {
                let creds = CloudCredentials(
                    url: baseUrl,
                    localDev: true,
                    resource: baseUrl,
                    issuer: nil,
                    clientId: "local-dev",
                    clientSecret: nil,
                    authorizationEndpoint: "",
                    tokenEndpoint: "",
                    registrationEndpoint: nil,
                    revocationEndpoint: nil,
                    redirectUri: "",
                    accessToken: "",
                    refreshToken: nil,
                    expiresAt: Int.max,
                    email: "local-dev",
                    sub: nil,
                    updatedAt: Int(Date().timeIntervalSince1970)
                )
                CloudKeychain.save(creds)
                credentials = creds
                authStatusMessage = "已连接本地开发服务器"
                return creds
            }
            throw CloudAuthError.discoveryFailed("目标返回 200 但未启用 Cloudflare Access 保护")
        }

        // 2. Discover Protected Resource & Authorization Server Metadata
        let discovery = try await discoverOAuthMetadata(baseUrl: baseUrl, probeResp: probeResp)
        let prMeta = discovery.protectedResource
        let asMeta = discovery.authorizationServer
        let authServer = discovery.authorizationServerUrl
        guard let regEndpoint = asMeta.registration_endpoint, !regEndpoint.isEmpty else {
            throw CloudAuthError.registrationFailed("认证服务器未提供 registration_endpoint")
        }

        let resource: String = {
            if let r = prMeta.resource?.trimmingCharacters(in: .whitespacesAndNewlines),
               !r.isEmpty,
               let comps = URLComponents(string: r),
               let scheme = comps.scheme,
               let host = comps.host {
                let portStr = comps.port.map { ":\($0)" } ?? ""
                return "\(scheme)://\(host)\(portStr)"
            }
            return baseUrl
        }()

        // 4. Start local loopback callback listener
        let loopback = try LoopbackOAuthServer(preferredPort: 8400)
        activeLoopback = loopback
        let redirectUri = "http://localhost:\(loopback.port)/callback"

        // 5. Dynamic Client Registration
        authStatusMessage = "正在注册临时 OAuth 客户端…"
        let reg = try await registerDynamicClient(endpoint: regEndpoint, redirectUri: redirectUri, resource: resource)

        // 6. Build Authorization URL with PKCE S256 & present SFSafariViewController
        let pkce = Self.generatePkcePair()
        let state = Self.base64Url(Self.randomBytes(16))
        guard var authComps = URLComponents(string: asMeta.authorization_endpoint) else {
            throw CloudAuthError.discoveryFailed("无效的 authorization_endpoint")
        }
        var items = authComps.queryItems ?? []
        items.append(contentsOf: [
            URLQueryItem(name: "client_id", value: reg.clientId),
            URLQueryItem(name: "redirect_uri", value: redirectUri),
            URLQueryItem(name: "response_type", value: "code"),
            URLQueryItem(name: "code_challenge", value: pkce.challenge),
            URLQueryItem(name: "code_challenge_method", value: "S256"),
            URLQueryItem(name: "resource", value: resource),
            URLQueryItem(name: "state", value: state)
        ])
        authComps.queryItems = items
        guard let finalAuthUrl = authComps.url else {
            throw CloudAuthError.discoveryFailed("无法构造授权 URL")
        }

        authStatusMessage = "请在弹出的页面完成 Cloudflare Access 登录…"
        activeSafariAuth = SafariAuthURL(url: finalAuthUrl)

        let code = try await loopback.waitForCode(expectedState: state, timeoutSec: 300)
        activeSafariAuth = nil

        // 7. Exchange authorization code for access + refresh token
        authStatusMessage = "正在换取访问凭证…"
        let clientContext = OAuthClientContext(
            baseUrl: baseUrl,
            resource: resource,
            issuer: asMeta.issuer ?? authServer,
            clientId: reg.clientId,
            clientSecret: reg.clientSecret,
            authorizationEndpoint: asMeta.authorization_endpoint,
            tokenEndpoint: asMeta.token_endpoint,
            registrationEndpoint: asMeta.registration_endpoint,
            revocationEndpoint: asMeta.revocation_endpoint,
            redirectUri: redirectUri
        )
        let tokens = try await exchangeCode(context: clientContext, code: code, codeVerifier: pkce.verifier)

        guard let accessToken = tokens.access_token, !accessToken.isEmpty else {
            throw CloudAuthError.tokenExchangeFailed("响应缺少 access_token")
        }

        let identity = await fetchIdentity(baseUrl: baseUrl, accessToken: accessToken)
        let creds = buildCredentials(
            context: clientContext,
            accessToken: accessToken,
            refreshToken: tokens.refresh_token,
            expiresIn: tokens.expires_in,
            identity: identity
        )

        CloudKeychain.save(creds)
        credentials = creds
        authStatusMessage = "已登录 \(creds.email ?? baseUrl)"
        return creds
    }

    func cancelLogin() {
        activeLoopback?.cancel()
        activeSafariAuth = nil
    }

    // MARK: - Token Access & Auto Refresh

    func validAccessToken(forceRefresh: Bool = false) async throws -> (baseUrl: String, token: String?) {
        guard let creds = credentials else {
            throw CloudAuthError.notSignedIn
        }
        if creds.localDev {
            return (creds.url, nil)
        }
        let now = Int(Date().timeIntervalSince1970)
        if !forceRefresh, creds.expiresAt - now > 60 {
            return (creds.url, creds.accessToken)
        }
        let refreshed = try await refreshCredentials()
        return (refreshed.url, refreshed.accessToken)
    }

    nonisolated static func isTerminalRefreshGrantError(errorCode: String?, description: String?) -> Bool {
        if let code = errorCode?.trimmingCharacters(in: .whitespacesAndNewlines).lowercased(),
           code == "invalid_grant" || code == "invalid_client" || code == "unauthorized_client" {
            return true
        }
        guard let desc = description?.lowercased() else { return false }
        return desc.contains("grant not found")
            || desc.contains("invalid_grant")
            || desc.contains("refresh token")
            || desc.contains("revoked")
    }

    func refreshCredentials() async throws -> CloudCredentials {
        if let existing = inFlightRefresh {
            return try await existing.value
        }
        guard let creds = credentials else {
            throw CloudAuthError.notSignedIn
        }
        if creds.localDev { return creds }
        guard let refreshToken = creds.refreshToken, !refreshToken.isEmpty else {
            clearExpiredSession(message: "登录会话已失效（缺少 refresh_token），请重新登录")
            throw CloudAuthError.refreshFailed("无 refresh_token，请重新登录")
        }

        let task = Task<CloudCredentials, Error> {
            var pairs: [(String, String)] = [
                ("grant_type", "refresh_token"),
                ("refresh_token", refreshToken),
                ("client_id", creds.clientId),
                ("resource", creds.resource)
            ]
            if let secret = creds.clientSecret, !secret.isEmpty {
                pairs.append(("client_secret", secret))
            }
            let tokens = try await self.postFormToken(endpoint: creds.tokenEndpoint, pairs: pairs, isRefresh: true)
            guard let newAccess = tokens.access_token, !newAccess.isEmpty else {
                throw CloudAuthError.refreshFailed(tokens.error_description ?? tokens.error ?? "刷新失败")
            }
            let clientCtx = OAuthClientContext(
                baseUrl: creds.url,
                resource: creds.resource,
                issuer: creds.issuer,
                clientId: creds.clientId,
                clientSecret: creds.clientSecret,
                authorizationEndpoint: creds.authorizationEndpoint,
                tokenEndpoint: creds.tokenEndpoint,
                registrationEndpoint: creds.registrationEndpoint,
                revocationEndpoint: creds.revocationEndpoint,
                redirectUri: creds.redirectUri
            )
            let nextRefresh = tokens.refresh_token ?? creds.refreshToken
            let provisional = self.buildCredentials(
                context: clientCtx,
                accessToken: newAccess,
                refreshToken: nextRefresh,
                expiresIn: tokens.expires_in,
                identity: (creds.email, creds.sub)
            )
            // Persist a newly rotated refresh_token immediately before the optional
            // /api/agent/me identity probe so background suspension or cancellation
            // can never strand Keychain on an already-consumed refresh grant.
            if let rotated = tokens.refresh_token, !rotated.isEmpty, rotated != creds.refreshToken {
                CloudKeychain.save(provisional)
                self.credentials = provisional
            }
            let identity = await self.fetchIdentity(baseUrl: creds.url, accessToken: newAccess)
            return self.buildCredentials(
                context: clientCtx,
                accessToken: newAccess,
                refreshToken: nextRefresh,
                expiresIn: tokens.expires_in,
                identity: (identity.email ?? creds.email, identity.sub ?? creds.sub)
            )
        }
        inFlightRefresh = task
        defer { inFlightRefresh = nil }

        let updated = try await task.value
        CloudKeychain.save(updated)
        credentials = updated
        authError = nil
        return updated
    }

    private func clearExpiredSession(message: String) {
        CloudKeychain.clear()
        credentials = nil
        authStatusMessage = nil
        authError = message
    }

    /// Perform an authenticated URLRequest with automatic 401 refresh retry.
    func authorizedData(for request: URLRequest) async throws -> (Data, HTTPURLResponse) {
        let auth = try await validAccessToken(forceRefresh: false)
        var req = request
        if let token = auth.token {
            req.setValue("Bearer \(token)", forHTTPHeaderField: "Authorization")
        }
        let (data, respAny) = try await URLSession.shared.data(for: req)
        guard let resp = respAny as? HTTPURLResponse else {
            throw CloudAuthError.networkError("无效的 HTTP 响应")
        }
        if resp.statusCode == 401, credentials?.refreshToken != nil {
            let refreshed = try await validAccessToken(forceRefresh: true)
            var retryReq = request
            if let token = refreshed.token {
                retryReq.setValue("Bearer \(token)", forHTTPHeaderField: "Authorization")
            }
            let (d2, r2Any) = try await URLSession.shared.data(for: retryReq)
            guard let r2 = r2Any as? HTTPURLResponse else {
                throw CloudAuthError.networkError("无效的 HTTP 响应")
            }
            return (d2, r2)
        }
        return (data, resp)
    }

    func logout() async {
        let old = credentials
        CloudKeychain.clear()
        credentials = nil
        authStatusMessage = nil
        authError = nil

        if let old, let revoke = old.revocationEndpoint, let url = URL(string: revoke) {
            for token in [old.refreshToken, old.accessToken].compactMap({ $0 }) where !token.isEmpty {
                var req = URLRequest(url: url)
                req.httpMethod = "POST"
                req.setValue("application/x-www-form-urlencoded", forHTTPHeaderField: "Content-Type")
                var pairs = [("token", token), ("client_id", old.clientId)]
                if let secret = old.clientSecret, !secret.isEmpty {
                    pairs.append(("client_secret", secret))
                }
                req.httpBody = Self.encodeForm(pairs)
                _ = try? await URLSession.shared.data(for: req)
            }
        }
    }

    // MARK: - Private OAuth HTTP Calls

    /// Resolve the protected-resource metadata and the authorization server metadata it points at.
    private func discoverOAuthMetadata(baseUrl: String, probeResp: HTTPURLResponse) async throws -> OAuthDiscovery {
        var prMetaUrlStr = "\(baseUrl)/.well-known/cloudflare-access-protected-resource/"
        if let wwwAuth = probeResp.value(forHTTPHeaderField: "WWW-Authenticate") {
            let pattern = #"resource_metadata="([^"]+)""#
            if let regex = try? NSRegularExpression(pattern: pattern, options: [.caseInsensitive]),
               let match = regex.firstMatch(in: wwwAuth, range: NSRange(wwwAuth.startIndex..., in: wwwAuth)),
               let range = Range(match.range(at: 1), in: wwwAuth) {
                prMetaUrlStr = String(wwwAuth[range])
            }
        } else if (300 ..< 400).contains(probeResp.statusCode) {
            throw CloudAuthError.discoveryFailed("收到 \(probeResp.statusCode) 重定向但缺少 OAuth 元数据，请确认 Cloudflare Access 已开启 Managed OAuth")
        }

        guard let prUrl = URL(string: prMetaUrlStr) else {
            throw CloudAuthError.discoveryFailed("无效的 resource_metadata URL")
        }
        let (prData, prRespAny) = try await URLSession.shared.data(from: prUrl)
        guard let prResp = prRespAny as? HTTPURLResponse, (200 ..< 300).contains(prResp.statusCode) else {
            throw CloudAuthError.discoveryFailed("获取 protected-resource 元数据失败")
        }
        let prMeta = try JSONDecoder().decode(ProtectedResourceMetadata.self, from: prData)
        let rawAuthServer = prMeta.authorization_servers?.first
            ?? prMeta.team_domain.map { "https://\($0)" }
            ?? ""
        guard !rawAuthServer.isEmpty else {
            throw CloudAuthError.discoveryFailed("protected-resource 缺少 authorization_servers")
        }
        let authServer = rawAuthServer.trimmingCharacters(in: CharacterSet(charactersIn: "/"))

        guard let asUrl = URL(string: "\(authServer)/.well-known/oauth-authorization-server") else {
            throw CloudAuthError.discoveryFailed("无效的 authorization server 地址")
        }
        let (asData, asRespAny) = try await URLSession.shared.data(from: asUrl)
        guard let asResp = asRespAny as? HTTPURLResponse, (200 ..< 300).contains(asResp.statusCode) else {
            throw CloudAuthError.discoveryFailed("获取 oauth-authorization-server 失败")
        }
        let asMeta = try JSONDecoder().decode(OAuthAsMetadata.self, from: asData)
        return OAuthDiscovery(protectedResource: prMeta, authorizationServer: asMeta, authorizationServerUrl: authServer)
    }

    private func registerDynamicClient(
        endpoint: String,
        redirectUri: String,
        resource: String
    ) async throws -> (clientId: String, clientSecret: String?) {
        guard let url = URL(string: endpoint) else {
            throw CloudAuthError.registrationFailed("无效的 registration_endpoint")
        }
        let attempts: [[String: Any]] = [
            [
                "redirect_uris": [redirectUri],
                "token_endpoint_auth_method": "none",
                "grant_types": ["authorization_code", "refresh_token"],
                "response_types": ["code"],
                "client_name": "Traceveil iOS",
                "resource": resource
            ],
            [
                "redirect_uris": [redirectUri],
                "token_endpoint_auth_method": "none",
                "grant_types": ["authorization_code"],
                "response_types": ["code"],
                "client_name": "Traceveil iOS"
            ]
        ]

        var lastErr = ""
        for bodyObj in attempts {
            var req = URLRequest(url: url)
            req.httpMethod = "POST"
            req.setValue("application/json", forHTTPHeaderField: "Content-Type")
            req.setValue("application/json", forHTTPHeaderField: "Accept")
            req.httpBody = try JSONSerialization.data(withJSONObject: bodyObj)
            let (data, respAny) = try await URLSession.shared.data(for: req)
            if let resp = respAny as? HTTPURLResponse,
               (200 ..< 300).contains(resp.statusCode),
               let parsed = try? JSONDecoder().decode(DynamicClientResponse.self, from: data),
               let cid = parsed.client_id, !cid.isEmpty {
                return (cid, parsed.client_secret)
            }
            let code = (respAny as? HTTPURLResponse)?.statusCode ?? 0
            lastErr = "HTTP \(code): \(String(bytes: data.prefix(200), encoding: .utf8) ?? "<non-UTF-8>")"
        }
        throw CloudAuthError.registrationFailed(lastErr)
    }

    private func exchangeCode(
        context: OAuthClientContext,
        code: String,
        codeVerifier: String
    ) async throws -> TokenEndpointResponse {
        var pairs: [(String, String)] = [
            ("grant_type", "authorization_code"),
            ("code", code),
            ("client_id", context.clientId),
            ("redirect_uri", context.redirectUri),
            ("code_verifier", codeVerifier),
            ("resource", context.resource)
        ]
        if let secret = context.clientSecret, !secret.isEmpty {
            pairs.append(("client_secret", secret))
        }
        return try await postFormToken(endpoint: context.tokenEndpoint, pairs: pairs)
    }

    private func postFormToken(
        endpoint: String,
        pairs: [(String, String)],
        isRefresh: Bool = false
    ) async throws -> TokenEndpointResponse {
        guard let url = URL(string: endpoint) else {
            throw isRefresh
                ? CloudAuthError.refreshFailed("无效的 token_endpoint")
                : CloudAuthError.tokenExchangeFailed("无效的 token_endpoint")
        }
        var req = URLRequest(url: url)
        req.httpMethod = "POST"
        req.setValue("application/x-www-form-urlencoded", forHTTPHeaderField: "Content-Type")
        req.setValue("application/json", forHTTPHeaderField: "Accept")
        req.httpBody = Self.encodeForm(pairs)

        let (data, respAny) = try await URLSession.shared.data(for: req)
        let status = (respAny as? HTTPURLResponse)?.statusCode ?? 0
        guard let parsed = try? JSONDecoder().decode(TokenEndpointResponse.self, from: data) else {
            let detail = "HTTP \(status): \(String(bytes: data.prefix(200), encoding: .utf8) ?? "<non-UTF-8>")"
            throw isRefresh
                ? CloudAuthError.refreshFailed(detail)
                : CloudAuthError.tokenExchangeFailed(detail)
        }
        if !(200 ..< 300).contains(status) || parsed.error != nil {
            let detail = parsed.error_description ?? parsed.error ?? "HTTP \(status)"
            if isRefresh {
                if Self.isTerminalRefreshGrantError(errorCode: parsed.error, description: parsed.error_description) {
                    let message = "登录会话已过期（\(detail)），请重新登录"
                    clearExpiredSession(message: message)
                    throw CloudAuthError.refreshFailed(message)
                }
                throw CloudAuthError.refreshFailed(detail)
            }
            throw CloudAuthError.tokenExchangeFailed(detail)
        }
        return parsed
    }

    private func fetchIdentity(baseUrl: String, accessToken: String) async -> (email: String?, sub: String?) {
        guard let url = URL(string: "\(baseUrl)/api/agent/me") else { return (nil, nil) }
        var req = URLRequest(url: url)
        req.setValue("Bearer \(accessToken)", forHTTPHeaderField: "Authorization")
        req.setValue("application/json", forHTTPHeaderField: "Accept")
        req.timeoutInterval = 10
        guard let (data, respAny) = try? await URLSession.shared.data(for: req),
              let resp = respAny as? HTTPURLResponse,
              (200 ..< 300).contains(resp.statusCode),
              let me = try? JSONDecoder().decode(AgentMeResponse.self, from: data) else {
            return (nil, nil)
        }
        return (me.email ?? me.user?.email, me.sub ?? me.user?.sub)
    }

    private func buildCredentials(
        context: OAuthClientContext,
        accessToken: String,
        refreshToken: String?,
        expiresIn: Int?,
        identity: (email: String?, sub: String?)
    ) -> CloudCredentials {
        let now = Int(Date().timeIntervalSince1970)
        let jwt = Self.decodeJwtPayload(accessToken)
        let expFromJwt = (jwt?["exp"] as? NSNumber)?.intValue
        let ttl = (expiresIn ?? 0) > 0 ? expiresIn! : 900
        let expiresAt = expFromJwt ?? (now + ttl)
        let email = identity.email ?? (jwt?["email"] as? String)
        let sub = identity.sub ?? (jwt?["sub"] as? String)
        return CloudCredentials(
            url: context.baseUrl,
            localDev: false,
            resource: context.resource,
            issuer: context.issuer,
            clientId: context.clientId,
            clientSecret: context.clientSecret,
            authorizationEndpoint: context.authorizationEndpoint,
            tokenEndpoint: context.tokenEndpoint,
            registrationEndpoint: context.registrationEndpoint,
            revocationEndpoint: context.revocationEndpoint,
            redirectUri: context.redirectUri,
            accessToken: accessToken,
            refreshToken: refreshToken,
            expiresAt: expiresAt,
            email: email,
            sub: sub,
            updatedAt: now
        )
    }

    private static func encodeForm(_ pairs: [(String, String)]) -> Data {
        var allowed = CharacterSet.alphanumerics
        allowed.insert(charactersIn: "-._~")
        let body = pairs.map { k, v in
            let ek = k.addingPercentEncoding(withAllowedCharacters: allowed) ?? k
            let ev = v.addingPercentEncoding(withAllowedCharacters: allowed) ?? v
            return "\(ek)=\(ev)"
        }.joined(separator: "&")
        return Data(body.utf8)
    }
}
