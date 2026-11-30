//! 加密原语，逐条对应 Kotlin core/crypto/Crypto.kt。
//!
//! - 主密码 KDF 现为 Argon2id v1.3：64 MiB / t=3 / p=1
//! - AES-256-GCM，12 字节随机 IV，128 位 tag，输出 IV||CT||TAG
//! - AAD 由容器头生成：DEK 包裹绑定 KDF 头，payload 绑定整个头（见 container.rs）
//! - KEK 只在包裹/解包 DEK 的瞬间存在，用完立即擦除

use aes_gcm::aead::{Aead, Payload};
use aes_gcm::{Aes256Gcm, KeyInit, Nonce};
use base64::engine::general_purpose::STANDARD as B64;
use base64::Engine as _;
use rand::rngs::OsRng;
use rand::RngCore;

/// Argon2id 固定参数，与 Kotlin `Crypto.ARGON2_*` 逐位一致。
/// 64 MiB 显著提高 GPU/ASIC 暴力破解成本；t=3 增加迭代轮数。
pub const ARGON2_M_COST_KIB: u32 = 65_536;
pub const ARGON2_T_COST: u32 = 3;
pub const ARGON2_P_COST: u32 = 1;
/// 兜底上限：即使调用方误传参数，也不会真的申请超大内存。
pub const ARGON2_MAX_M_COST_KIB: u32 = 131_072;

pub const IV_BYTES: usize = 12;
pub const TAG_BYTES: usize = 16;
pub const KEY_BYTES: usize = 32;

pub fn random_bytes(len: usize) -> Vec<u8> {
    let mut buf = vec![0u8; len];
    OsRng.fill_bytes(&mut buf);
    buf
}

/// Argon2id v1.3 派生，口令按 UTF-8 字节输入（两端一致）。
pub fn derive_key_argon2id(
    password: &str,
    salt: &[u8],
    m_cost_kib: u32,
    t_cost: u32,
    p_cost: u32,
) -> Result<[u8; KEY_BYTES], String> {
    use argon2::{Algorithm, Argon2, Params, Version};

    if !(8..=ARGON2_MAX_M_COST_KIB).contains(&m_cost_kib) {
        return Err("Argon2 内存参数异常".to_string());
    }
    if !(1..=64).contains(&t_cost) {
        return Err("Argon2 迭代次数异常".to_string());
    }
    if !(1..=64).contains(&p_cost) {
        return Err("Argon2 并行度异常".to_string());
    }

    let params = Params::new(m_cost_kib, t_cost, p_cost, Some(KEY_BYTES))
        .map_err(|e| format!("Argon2 参数无效：{e}"))?;
    let hasher = Argon2::new(Algorithm::Argon2id, Version::V0x13, params);
    let mut out = [0u8; KEY_BYTES];
    hasher
        .hash_password_into(password.as_bytes(), salt, &mut out)
        .map_err(|e| format!("Argon2 密钥派生失败：{e}"))?;
    Ok(out)
}

/// AES-256-GCM 加密，返回 IV||CT||TAG。
pub fn encrypt(key: &[u8], plaintext: &[u8], aad: &[u8]) -> Result<Vec<u8>, String> {
    let cipher = Aes256Gcm::new_from_slice(key).map_err(|e| format!("密钥长度无效：{e}"))?;
    let mut iv = [0u8; IV_BYTES];
    OsRng.fill_bytes(&mut iv);
    let ct = cipher
        .encrypt(
            Nonce::from_slice(&iv),
            Payload {
                msg: plaintext,
                aad,
            },
        )
        .map_err(|_| "加密失败".to_string())?;
    let mut out = Vec::with_capacity(IV_BYTES + ct.len());
    out.extend_from_slice(&iv);
    out.extend_from_slice(&ct);
    Ok(out)
}

/// AES-256-GCM 解密，blob 为 IV||CT||TAG。
pub fn decrypt(key: &[u8], blob: &[u8], aad: &[u8]) -> Result<Vec<u8>, String> {
    if blob.len() < IV_BYTES + TAG_BYTES {
        return Err("密文长度不足".to_string());
    }
    let (iv, ct) = blob.split_at(IV_BYTES);
    let cipher = Aes256Gcm::new_from_slice(key).map_err(|e| format!("密钥长度无效：{e}"))?;
    cipher
        .decrypt(Nonce::from_slice(iv), Payload { msg: ct, aad })
        .map_err(|_| "解密失败".to_string())
}

pub fn wrap_dek(kek: &[u8], dek: &[u8], aad: &[u8]) -> Result<Vec<u8>, String> {
    encrypt(kek, dek, aad)
}

pub fn unwrap_dek(kek: &[u8], wrapped: &[u8], aad: &[u8]) -> Result<[u8; KEY_BYTES], String> {
    let raw = decrypt(kek, wrapped, aad)?;
    let arr: [u8; KEY_BYTES] = raw
        .as_slice()
        .try_into()
        .map_err(|_| "被包裹的密钥长度异常".to_string())?;
    Ok(arr)
}

