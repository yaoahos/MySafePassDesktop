//! 加密保险库容器，逐条对应 Kotlin core/crypto/VaultContainer.kt。
//!
//! 当前格式：v1，magic `SPV1`。`version` 是头部里的显式字段，后续格式演进按它分派。
//! 文件结构（大端）：
//! magic(4) | version(i32=1) | kdf_id(i32=2) | m_cost(i32) | t_cost(i32) | p_cost(i32)
//! | salt_len(i32) | salt | wrapped_len(i32) | wrapped_dek | payload_len(i32) | payload
//!
//! - KDF 固定 Argon2id 64 MiB / t=3 / p=1；头中参数必须逐项等于固定值，否则拒绝。
//! - salt 固定 16 字节，wrapped_dek 固定 60 字节，payload 至少 28 字节（IV + tag）。
//! - payload 是 gzip(JSON) 后 AES-256-GCM 加密，DEK 由主密码派生的 KEK 包裹。
//! - DEK 包裹的 AAD = KDF 头（magic/version/kdf/参数）；payload 的 AAD = 整个头（含 salt、wrapped、长度声明）。
//!   任何头字段被替换/篡改都会让解密失败，不再存在"只改头不改密文"的可乘之机。
//! - magic、版本号、KDF、参数与长度都要校验：magic/KDF/参数不符视为无效文件，未知版本报「不支持」。

use crate::sp::crypto::{
    ct_eq, decrypt, derive_key_argon2id, encrypt, random_bytes, to_base64, unwrap_dek, wipe,
    wrap_dek, ARGON2_M_COST_KIB, ARGON2_P_COST, ARGON2_T_COST, IV_BYTES, KEY_BYTES, TAG_BYTES,
};
use crate::sp::fsutil::write_atomic;
use crate::sp::model::Vault;
use std::path::Path;

const MAGIC: &[u8; 4] = b"SPV1";
const VERSION: i32 = 1;
const KDF_ARGON2ID: i32 = 2;
const SALT_BYTES: usize = 16;
const WRAPPED_BYTES: usize = IV_BYTES + KEY_BYTES + TAG_BYTES;
/// 单个库文件的密文上限，防止伪造头部把内存撑爆。
const MAX_PAYLOAD_BYTES: i32 = 64 * 1024 * 1024;
/// 解压后的 JSON 上限，防止压缩炸弹把内存撑爆。
const MAX_PLAINTEXT_BYTES: usize = 256 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ContainerError {
    #[error("主密码错误，或数据库文件已损坏")]
    WrongPassword,
    #[error("{0}")]
    Format(String),
}

#[derive(Debug)]
pub struct VaultContainer {
    pub vault: Vault,
    pub dek: [u8; KEY_BYTES],
    salt: Vec<u8>,
    wrapped_dek: Vec<u8>,
}

struct Header {
    salt: Vec<u8>,
    wrapped: Vec<u8>,
    payload: Vec<u8>,
}

/// KDF 头（AAD 的一部分）：magic + version + kdf_id + m/t/p。
fn kdf_header() -> Vec<u8> {
    let mut out = Vec::with_capacity(24);
    out.extend_from_slice(MAGIC);
    out.extend_from_slice(&VERSION.to_be_bytes());
    out.extend_from_slice(&KDF_ARGON2ID.to_be_bytes());
    out.extend_from_slice(&(ARGON2_M_COST_KIB as i32).to_be_bytes());
    out.extend_from_slice(&(ARGON2_T_COST as i32).to_be_bytes());
    out.extend_from_slice(&(ARGON2_P_COST as i32).to_be_bytes());
    out
}

/// payload 的完整头 AAD：KDF 头 + 所有长度字段与 salt/wrapped。
fn payload_aad(salt: &[u8], wrapped: &[u8], payload_len: usize) -> Vec<u8> {
    let mut out = kdf_header();
    out.extend_from_slice(&(salt.len() as i32).to_be_bytes());
    out.extend_from_slice(salt);
    out.extend_from_slice(&(wrapped.len() as i32).to_be_bytes());
    out.extend_from_slice(wrapped);
    out.extend_from_slice(&(payload_len as i32).to_be_bytes());
    out
}

