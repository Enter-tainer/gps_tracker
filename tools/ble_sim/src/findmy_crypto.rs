//! Apple Find My offline finding P-224 key derivation and BLE advertisement builder.
//!
//! Mirrors `firmware/src/findmy.rs` so PC simulation tests validate the exact
//! rolling-key cryptography, byte ordering, and 31-byte Legacy PDU payload used on hardware.

use p224::elliptic_curve::ops::Reduce;
use p224::elliptic_curve::sec1::ToEncodedPoint;
use p224::{FieldBytes, ProjectivePoint, Scalar};
use sha2::{Digest, Sha256};

/// Key rotation interval in seconds (15 minutes).
pub const KEY_ROTATION_SECS: u64 = 900;

/// Fixed-size buffer for KDF output (max 72 bytes for "diversify").
struct KdfOutput {
    data: [u8; 72],
    len: usize,
}

impl KdfOutput {
    fn new() -> Self {
        Self {
            data: [0u8; 72],
            len: 0,
        }
    }

    fn as_slice(&self) -> &[u8] {
        &self.data[..self.len]
    }
}

/// ANSI X9.63 Key Derivation Function using SHA-256.
pub fn kdf(input: &[u8], shared_info: &[u8], bytes_to_return: usize) -> [u8; 72] {
    let mut result = KdfOutput::new();
    let mut counter: u32 = 1;

    while result.len < bytes_to_return {
        let mut sha = Sha256::new();
        sha.update(input);
        sha.update(counter.to_be_bytes());
        sha.update(shared_info);
        let hash = sha.finalize();

        let remaining = bytes_to_return - result.len;
        let to_copy = remaining.min(32);
        result.data[result.len..result.len + to_copy].copy_from_slice(&hash[..to_copy]);
        result.len += to_copy;
        counter += 1;
    }

    let _ = result.as_slice();
    result.data
}

/// Advance symmetric key from `start_sk` at `start_counter` to `target_counter`.
pub fn advance_sk(start_sk: &[u8; 32], start_counter: u32, target_counter: u32) -> [u8; 32] {
    let mut sk = *start_sk;
    for _ in start_counter..target_counter {
        let derived = kdf(&sk, b"update", 32);
        sk.copy_from_slice(&derived[..32]);
    }
    sk
}

/// P-224 curve order minus 1 (`q - 1`) in 4 little-endian `u64` limbs.
/// `q     = 0xFFFFFFFF_FFFFFFFF_FFFFFFFF_FFFF16A2_E0B8F03E_13DD2945_5C5C2A3D`
/// `q - 1 = 0xFFFFFFFF_FFFFFFFF_FFFFFFFF_FFFF16A2_E0B8F03E_13DD2945_5C5C2A3C`
const P224_ORDER_MINUS_1: [u64; 4] = [
    0x13DD_2945_5C5C_2A3C,
    0xFFFF_16A2_E0B8_F03E,
    0xFFFF_FFFF_FFFF_FFFF,
    0x0000_0000_FFFF_FFFF,
];

fn u256_ge(a: &[u64; 4], b: &[u64; 4]) -> bool {
    for i in (0..4).rev() {
        if a[i] != b[i] {
            return a[i] > b[i];
        }
    }
    true
}

fn u256_sub_assign(a: &mut [u64; 4], b: &[u64; 4]) {
    let mut borrow = false;
    for i in 0..4 {
        let (d1, b1) = a[i].overflowing_sub(b[i]);
        let (d2, b2) = d1.overflowing_sub(u64::from(borrow));
        a[i] = d2;
        borrow = b1 || b2;
    }
}

fn u256_shl1_or(a: &mut [u64; 4], bit: u64) {
    let mut carry = bit & 1;
    for limb in a.iter_mut() {
        let next_carry = *limb >> 63;
        *limb = (*limb << 1) | carry;
        carry = next_carry;
    }
}

fn u256_add1(a: &mut [u64; 4]) {
    let mut carry = 1u64;
    for limb in a.iter_mut() {
        let (sum, c) = limb.overflowing_add(carry);
        *limb = sum;
        carry = u64::from(c);
    }
}

fn bytes_to_scalar(bytes: &[u8]) -> Scalar {
    let mut buf = FieldBytes::default();
    let copy_len = bytes.len().min(28);
    buf[28 - copy_len..].copy_from_slice(&bytes[..copy_len]);
    Scalar::reduce_bytes(&buf)
}