pub fn to_base64(bytes: &[u8]) -> String {
    B64.encode(bytes)
}

pub fn from_base64(text: &str) -> Result<Vec<u8>, String> {
    B64.decode(text)
        .map_err(|e| format!("Base64 解码失败：{e}"))
}

/// 大写 hex，对应 Kotlin `Crypto.toHex`（%02X）。
pub fn to_hex(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let mut s = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        s.push(HEX[(b >> 4) as usize] as char);
        s.push(HEX[(b & 0x0f) as usize] as char);
    }
    s
}

/// 尽力擦除内存中的密钥/明文：`write_volatile` 阻止优化器把清零当成死代码消掉。
pub fn wipe(buf: &mut [u8]) {
    for b in buf.iter_mut() {
        unsafe { std::ptr::write_volatile(b, 0) };
    }
    std::sync::atomic::compiler_fence(std::sync::atomic::Ordering::SeqCst);
}

/// 常数时间比较（不因首字节不同提前返回），用于核对主密码解开出的 DEK。
pub fn ct_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (x, y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn argon2id_hashes_chinese_password_as_utf8() {
        let salt: Vec<u8> = (0u8..16).collect();
        let key = derive_key_argon2id(
            "中文密码Abc123",
            &salt,
            ARGON2_M_COST_KIB,
            ARGON2_T_COST,
            ARGON2_P_COST,
        )
        .unwrap();
        assert_eq!(
            to_hex(&key),
            "684F8733E8BF6129518805888E124D501CA4BBE57D6AE01CD7F7E751B33C8948",
        );
    }

    #[test]
    fn encrypt_decrypt_roundtrip_and_layout() {
        let key = [7u8; KEY_BYTES];
        let msg = "口令密码 🔐".as_bytes();
        let blob = encrypt(&key, msg, b"aad").unwrap();
        assert_eq!(blob.len(), IV_BYTES + msg.len() + TAG_BYTES);
        assert_eq!(decrypt(&key, &blob, b"aad").unwrap(), msg);
        assert!(decrypt(&key, &blob, b"bad").is_err());
        assert!(decrypt(&[8u8; KEY_BYTES], &blob, b"aad").is_err());
        let mut tampered = blob.clone();
        tampered[IV_BYTES] ^= 0x01;
        assert!(decrypt(&key, &tampered, b"aad").is_err());
    }

    #[test]
    fn wrap_dek_layout_is_60_bytes() {
        let kek = [9u8; KEY_BYTES];
        let dek = [3u8; KEY_BYTES];
        let wrapped = wrap_dek(&kek, &dek, b"aad").unwrap();
        assert_eq!(wrapped.len(), IV_BYTES + KEY_BYTES + TAG_BYTES);
        assert_eq!(unwrap_dek(&kek, &wrapped, b"aad").unwrap(), dek);
        assert!(unwrap_dek(&[1u8; KEY_BYTES], &wrapped, b"aad").is_err());
        assert!(unwrap_dek(&kek, &wrapped, b"other").is_err());
        assert!(unwrap_dek(&kek, &wrapped[..39], b"aad").is_err());
    }

    #[test]
    fn base64_and_hex() {
        assert_eq!(to_base64(b"hello"), "aGVsbG8=");
        assert_eq!(from_base64("aGVsbG8=").unwrap(), b"hello");
        assert_eq!(to_hex(&[0x00, 0x0f, 0xff]), "000FFF");
    }

    /// 与 Android BouncyCastle 同一套参数，两端断言同一个值。
    #[test]
    fn argon2id_matches_android_vector() {
        let salt: Vec<u8> = (0u8..16).collect();
        let key = derive_key_argon2id(
            "MySafePass-Test",
            &salt,
            ARGON2_M_COST_KIB,
            ARGON2_T_COST,
            ARGON2_P_COST,
        )
        .unwrap();
        assert_eq!(
            to_hex(&key),
            "08A58108D6C59292ABEEF3B2B6EB5E04144DBC19E54311B618B057AF423809B3"
        );
    }

    #[test]
    fn argon2id_rejects_absurd_params() {
        let salt = [0u8; 16];
        assert!(derive_key_argon2id("pw", &salt, 4 * 1024 * 1024, 3, 1).is_err());
        assert!(derive_key_argon2id("pw", &salt, 0, 3, 1).is_err());
        assert!(derive_key_argon2id("pw", &salt, 65_536, 0, 1).is_err());
        assert!(derive_key_argon2id("pw", &salt, 65_536, 3, 0).is_err());
    }

    #[test]
    fn wipe_and_ct_eq() {
        let mut secret = [0xABu8; 32];
        wipe(&mut secret);
        assert!(secret.iter().all(|b| *b == 0));
        assert!(ct_eq(&[1, 2, 3], &[1, 2, 3]));
        assert!(!ct_eq(&[1, 2, 3], &[1, 2, 4]));
        assert!(!ct_eq(&[1], &[1, 2]));
    }
}