/// 大端读取 + 剩余长度检查（对齐 Kotlin DataInputStream）。
struct Reader<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> Reader<'a> {
    fn new(bytes: &'a [u8]) -> Self {
        Reader { bytes, pos: 0 }
    }

    fn available(&self) -> usize {
        self.bytes.len() - self.pos
    }

    fn take(&mut self, n: usize) -> Result<&'a [u8], String> {
        if self.available() < n {
            return Err("null".to_string());
        }
        let slice = &self.bytes[self.pos..self.pos + n];
        self.pos += n;
        Ok(slice)
    }

    fn i32(&mut self) -> Result<i32, String> {
        let b = self.take(4)?;
        Ok(i32::from_be_bytes([b[0], b[1], b[2], b[3]]))
    }

    fn chunk(&mut self, min: i32, max: i32, name: &str) -> Result<Vec<u8>, String> {
        let size = self.i32()?;
        if size < min || size > max {
            return Err(format!("{name} 长度异常"));
        }
        if size as usize > self.available() {
            return Err(format!("{name} 长度超出文件实际大小"));
        }
        Ok(self.take(size as usize)?.to_vec())
    }

    fn exact(&mut self, expected: usize, name: &str) -> Result<Vec<u8>, String> {
        let size = self.i32()?;
        if size != expected as i32 {
            return Err(format!("{name} 长度异常"));
        }
        if size as usize > self.available() {
            return Err(format!("{name} 长度超出文件实际大小"));
        }
        Ok(self.take(size as usize)?.to_vec())
    }
}

fn read_header(bytes: &[u8]) -> Result<Header, String> {
    let mut r = Reader::new(bytes);
    let magic = r.take(MAGIC.len())?;
    if magic != MAGIC {
        return Err("不是有效的保险库文件".to_string());
    }
    let version = r.i32()?;
    if version != VERSION {
        return Err(format!("不支持的数据库版本：{version}"));
    }
    let kdf_id = r.i32()?;
    if kdf_id != KDF_ARGON2ID {
        return Err(format!("不支持的密钥派生算法：{kdf_id}"));
    }
    // 参数必须逐项匹配固定值：不接受文件头指定的其它强度（弱参数降级攻击）。
    let m = r.i32()?;
    let t = r.i32()?;
    let p = r.i32()?;
    if m != ARGON2_M_COST_KIB as i32 {
        return Err("Argon2 内存参数与当前格式不一致".to_string());
    }
    if t != ARGON2_T_COST as i32 {
        return Err("Argon2 迭代次数与当前格式不一致".to_string());
    }
    if p != ARGON2_P_COST as i32 {
        return Err("Argon2 并行度与当前格式不一致".to_string());
    }
    let salt = r.exact(SALT_BYTES, "salt")?;
    let wrapped = r.exact(WRAPPED_BYTES, "密钥包裹")?;
    let payload = r.chunk((IV_BYTES + TAG_BYTES) as i32, MAX_PAYLOAD_BYTES, "密文")?;
    if r.available() != 0 {
        return Err("文件尾部有多余数据".to_string());
    }
    Ok(Header {
        salt,
        wrapped,
        payload,
    })
}

fn compress(json: &[u8]) -> Vec<u8> {
    use std::io::Write;
    let mut enc = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::new(6));
    enc.write_all(json).expect("gzip 写入内存不会失败");
    enc.finish().expect("gzip 收尾不会失败")
}

fn decompress(bytes: &[u8]) -> Result<Vec<u8>, String> {
    use std::io::Read;
    let decoder = flate2::read::GzDecoder::new(bytes);
    let mut out = Vec::new();
    decoder
        .take(MAX_PLAINTEXT_BYTES as u64 + 1)
        .read_to_end(&mut out)
        .map_err(|e| format!("数据库内容解压失败：{e}"))?;
    if out.len() > MAX_PLAINTEXT_BYTES {
        return Err("数据库内容解压后过大".to_string());
    }
    Ok(out)
}

fn ensure_content_key(vault: &mut Vault) {
    if vault.content_key.trim().is_empty() {
        vault.content_key = to_base64(&random_bytes(32));
    }
}

