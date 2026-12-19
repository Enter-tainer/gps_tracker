import Darwin
import Foundation

// MARK: - POSIX Loopback HTTP Callback Server (IPv4 127.0.0.1 + IPv6 ::1)

final class LoopbackOAuthServer: @unchecked Sendable {
    private let fd4: Int32
    private let fd6: Int32
    let port: UInt16
    private let lock = NSLock()
    private var cancelled = false

    init(preferredPort: UInt16 = 8400, tries: Int = 11) throws {
        var boundFd4: Int32 = -1
        var boundPort: UInt16 = 0

        let candidatePorts: [UInt16] = (0 ..< tries).map { preferredPort &+ UInt16($0) } + [0]
        for candidate in candidatePorts {
            let s = socket(AF_INET, SOCK_STREAM, 0)
            if s < 0 { continue }
            var yes: Int32 = 1
            setsockopt(s, SOL_SOCKET, SO_REUSEADDR, &yes, socklen_t(MemoryLayout<Int32>.size))

            var addr = sockaddr_in()
            addr.sin_len = UInt8(MemoryLayout<sockaddr_in>.size)
            addr.sin_family = sa_family_t(AF_INET)
            addr.sin_port = candidate.bigEndian
            addr.sin_addr = in_addr(s_addr: inet_addr("127.0.0.1"))

            let bindRes = withUnsafePointer(to: &addr) { ptr in
                ptr.withMemoryRebound(to: sockaddr.self, capacity: 1) { sa in
                    Darwin.bind(s, sa, socklen_t(MemoryLayout<sockaddr_in>.size))
                }
            }
            if bindRes == 0, Darwin.listen(s, 8) == 0 {
                var actual = sockaddr_in()
                var len = socklen_t(MemoryLayout<sockaddr_in>.size)
                _ = withUnsafeMutablePointer(to: &actual) { ptr in
                    ptr.withMemoryRebound(to: sockaddr.self, capacity: 1) { sa in
                        getsockname(s, sa, &len)
                    }
                }
                boundFd4 = s
                boundPort = UInt16(bigEndian: actual.sin_port)
                break
            } else {
                Darwin.close(s)
            }
        }

        guard boundFd4 >= 0, boundPort > 0 else {
            throw CloudAuthError.callbackFailed("无法在本地回环端口监听 OAuth 回调")
        }

        // Best-effort IPv6 loopback listener on the same port so `localhost` hits instantaneously.
        var boundFd6: Int32 = -1
        let s6 = socket(AF_INET6, SOCK_STREAM, 0)
        if s6 >= 0 {
            var yes: Int32 = 1
            setsockopt(s6, SOL_SOCKET, SO_REUSEADDR, &yes, socklen_t(MemoryLayout<Int32>.size))
            setsockopt(s6, IPPROTO_IPV6, IPV6_V6ONLY, &yes, socklen_t(MemoryLayout<Int32>.size))
            var addr6 = sockaddr_in6()
            addr6.sin6_len = UInt8(MemoryLayout<sockaddr_in6>.size)
            addr6.sin6_family = sa_family_t(AF_INET6)
            addr6.sin6_port = boundPort.bigEndian
            addr6.sin6_addr = in6addr_loopback
            let r6 = withUnsafePointer(to: &addr6) { ptr in
                ptr.withMemoryRebound(to: sockaddr.self, capacity: 1) { sa in
                    Darwin.bind(s6, sa, socklen_t(MemoryLayout<sockaddr_in6>.size))
                }
            }
            if r6 == 0, Darwin.listen(s6, 8) == 0 {
                boundFd6 = s6
            } else {
                Darwin.close(s6)
            }
        }

        fd4 = boundFd4
        fd6 = boundFd6
        port = boundPort
    }

    func cancel() {
        lock.lock()
        cancelled = true
        lock.unlock()
    }

    private var isCancelled: Bool {
        lock.lock()
        defer { lock.unlock() }
        return cancelled
    }

