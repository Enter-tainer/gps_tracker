import Foundation
import Security

// MARK: - Find My P-224 Key Bundle (68 bytes: [priv:28B][sk0:32B][epoch_le:8B])

struct FindMyKeyBundle: Sendable {
    let privateKey: Data     // 28 bytes
    let publicKey: Data      // 57 bytes (0x04 || x || y)
    let symmetricKey: Data   // 32 bytes
    let epoch: UInt64        // Unix timestamp
    let packed: Data         // 68 bytes

    var epochDate: Date {
        Date(timeIntervalSince1970: TimeInterval(epoch))
    }

    func exportJson() -> String {
        let iso = ISO8601DateFormatter()
        iso.formatOptions = [.withInternetDateTime]
        let dict: [String: Any] = [
            "private_key": privateKey.hexString,
            "public_key": publicKey.hexString,
            "symmetric_key": symmetricKey.hexString,
            "epoch": epoch,
            "epoch_iso": iso.string(from: epochDate)
        ]
        if let data = try? JSONSerialization.data(withJSONObject: dict, options: [.prettyPrinted, .sortedKeys]),
           let str = String(data: data, encoding: .utf8) {
            return str
        }
        return "{}"
    }
}

extension Data {
    var hexString: String {
        map { String(format: "%02x", $0) }.joined()
    }
}

enum FindMyKeyCodec {
    static let privateKeySize = 28
    static let symmetricKeySize = 32
    static let epochSize = 8
    static let keyRotationSecs: UInt64 = 900
    static let packedSize = 68

    static func generate() -> FindMyKeyBundle {
        var priv = Data(count: privateKeySize)
        repeat {
            priv.withUnsafeMutableBytes { buf in
                _ = SecRandomCopyBytes(kSecRandomDefault, privateKeySize, buf.baseAddress!)
            }
        } while !P224.isValidPrivateKey(priv)

        let pub = P224.publicKey(forPrivateKey: priv) ?? Data(count: 57)
        var sk0 = Data(count: symmetricKeySize)
        sk0.withUnsafeMutableBytes { buf in
            _ = SecRandomCopyBytes(kSecRandomDefault, symmetricKeySize, buf.baseAddress!)
        }

        let now = UInt64(Date().timeIntervalSince1970)
        let epoch = now - (now % keyRotationSecs)
        let packed = pack(privateKey: priv, symmetricKey: sk0, epoch: epoch)
        return FindMyKeyBundle(privateKey: priv, publicKey: pub, symmetricKey: sk0, epoch: epoch, packed: packed)
    }

    static func pack(privateKey: Data, symmetricKey: Data, epoch: UInt64) -> Data {
        var out = Data(capacity: packedSize)
        out.append(privateKey.prefix(privateKeySize))
        out.append(symmetricKey.prefix(symmetricKeySize))
        out.appendUInt64LE(epoch)
        return out
    }

    static func unpack(_ data: Data) -> FindMyKeyBundle? {
        guard data.count == packedSize else { return nil }
        let priv = data.subdata(in: 0..<privateKeySize)
        let sk0 = data.subdata(in: privateKeySize..<(privateKeySize + symmetricKeySize))
        let epoch = data.readUInt64LE(at: privateKeySize + symmetricKeySize)
        guard let pub = P224.publicKey(forPrivateKey: priv) else { return nil }
        return FindMyKeyBundle(privateKey: priv, publicKey: pub, symmetricKey: sk0, epoch: epoch, packed: data)
    }
}

// MARK: - Pure-Swift NIST P-224 (secp224r1) Scalar Multiplication

enum P224 {
    // 256-bit unsigned integer stored as 4 little-endian UInt64 limbs (w[0] is LSW)
    struct U256: Equatable {
        var w0: UInt64
        var w1: UInt64
        var w2: UInt64
        var w3: UInt64

        static let zero = U256(w0: 0, w1: 0, w2: 0, w3: 0)
        static let one  = U256(w0: 1, w1: 0, w2: 0, w3: 0)

        init(w0: UInt64, w1: UInt64, w2: UInt64, w3: UInt64) {
            self.w0 = w0; self.w1 = w1; self.w2 = w2; self.w3 = w3
        }

        init(bigEndian28 data: Data) {
            precondition(data.count == 28)
            var padded = Data(repeating: 0, count: 4)
            padded.append(data)
            func be64(_ off: Int) -> UInt64 {
                var v: UInt64 = 0
                for i in 0..<8 {
                    v = (v << 8) | UInt64(padded[off + i])
                }
                return v
            }
            self.w3 = be64(0)
            self.w2 = be64(8)
            self.w1 = be64(16)
            self.w0 = be64(24)
        }

        var bigEndian28: Data {
            var out = Data(capacity: 28)
            func appendBE(_ v: UInt64, bytes: Int) {
                for i in stride(from: bytes - 1, through: 0, by: -1) {
                    out.append(UInt8((v >> (i * 8)) & 0xFF))
                }
            }
            appendBE(w3, bytes: 4)
            appendBE(w2, bytes: 8)
            appendBE(w1, bytes: 8)
            appendBE(w0, bytes: 8)
            return out
        }