fn derive_kek(password: &str, salt: &[u8]) -> Result<[u8; KEY_BYTES], ContainerError> {
    derive_key_argon2id(
        password,
        salt,
        ARGON2_M_COST_KIB,
        ARGON2_T_COST,
        ARGON2_P_COST,
    )
    .map_err(ContainerError::Format)
}

impl VaultContainer {
    pub fn create(mut vault: Vault, password: &str) -> Self {
        let salt = random_bytes(SALT_BYTES);
        let mut kek = derive_kek(password, &salt).expect("固定参数派生不会失败");
        let dek = random_bytes(KEY_BYTES);
        let mut dek_arr = [0u8; KEY_BYTES];
        dek_arr.copy_from_slice(&dek);
        let wrapped = wrap_dek(&kek, &dek_arr, &kdf_header()).expect("AES-GCM wrap 不会失败");
        wipe(&mut kek);
        ensure_content_key(&mut vault);
        VaultContainer {
            vault,
            dek: dek_arr,
            salt,
            wrapped_dek: wrapped,
        }
    }

    pub fn open(bytes: &[u8], password: &str) -> Result<Self, ContainerError> {
        let header = read_header(bytes)
            .map_err(|e| ContainerError::Format(format!("无法读取数据库文件：{e}")))?;
        let mut kek = derive_kek(password, &header.salt)?;
        let aad = payload_aad(&header.salt, &header.wrapped, header.payload.len());
        let dek = unwrap_dek(&kek, &header.wrapped, &kdf_header())
            .map_err(|_| ContainerError::WrongPassword)?;
        wipe(&mut kek);
        let mut sealed =
            decrypt(&dek, &header.payload, &aad).map_err(|_| ContainerError::WrongPassword)?;
        let mut plain = decompress(&sealed).map_err(ContainerError::Format)?;
        wipe(&mut sealed);
        let parsed = {
            let text = String::from_utf8_lossy(&plain);
            serde_json::from_str::<Vault>(&text)
        };
        wipe(&mut plain);
        let mut vault =
            parsed.map_err(|e| ContainerError::Format(format!("数据库内容无法解析：{e}")))?;
        ensure_content_key(&mut vault);
        Ok(VaultContainer {
            vault,
            dek,
            salt: header.salt,
            wrapped_dek: header.wrapped,
        })
    }

    pub fn to_bytes(&mut self) -> Vec<u8> {
        ensure_content_key(&mut self.vault);
        let mut json = serde_json::to_vec(&self.vault).expect("Vault 序列化不会失败");
        let mut plain = compress(&json);
        wipe(&mut json);
        let aad = payload_aad(
            &self.salt,
            &self.wrapped_dek,
            IV_BYTES + plain.len() + TAG_BYTES,
        );
        let payload = encrypt(&self.dek, &plain, &aad).expect("AES-GCM 加密不会失败");
        wipe(&mut plain);
        let head = kdf_header();
        let mut out = Vec::with_capacity(
            head.len() + 4 + self.salt.len() + 4 + self.wrapped_dek.len() + 4 + payload.len(),
        );
        out.extend_from_slice(&head);
        out.extend_from_slice(&(self.salt.len() as i32).to_be_bytes());
        out.extend_from_slice(&self.salt);
        out.extend_from_slice(&(self.wrapped_dek.len() as i32).to_be_bytes());
        out.extend_from_slice(&self.wrapped_dek);
        out.extend_from_slice(&(payload.len() as i32).to_be_bytes());
        out.extend_from_slice(&payload);
        out
    }

    pub fn save_to(&mut self, path: &Path) -> Result<(), std::io::Error> {
        let bytes = self.to_bytes();
        write_atomic(path, &bytes)
    }

    /// 修改主密码：生成新 salt 重新包裹同一个 DEK（payload 不动）。
    pub fn change_password(&self, new_password: &str) -> Self {
        let salt = random_bytes(SALT_BYTES);
        let mut kek = derive_kek(new_password, &salt).expect("固定参数派生不会失败");
        let wrapped = wrap_dek(&kek, &self.dek, &kdf_header()).expect("AES-GCM wrap 不会失败");
        wipe(&mut kek);
        VaultContainer {
            vault: self.vault.clone(),
            dek: self.dek,
            salt,
            wrapped_dek: wrapped,
        }
    }