/// Standard Apple Find My diversification scalar: `(int_be(bytes) mod (q - 1)) + 1`.
pub fn diversify_scalar(bytes: &[u8]) -> Scalar {
    let mut rem = [0u64; 4];
    for &byte in bytes {
        for shift in (0..8).rev() {
            u256_shl1_or(&mut rem, u64::from((byte >> shift) & 1));
            if u256_ge(&rem, &P224_ORDER_MINUS_1) {
                u256_sub_assign(&mut rem, &P224_ORDER_MINUS_1);
            }
        }
    }
    u256_add1(&mut rem);

    let mut buf = FieldBytes::default();
    buf[0..4].copy_from_slice(&(rem[3] as u32).to_be_bytes());
    buf[4..12].copy_from_slice(&rem[2].to_be_bytes());
    buf[12..20].copy_from_slice(&rem[1].to_be_bytes());
    buf[20..28].copy_from_slice(&rem[0].to_be_bytes());
    Scalar::reduce_bytes(&buf)
}

/// Derive the 28-byte P-224 public key X-coordinate for rolling interval `counter`.
pub fn derive_key_at(master_private: &[u8; 28], sk0: &[u8; 32], counter: u32) -> [u8; 28] {
    let sk = advance_sk(sk0, 0, counter);
    let diversified = kdf(&sk, b"diversify", 72);
    let u_bytes = &diversified[..36];
    let v_bytes = &diversified[36..72];

    let d0 = bytes_to_scalar(master_private);
    let u_i = diversify_scalar(u_bytes);
    let v_i = diversify_scalar(v_bytes);
    let d_i = d0 * u_i + v_i;

    let p_i = ProjectivePoint::GENERATOR * d_i;
    let p_i_affine = p_i.to_affine();
    let encoded = p_i_affine.to_encoded_point(false);
    let x_bytes = encoded.x().expect("valid point");

    let mut public_key_x = [0u8; 28];
    public_key_x.copy_from_slice(x_bytes);
    public_key_x
}

/// Map battery percentage to Apple Find My status byte (generic Apple device bits `0b00`,
/// battery level in bits 7..6).
pub fn battery_to_status(battery_percent: u8) -> u8 {
    if battery_percent > 80 {
        0x00
    } else if battery_percent > 30 {
        0x40
    } else if battery_percent > 10 {
        0x80
    } else {
        0xC0
    }
}

/// Build the 31-byte Apple Find My Legacy BLE advertisement payload.
pub fn build_adv_payload(public_key_x: &[u8; 28], status: u8) -> [u8; 31] {
    let mut payload = [0u8; 31];
    payload[0] = 0x1e; // Length (30)
    payload[1] = 0xff; // Manufacturer Specific Data
    payload[2] = 0x4c; // Apple Company ID (little-endian)
    payload[3] = 0x00;
    payload[4] = 0x12; // Offline Finding type
    payload[5] = 0x19; // Payload length (25 bytes)
    payload[6] = status;
    payload[7..29].copy_from_slice(&public_key_x[6..28]);
    payload[29] = public_key_x[0] >> 6;
    payload[30] = 0x00; // Hint byte (reserved)
    payload
}

/// Extract BLE static random address (LSB-first) from `public_key_x`.
pub fn build_ble_address(public_key_x: &[u8; 28]) -> [u8; 6] {
    [
        public_key_x[5],
        public_key_x[4],
        public_key_x[3],
        public_key_x[2],
        public_key_x[1],
        public_key_x[0] | 0xC0,
    ]
}

/// Reconstruct the 28-byte `public_key_x` from over-the-air `(MAC_lsb, adv_payload)`.
pub fn reconstruct_public_key_x(ble_addr_lsb: &[u8; 6], adv_payload: &[u8; 31]) -> [u8; 28] {
    let mut key = [0u8; 28];
    key[0] = (ble_addr_lsb[5] & 0x3F) | ((adv_payload[29] & 0x03) << 6);
    key[1] = ble_addr_lsb[4];
    key[2] = ble_addr_lsb[3];
    key[3] = ble_addr_lsb[2];
    key[4] = ble_addr_lsb[1];
    key[5] = ble_addr_lsb[0];
    key[6..28].copy_from_slice(&adv_payload[7..29]);
    key
}

/// SHA-256 index hash Apple uses for Find My report lookup.
pub fn hashed_adv_key(public_key_x: &[u8; 28]) -> [u8; 32] {
    let mut hasher = Sha256::new();
    hasher.update(public_key_x);
    let digest = hasher.finalize();
    let mut out = [0u8; 32];
    out.copy_from_slice(&digest);
    out
}