        func bit(at index: Int) -> Bool {
            let limb = index / 64
            let shift = index % 64
            let word: UInt64
            switch limb {
            case 0: word = w0
            case 1: word = w1
            case 2: word = w2
            default: word = w3
            }
            return ((word >> shift) & 1) != 0
        }

        static func < (lhs: U256, rhs: U256) -> Bool {
            if lhs.w3 != rhs.w3 { return lhs.w3 < rhs.w3 }
            if lhs.w2 != rhs.w2 { return lhs.w2 < rhs.w2 }
            if lhs.w1 != rhs.w1 { return lhs.w1 < rhs.w1 }
            return lhs.w0 < rhs.w0
        }

        static func >= (lhs: U256, rhs: U256) -> Bool { !(lhs < rhs) }
    }

    // p = 2^224 - 2^96 + 1 = 0xffffffffffffffffffffffffffffffff000000000000000000000001
    static let p = U256(
        w0: 0x0000_0000_0000_0001,
        w1: 0xFFFF_FFFF_0000_0000,
        w2: 0xFFFF_FFFF_FFFF_FFFF,
        w3: 0x0000_0000_FFFF_FFFF
    )

    // n = 0xffffffffffffffffffffffffffff16a2e0b8f03e13dd29455c5c2a3d
    static let n = U256(
        w0: 0x13DD_2945_5C5C_2A3D,
        w1: 0xFFFF_16A2_E0B8_F03E,
        w2: 0xFFFF_FFFF_FFFF_FFFF,
        w3: 0x0000_0000_FFFF_FFFF
    )

    static let gx = U256(
        w0: 0x3432_80D6_115C_1D21,
        w1: 0x4A03_C1D3_56C2_1122,
        w2: 0x6BB4_BF7F_3213_90B9,
        w3: 0x0000_0000_B70E_0CBD
    )

    static let gy = U256(
        w0: 0x44D5_8199_8500_7E34,
        w1: 0xCD43_75A0_5A07_4764,
        w2: 0xB5F7_23FB_4C22_DFE6,
        w3: 0x0000_0000_BD37_6388
    )

    static func isValidPrivateKey(_ data: Data) -> Bool {
        guard data.count == 28 else { return false }
        let k = U256(bigEndian28: data)
        return k != .zero && k < n
    }

    static func publicKey(forPrivateKey data: Data) -> Data? {
        guard isValidPrivateKey(data) else { return nil }
        let k = U256(bigEndian28: data)
        let g = JacobianPoint(x: gx, y: gy, z: .one, isInfinity: false)
        let q = scalarMul(g, k)
        guard !q.isInfinity else { return nil }
        let (ax, ay) = toAffine(q)
        var out = Data(capacity: 57)
        out.append(0x04)
        out.append(ax.bigEndian28)
        out.append(ay.bigEndian28)
        return out
    }

    // MARK: Field arithmetic mod p

    private static func addRaw(_ a: U256, _ b: U256) -> (U256, UInt64) {
        let (s0, c0) = a.w0.addingReportingOverflow(b.w0)
        let (s1a, c1a) = a.w1.addingReportingOverflow(b.w1)
        let (s1, c1b) = s1a.addingReportingOverflow(c0 ? 1 : 0)
        let c1 = c1a || c1b
        let (s2a, c2a) = a.w2.addingReportingOverflow(b.w2)
        let (s2, c2b) = s2a.addingReportingOverflow(c1 ? 1 : 0)
        let c2 = c2a || c2b
        let (s3a, c3a) = a.w3.addingReportingOverflow(b.w3)
        let (s3, c3b) = s3a.addingReportingOverflow(c2 ? 1 : 0)
        return (U256(w0: s0, w1: s1, w2: s2, w3: s3), (c3a || c3b) ? 1 : 0)
    }

    private static func subRaw(_ a: U256, _ b: U256) -> (U256, Bool) {
        let (d0, b0) = a.w0.subtractingReportingOverflow(b.w0)
        let (d1a, b1a) = a.w1.subtractingReportingOverflow(b.w1)
        let (d1, b1b) = d1a.subtractingReportingOverflow(b0 ? 1 : 0)
        let b1 = b1a || b1b
        let (d2a, b2a) = a.w2.subtractingReportingOverflow(b.w2)
        let (d2, b2b) = d2a.subtractingReportingOverflow(b1 ? 1 : 0)
        let b2 = b2a || b2b
        let (d3a, b3a) = a.w3.subtractingReportingOverflow(b.w3)
        let (d3, b3b) = d3a.subtractingReportingOverflow(b2 ? 1 : 0)
        return (U256(w0: d0, w1: d1, w2: d2, w3: d3), b3a || b3b)
    }

    private static func fpAdd(_ a: U256, _ b: U256) -> U256 {
        let (s, carry) = addRaw(a, b)
        if carry != 0 || s >= p {
            return subRaw(s, p).0
        }
        return s
    }