    func waitForCode(expectedState: String, timeoutSec: TimeInterval = 300) async throws -> String {
        try await withCheckedThrowingContinuation { cont in
            DispatchQueue.global(qos: .userInitiated).async {
                defer { self.closeSockets() }
                let deadline = Date().addingTimeInterval(timeoutSec)
                while !self.isCancelled {
                    if Date() > deadline {
                        cont.resume(throwing: CloudAuthError.callbackFailed("等待登录回调超时"))
                        return
                    }

                    var fds: [pollfd] = [pollfd(fd: self.fd4, events: Int16(POLLIN), revents: 0)]
                    if self.fd6 >= 0 {
                        fds.append(pollfd(fd: self.fd6, events: Int16(POLLIN), revents: 0))
                    }
                    let ready = fds.withUnsafeMutableBufferPointer { buf in
                        poll(buf.baseAddress, nfds_t(buf.count), 150)
                    }
                    if ready <= 0 { continue }

                    for pfd in fds where (pfd.revents & Int16(POLLIN)) != 0 {
                        let client = Darwin.accept(pfd.fd, nil, nil)
                        if client < 0 { continue }
                        if let outcome = self.handleClient(client, expectedState: expectedState) {
                            switch outcome {
                            case let .success(code):
                                cont.resume(returning: code)
                            case let .failure(err):
                                cont.resume(throwing: err)
                            }
                            return
                        }
                    }
                }
                cont.resume(throwing: CloudAuthError.cancelled)
            }
        }
    }

    private func handleClient(_ client: Int32, expectedState: String) -> Result<String, Error>? {
        defer { Darwin.close(client) }
        var tv = timeval(tv_sec: 2, tv_usec: 0)
        setsockopt(client, SOL_SOCKET, SO_RCVTIMEO, &tv, socklen_t(MemoryLayout<timeval>.size))

        var buf = [UInt8](repeating: 0, count: 8192)
        let n = Darwin.read(client, &buf, buf.count)
        guard n > 0 else { return nil }

        let reqText = String(bytes: buf[0 ..< n], encoding: .utf8) ?? ""
        guard let firstLine = reqText.split(separator: "\r\n", maxSplits: 1).first else {
            return nil
        }
        let parts = firstLine.split(separator: " ")
        guard parts.count >= 2 else { return nil }
        let rawTarget = String(parts[1])

        guard let comps = URLComponents(string: "http://localhost\(rawTarget)") else {
            writeHttp(client, status: "400 Bad Request", html: "<h3>无效回调请求</h3>")
            return nil
        }
        if comps.path != "/callback" {
            writeHttp(client, status: "404 Not Found", html: "Not found")
            return nil
        }

        let query = Dictionary(
            uniqueKeysWithValues: (comps.queryItems ?? []).compactMap { item -> (String, String)? in
                guard let v = item.value else { return nil }
                return (item.name, v)
            }
        )

        if let oauthErr = query["error"] {
            let desc = query["error_description"] ?? ""
            writeHttp(client, status: "400 Bad Request", html: "<h2>授权失败</h2><p>\(oauthErr): \(desc)</p>")
            return .failure(CloudAuthError.callbackFailed("\(oauthErr) \(desc)"))
        }

        guard let code = query["code"], !code.isEmpty else {
            writeHttp(client, status: "400 Bad Request", html: "<h2>缺少授权码</h2>")
            return nil
        }

        if let st = query["state"], !expectedState.isEmpty, st != expectedState {
            writeHttp(client, status: "400 Bad Request", html: "<h2>State 校验失败</h2>")
            return .failure(CloudAuthError.callbackFailed("OAuth state 不匹配"))
        }

        let okHtml = """
        <!doctype html><html><head><meta charset="utf-8"><meta name="viewport" content="width=device-width,initial-scale=1">
        <style>body{font-family:-apple-system,sans-serif;display:flex;align-items:center;justify-content:center;
        min-height:100vh;margin:0;background:#0f172a;color:#f8fafc;text-align:center;padding:24px;}
        .card{max-width:340px;padding:28px;border-radius:18px;background:rgba(30,41,59,0.9);border:1px solid rgba(148,163,184,0.2);}
        h2{margin:0 0 8px;font-size:20px;color:#38bdf8;}p{margin:0;font-size:14px;color:#cbd5e1;}</style></head>
        <body><div class="card"><h2>Traceveil 授权成功</h2><p>正在自动返回 App…</p></div></body></html>
        """
        writeHttp(client, status: "200 OK", html: okHtml)
        return .success(code)
    }

    private func writeHttp(_ client: Int32, status: String, html: String) {
        let body = Data(html.utf8)
        let header = "HTTP/1.1 \(status)\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: \(body.count)\r\nConnection: close\r\n\r\n"
        var payload = Data(header.utf8)
        payload.append(body)
        payload.withUnsafeBytes { raw in
            guard let base = raw.baseAddress else { return }
            _ = Darwin.write(client, base, payload.count)
        }
    }

    private func closeSockets() {
        if fd4 >= 0 { Darwin.close(fd4) }
        if fd6 >= 0 { Darwin.close(fd6) }
    }
}