    pub fn with_vault(&self, new_vault: Vault) -> Self {
        VaultContainer {
            vault: new_vault,
            dek: self.dek,
            salt: self.salt.clone(),
            wrapped_dek: self.wrapped_dek.clone(),
        }
    }

    pub fn ensure_content_key(&mut self) {
        ensure_content_key(&mut self.vault);
    }

    pub fn password_correct(&self, password: &str) -> bool {
        let mut kek = match derive_kek(password, &self.salt) {
            Ok(k) => k,
            Err(_) => return false,
        };
        let ok = match unwrap_dek(&kek, &self.wrapped_dek, &kdf_header()) {
            Ok(mut d) => {
                let same = ct_eq(&d, &self.dek);
                wipe(&mut d);
                same
            }
            Err(_) => false,
        };
        wipe(&mut kek);
        ok
    }
}

impl Drop for VaultContainer {
    fn drop(&mut self) {
        wipe(&mut self.dek);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sp::crypto::{IV_BYTES, TAG_BYTES};
    use crate::sp::model::{Field, FieldType, VaultItem};

    fn sample_vault() -> Vault {
        let mut vault = Vault {
            name: "测试密码库".to_string(),
            ..Vault::default()
        };
        let mut item = VaultItem {
            title: "招商银行".to_string(),
            ..VaultItem::default()
        };
        item.fields = vec![
            Field {
                label: "账号".to_string(),
                value: "user@example.com".to_string(),
                ..Field::default()
            },
            Field {
                label: "密码".to_string(),
                value: "p@ssw0rd".to_string(),
                r#type: FieldType::Password,
                sensitive: true,
                ..Field::default()
            },
        ];
        vault.items.push(item);
        vault
    }

    #[test]
    fn create_open_roundtrip_uses_v1_header() {
        let mut c = VaultContainer::create(sample_vault(), "口令123");
        let bytes = c.to_bytes();
        assert_eq!(&bytes[0..4], b"SPV1");
        assert_eq!(i32::from_be_bytes(bytes[4..8].try_into().unwrap()), 1);
        assert_eq!(i32::from_be_bytes(bytes[8..12].try_into().unwrap()), 2);
        assert_eq!(
            i32::from_be_bytes(bytes[12..16].try_into().unwrap()) as u32,
            ARGON2_M_COST_KIB
        );
        assert_eq!(
            i32::from_be_bytes(bytes[16..20].try_into().unwrap()) as u32,
            ARGON2_T_COST
        );
        assert_eq!(
            i32::from_be_bytes(bytes[20..24].try_into().unwrap()) as u32,
            ARGON2_P_COST
        );
        assert_eq!(i32::from_be_bytes(bytes[24..28].try_into().unwrap()), 16);

        let mut c2 = VaultContainer::open(&bytes, "口令123").unwrap();
        assert_eq!(c2.vault.name, "测试密码库");
        assert_eq!(c2.vault.items[0].title, "招商银行");
        assert!(!c2.vault.content_key.trim().is_empty());
        let bytes2 = c2.to_bytes();
        let c3 = VaultContainer::open(&bytes2, "口令123").unwrap();
        assert_eq!(c3.vault, c2.vault);
    }

    #[test]
    fn non_canonical_lengths_are_rejected() {
        let mut c = VaultContainer::create(sample_vault(), "pw");
        let bytes = c.to_bytes();

        // salt 固定 16 字节。
        let mut bad = bytes.clone();
        bad[24..28].copy_from_slice(&8i32.to_be_bytes());
        assert!(VaultContainer::open(&bad, "pw").is_err());

        // wrapped_dek 固定 60 字节。
        let wrapped_len_off = 24 + 4 + SALT_BYTES;
        let mut bad = bytes.clone();
        bad[wrapped_len_off..wrapped_len_off + 4].copy_from_slice(&59i32.to_be_bytes());
        assert!(VaultContainer::open(&bad, "pw").is_err());

        // payload 至少 28 字节（IV + tag）。
        let payload_len_off = wrapped_len_off + 4 + WRAPPED_BYTES;
        let mut bad = bytes.clone();
        bad[payload_len_off..payload_len_off + 4].copy_from_slice(&27i32.to_be_bytes());
        assert!(VaultContainer::open(&bad, "pw").is_err());
    }

    #[test]
    fn header_is_bound_to_ciphertext() {
        let mut c = VaultContainer::create(sample_vault(), "pw");
        let bytes = c.to_bytes();

        // 改版本号 → 直接拒绝（头与密文不再分离）
        let mut changed = bytes.clone();
        changed[7] = 9;
        assert!(VaultContainer::open(&changed, "pw").is_err());

        // 改 Argon2 参数 → 拒绝弱参数降级
        let mut changed = bytes.clone();
        changed[12..16].copy_from_slice(&(8i32).to_be_bytes());
        assert!(VaultContainer::open(&changed, "pw").is_err());

        // 改 salt → 包裹解密失败（错误口令错误，不泄露细节）
        let mut changed = bytes.clone();
        changed[28] ^= 0x01;
        assert_eq!(
            VaultContainer::open(&changed, "pw").unwrap_err(),
            ContainerError::WrongPassword
        );

        // 改 wrapped 中的密文字节 → 包裹解密失败
        // 头 24 + salt_len 4 + salt 16 = 44，之后才是 wrapped_len 与 wrapped。
        let mut changed = bytes.clone();
        let wrapped_len = i32::from_be_bytes(changed[44..48].try_into().unwrap()) as usize;
        let wrapped_off = 48;
        changed[wrapped_off + IV_BYTES] ^= 0x01;
        assert_eq!(
            VaultContainer::open(&changed, "pw").unwrap_err(),
            ContainerError::WrongPassword
        );
        assert!(wrapped_len >= 40);

        // 改 payload 长度声明 → AAD 不匹配
        let mut changed = bytes.clone();
        let wrapped_len = i32::from_be_bytes(changed[44..48].try_into().unwrap()) as usize;
        let payload_len_off = 48 + wrapped_len;
        let declared = (changed.len() - payload_len_off - 4 + 8) as i32;
        changed[payload_len_off..payload_len_off + 4].copy_from_slice(&declared.to_be_bytes());
        assert!(VaultContainer::open(&changed, "pw").is_err());
    }

    #[test]
    fn wrong_password_maps_to_wrong_password() {
        let mut c = VaultContainer::create(sample_vault(), "正确口令");
        let bytes = c.to_bytes();
        let err = VaultContainer::open(&bytes, "错误口令").unwrap_err();
        assert_eq!(err, ContainerError::WrongPassword);
        assert_eq!(err.to_string(), "主密码错误，或数据库文件已损坏");
    }

    #[test]
    fn header_corruption_messages() {
        let mut c = VaultContainer::create(sample_vault(), "pw");
        let mut bytes = c.to_bytes();

        bytes[0] = b'X';
        assert_eq!(
            VaultContainer::open(&bytes, "pw").unwrap_err().to_string(),
            "无法读取数据库文件：不是有效的保险库文件"
        );
        bytes[0] = b'S';

        bytes[4..8].copy_from_slice(&99i32.to_be_bytes());
        assert_eq!(
            VaultContainer::open(&bytes, "pw").unwrap_err().to_string(),
            "无法读取数据库文件：不支持的数据库版本：99"
        );
        bytes[4..8].copy_from_slice(&1i32.to_be_bytes());

        bytes[8..12].copy_from_slice(&1i32.to_be_bytes());
        assert_eq!(
            VaultContainer::open(&bytes, "pw").unwrap_err().to_string(),
            "无法读取数据库文件：不支持的密钥派生算法：1"
        );
        bytes[8..12].copy_from_slice(&2i32.to_be_bytes());

        assert_eq!(
            VaultContainer::open(&bytes[..10], "pw")
                .unwrap_err()
                .to_string(),
            "无法读取数据库文件：null"
        );

        bytes[24..28].copy_from_slice(&7i32.to_be_bytes());
        assert_eq!(
            VaultContainer::open(&bytes, "pw").unwrap_err().to_string(),
            "无法读取数据库文件：salt 长度异常"
        );
    }

    #[test]
    fn trailing_bytes_are_rejected() {
        let mut c = VaultContainer::create(sample_vault(), "pw");
        let mut bytes = c.to_bytes();
        bytes.push(0);
        assert!(VaultContainer::open(&bytes, "pw").is_err());
    }

    #[test]
    fn payload_tamper_fails() {
        let mut c = VaultContainer::create(sample_vault(), "pw");
        let bytes = c.to_bytes();
        let wrapped_len = i32::from_be_bytes(bytes[44..48].try_into().unwrap()) as usize;
        let payload_len_off = 48 + wrapped_len;
        let mut changed = bytes.clone();
        changed[payload_len_off + 4 + IV_BYTES] ^= 0x01;
        assert_eq!(
            VaultContainer::open(&changed, "pw").unwrap_err(),
            ContainerError::WrongPassword
        );
    }

    #[test]
    fn change_password_rewraps_dek_and_can_repeat() {
        let mut c = VaultContainer::create(sample_vault(), "旧口令");
        let old_bytes = c.to_bytes();
        let mut c = c.change_password("新口令");
        let new_bytes = c.to_bytes();
        let opened = VaultContainer::open(&new_bytes, "新口令").unwrap();
        assert_eq!(opened.vault.items.len(), 1);
        assert!(matches!(
            VaultContainer::open(&new_bytes, "旧口令"),
            Err(ContainerError::WrongPassword)
        ));
        assert!(VaultContainer::open(&old_bytes, "旧口令").is_ok());
        assert_eq!(opened.dek, c.dek);

        let mut c2 = c.change_password("Final!Pass1");
        let bytes = c2.to_bytes();
        assert!(VaultContainer::open(&bytes, "新口令").is_err());
        assert_eq!(
            VaultContainer::open(&bytes, "Final!Pass1")
                .unwrap()
                .vault
                .name,
            "测试密码库"
        );
        assert_eq!(c2.to_bytes()[0..4], *b"SPV1");
    }

    #[test]
    fn password_correct_check() {
        let mut c = VaultContainer::create(sample_vault(), "pw123");
        let _ = c.to_bytes();
        assert!(c.password_correct("pw123"));
        assert!(!c.password_correct("nope"));
    }

    #[test]
    fn compressed_payload_is_much_smaller() {
        let mut vault = Vault {
            name: "大库".to_string(),
            ..Vault::default()
        };
        for i in 0..300 {
            let mut item = VaultItem {
                id: format!("item-{i}"),
                title: format!("站点 {i}"),
                ..VaultItem::default()
            };
            item.fields = vec![Field {
                label: "密码".to_string(),
                value: "0123456789abcdef".to_string(),
                r#type: FieldType::Password,
                sensitive: true,
                ..Field::default()
            }];
            vault.items.push(item);
        }
        let mut c = VaultContainer::create(vault, "pw");
        let bytes = c.to_bytes();
        let json_len = serde_json::to_vec(&c.vault).unwrap().len();
        assert!(bytes.len() * 2 < json_len);
        let opened = VaultContainer::open(&bytes, "pw").unwrap();
        assert_eq!(opened.vault.items.len(), 300);
    }

    #[test]
    fn save_to_writes_and_reopens() {
        let dir = std::env::temp_dir().join(format!("sp-container-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("v.spv");
        let mut c = VaultContainer::create(sample_vault(), "pw");
        c.save_to(&path).unwrap();
        let bytes = std::fs::read(&path).unwrap();
        assert_eq!(&bytes[0..4], b"SPV1");
        let c2 = VaultContainer::open(&bytes, "pw").unwrap();
        assert_eq!(c2.vault.name, "测试密码库");
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn payload_aad_binds_all_header_fields() {
        let salt = vec![1u8; 16];
        let wrapped = vec![2u8; 60];
        let a = payload_aad(&salt, &wrapped, 100);
        let mut b = payload_aad(&salt, &wrapped, 100);
        assert_eq!(a, b);
        b = payload_aad(&salt, &wrapped, 101);
        assert_ne!(a, b);
        b = payload_aad(&[3u8; 16], &wrapped, 100);
        assert_ne!(a, b);
        b = payload_aad(&salt, &[4u8; 60], 100);
        assert_ne!(a, b);
        assert_eq!(a.len(), 24 + 4 + 16 + 4 + 60 + 4);
        let _unused = TAG_BYTES;
    }
}