/// Derive full Find My advertisement bundle `(payload, ble_addr_lsb, public_key_x)` for `counter`.
pub fn derive_advertisement(
    master_private: &[u8; 28],
    sk0: &[u8; 32],
    counter: u32,
    battery_percent: u8,
) -> ([u8; 31], [u8; 6], [u8; 28]) {
    let pub_x = derive_key_at(master_private, sk0, counter);
    let status = battery_to_status(battery_percent);
    let payload = build_adv_payload(&pub_x, status);
    let addr = build_ble_address(&pub_x);
    (payload, addr, pub_x)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip_reconstruct_key_from_air_packet() {
        let priv_key = [0x11u8; 28];
        let sk0 = [0x22u8; 32];
        for counter in 0..4u32 {
            let (payload, addr, pub_x) = derive_advertisement(&priv_key, &sk0, counter, 95);
            assert_eq!(
                addr[5] & 0xC0,
                0xC0,
                "static random address MSBs must be 0b11"
            );
            assert_eq!(payload[0..6], [0x1e, 0xff, 0x4c, 0x00, 0x12, 0x19]);
            assert_eq!(payload[6], 0x00);
            assert_eq!(battery_to_status(95), 0x00);
            assert_eq!(battery_to_status(50), 0x40);
            assert_eq!(battery_to_status(20), 0x80);
            assert_eq!(battery_to_status(5), 0xC0);
            let reconstructed = reconstruct_public_key_x(&addr, &payload);
            assert_eq!(
                reconstructed, pub_x,
                "counter {counter} key reconstruction mismatch"
            );
        }
    }

    #[test]
    fn matches_python_findmy_reference_vectors() {
        let priv_key = [0x11u8; 28];
        let sk0 = [0x22u8; 32];
        // Generated via `tools/src/gps_tracker_tools/findmy.py` (`derive_key_at`, `ble_address_from_key`, `hashed_adv_key`)
        let expected_pub_x_hex = [
            "00388d700474597ac1deae4ac1f771337573d10ad93c7a652f21eba3",
            "ac24de0019ccc253fc886d51b2fe9ece474c23872bf0ad9ca00afa01",
            "cc2c92eec04ef95ad56dadbd062b37c4da73a81ae33d7c42be5db0d1",
        ];
        // Python outputs big-endian AA:BB:CC:DD:EE:FF; BLE HCI / BdAddr is LSB-first [FF, EE, DD, CC, BB, AA]
        let expected_addr_lsb: [[u8; 6]; 3] = [
            [0x74, 0x04, 0x70, 0x8D, 0x38, 0xC0], // C0:38:8D:70:04:74
            [0xCC, 0x19, 0x00, 0xDE, 0x24, 0xEC], // EC:24:DE:00:19:CC
            [0x4E, 0xC0, 0xEE, 0x92, 0x2C, 0xCC], // CC:2C:92:EE:C0:4E
        ];

        for (counter, (&expected_hex, expected_addr)) in expected_pub_x_hex
            .iter()
            .zip(expected_addr_lsb.iter())
            .enumerate()
        {
            let (_, addr, pub_x) = derive_advertisement(&priv_key, &sk0, counter as u32, 95);
            let actual_hex: String = pub_x.iter().map(|b| format!("{b:02x}")).collect();
            assert_eq!(
                actual_hex, expected_hex,
                "pub_x mismatch at counter {counter}"
            );
            assert_eq!(
                &addr, expected_addr,
                "ble_addr mismatch at counter {counter}"
            );
            let h = hashed_adv_key(&pub_x);
            assert_eq!(h.len(), 32);
        }
    }

    #[test]
    fn diversify_scalar_matches_python_mod_q_minus_1_plus_1() {
        let to_hex =
            |s: Scalar| -> String { s.to_bytes().iter().map(|b| format!("{b:02x}")).collect() };

        // 0 -> 1
        assert_eq!(
            to_hex(diversify_scalar(&[0u8; 36])),
            "00000000000000000000000000000000000000000000000000000001"
        );
        // q - 2 -> q - 1
        let mut q_minus_2 = [0u8; 36];
        q_minus_2[8..].copy_from_slice(&[
            0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff,
            0x16, 0xa2, 0xe0, 0xb8, 0xf0, 0x3e, 0x13, 0xdd, 0x29, 0x45, 0x5c, 0x5c, 0x2a, 0x3b,
        ]);
        assert_eq!(
            to_hex(diversify_scalar(&q_minus_2)),
            "ffffffffffffffffffffffffffff16a2e0b8f03e13dd29455c5c2a3c"
        );
        // q - 1 -> 1
        let mut q_minus_1 = q_minus_2;
        q_minus_1[35] = 0x3c;
        assert_eq!(
            to_hex(diversify_scalar(&q_minus_1)),
            "00000000000000000000000000000000000000000000000000000001"
        );
        // q -> 2
        let mut q = q_minus_2;
        q[35] = 0x3d;
        assert_eq!(
            to_hex(diversify_scalar(&q)),
            "00000000000000000000000000000000000000000000000000000002"
        );
        // 0xFF * 36 (full 288-bit max value)
        assert_eq!(
            to_hex(diversify_scalar(&[0xFFu8; 36])),
            "000000000000e95d1f470fc1ec22d6baa3a3d5c40000000000000000"
        );
    }
}