    private static func fpSub(_ a: U256, _ b: U256) -> U256 {
        let (d, borrow) = subRaw(a, b)
        return borrow ? addRaw(d, p).0 : d
    }

    private static func fpMul(_ a: U256, _ b: U256) -> U256 {
        // Double-and-add mod p over 224 bits (fast enough for single key derivation: ~0.2ms)
        var acc = U256.zero
        var base = a
        for i in 0..<224 {
            if b.bit(at: i) {
                acc = fpAdd(acc, base)
            }
            base = fpAdd(base, base)
        }
        return acc
    }

    private static func fpSqr(_ a: U256) -> U256 {
        fpMul(a, a)
    }

    private static func fpInv(_ a: U256) -> U256 {
        // Fermat: a^(p - 2) mod p
        let exp = subRaw(p, U256(w0: 2, w1: 0, w2: 0, w3: 0)).0
        var result = U256.one
        var base = a
        for i in 0..<224 {
            if exp.bit(at: i) {
                result = fpMul(result, base)
            }
            base = fpSqr(base)
        }
        return result
    }

    // MARK: Jacobian Curve Operations (a = -3 mod p)

    private struct JacobianPoint {
        var x: U256
        var y: U256
        var z: U256
        var isInfinity: Bool
        static let infinity = JacobianPoint(x: .zero, y: .one, z: .zero, isInfinity: true)
    }

    private static func pointDouble(_ pt: JacobianPoint) -> JacobianPoint {
        if pt.isInfinity || pt.y == .zero { return .infinity }
        let delta = fpSqr(pt.z)
        let gamma = fpSqr(pt.y)
        let beta = fpMul(pt.x, gamma)

        let t1 = fpSub(pt.x, delta)
        let t2 = fpAdd(pt.x, delta)
        let t3 = fpMul(t1, t2)
        let alpha = fpAdd(fpAdd(t3, t3), t3) // 3 * (X - Z^2) * (X + Z^2)

        let fourBeta = fpAdd(fpAdd(beta, beta), fpAdd(beta, beta))
        let eightBeta = fpAdd(fourBeta, fourBeta)
        let x3 = fpSub(fpSqr(alpha), eightBeta)

        let zPlusY = fpAdd(pt.y, pt.z)
        let z3 = fpSub(fpSub(fpSqr(zPlusY), gamma), delta)

        let gamma2 = fpSqr(gamma)
        let eightGamma2 = fpAdd(fpAdd(fpAdd(gamma2, gamma2), fpAdd(gamma2, gamma2)),
                                fpAdd(fpAdd(gamma2, gamma2), fpAdd(gamma2, gamma2)))
        let y3 = fpSub(fpMul(alpha, fpSub(fourBeta, x3)), eightGamma2)

        return JacobianPoint(x: x3, y: y3, z: z3, isInfinity: false)
    }

    private static func pointAdd(_ p1: JacobianPoint, _ p2: JacobianPoint) -> JacobianPoint {
        if p1.isInfinity { return p2 }
        if p2.isInfinity { return p1 }

        let z1z1 = fpSqr(p1.z)
        let z2z2 = fpSqr(p2.z)
        let u1 = fpMul(p1.x, z2z2)
        let u2 = fpMul(p2.x, z1z1)
        let s1 = fpMul(p1.y, fpMul(p2.z, z2z2))
        let s2 = fpMul(p2.y, fpMul(p1.z, z1z1))

        if u1 == u2 {
            if s1 == s2 {
                return pointDouble(p1)
            } else {
                return .infinity
            }
        }

        let h = fpSub(u2, u1)
        let twoH = fpAdd(h, h)
        let i = fpSqr(twoH)
        let j = fpMul(h, i)
        let r = fpAdd(fpSub(s2, s1), fpSub(s2, s1))
        let v = fpMul(u1, i)

        let x3 = fpSub(fpSub(fpSqr(r), j), fpAdd(v, v))
        let y3 = fpSub(fpMul(r, fpSub(v, x3)), fpAdd(fpMul(s1, j), fpMul(s1, j)))
        let z3 = fpMul(fpSub(fpSub(fpSqr(fpAdd(p1.z, p2.z)), z1z1), z2z2), h)

        return JacobianPoint(x: x3, y: y3, z: z3, isInfinity: false)
    }

    private static func scalarMul(_ base: JacobianPoint, _ scalar: U256) -> JacobianPoint {
        var r = JacobianPoint.infinity
        var q = base
        for i in 0..<224 {
            if scalar.bit(at: i) {
                r = pointAdd(r, q)
            }
            q = pointDouble(q)
        }
        return r
    }

    private static func toAffine(_ pt: JacobianPoint) -> (U256, U256) {
        let zInv = fpInv(pt.z)
        let zInv2 = fpSqr(zInv)
        let zInv3 = fpMul(zInv2, zInv)
        return (fpMul(pt.x, zInv2), fpMul(pt.y, zInv3))
    }
}
