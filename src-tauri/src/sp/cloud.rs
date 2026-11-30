//! 对齐 Android CloudManifest.kt：云端密码库清单 + 库名 → ASCII 键。
//!
//! 云端文件名必须是纯 ASCII（有些网盘对中文文件名支持很差），所以文件名里不放库名；
//! 清单把「传输用的 key」映射回「人看的名字」，同时带更新时间和大小，供恢复时选择。

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct CloudVaultEntry {
    pub key: String,
    pub name: String,
    pub updated_at: i64,
    pub size: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct CloudManifest {
    pub vaults: Vec<CloudVaultEntry>,
}

impl CloudManifest {
    /// 同名键覆盖，新键追加（对齐 Kotlin upsert）。
    pub fn upsert(&mut self, key: &str, name: &str, updated_at: i64, size: i64) {
        let entry = CloudVaultEntry {
            key: key.to_string(),
            name: name.to_string(),
            updated_at,
            size,
        };
        match self.vaults.iter().position(|e| e.key == key) {
            Some(index) => self.vaults[index] = entry,
            None => self.vaults.push(entry),
        }
    }

    /// 移除指定条目（用于云端密码库删除 / 改名后清理原键）。
    pub fn remove(&mut self, key: &str) {
        self.vaults.retain(|e| e.key != key);
    }

    /// 空/坏 JSON 一律回落到空清单（清单只服务「从云端恢复」的选择列表）。
    /// 服务端下发的 key 必须过白名单，否则后续拿它拼远端路径会越权读/删。
    /// 同一个 key 出现多次时保留最后一条，避免恢复列表里出现重复库。
    pub fn parse(text: Option<&str>) -> Self {
        let mut parsed: CloudManifest = match text {
            Some(t) if !t.trim().is_empty() => serde_json::from_str(t).unwrap_or_default(),
            _ => return CloudManifest::default(),
        };
        parsed.vaults.retain(|entry| is_valid_cloud_key(&entry.key));
        let mut seen = std::collections::HashSet::new();
        parsed.vaults.reverse();
        parsed.vaults.retain(|entry| seen.insert(entry.key.clone()));
        parsed.vaults.reverse();
        parsed
    }

    pub fn to_json(&self) -> String {
        serde_json::to_string(self).unwrap_or_else(|_| "{\"vaults\":[]}".to_string())
    }
}

/// 密码库内容密钥 → 稳定 ASCII 键：**只由内容密钥决定，改名不变**。
/// contentKey 是建库时随机生成的 32 字节（Base64），跨设备拷贝、跨改名都保持不变，
/// 因此它就是"这个密码库"的身份。键形如 `k` + 前 8 字节的 16 位小写 hex。
/// 内容密钥不是合法 32 字节 Base64 时返回 None，不再按库名或哈希兜底。
pub fn key_for_content(content_key: &str) -> Option<String> {
    use base64::Engine as _;
    let trimmed = content_key.trim();
    if trimmed.is_empty() {
        return None;
    }
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(trimmed)
        .ok()
        .or_else(|| {
            base64::engine::general_purpose::STANDARD_NO_PAD
                .decode(trimmed)
                .ok()
        })?;
    if bytes.len() != 32 {
        return None;
    }
    let mut key = String::with_capacity(17);
    key.push('k');
    for byte in bytes.iter().take(8) {
        key.push_str(&format!("{byte:02x}"));
    }
    Some(key)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn content_key_is_name_independent() {
        use base64::Engine as _;
        let ck = base64::engine::general_purpose::STANDARD.encode([7u8; 32]);
        let key = key_for_content(&ck).expect("有内容密钥就有稳定键");
        assert!(key.starts_with('k'));
        // `k` + 前 8 字节 hex（与手机端 keyForContent 一致，17 字符，文件名短）
        assert_eq!(key.len(), 1 + 16);
        assert_eq!(key, "k0707070707070707");
        // 同一个内容密钥 → 永远同一个键（与库名无关，改名不影响）
        assert_eq!(key_for_content(&ck), Some(key.clone()));
        // 空值、非法 Base64、长度不是 32 字节都拒绝，不再做任何兜底
        assert!(key_for_content("").is_none());
        assert!(key_for_content("   ").is_none());
        assert!(key_for_content("不是一个 base64!!").is_none());
        let short = base64::engine::general_purpose::STANDARD.encode([1u8; 8]);
        assert!(key_for_content(&short).is_none());
    }

    #[test]
    fn manifest_roundtrip_and_upsert() {
        let mut manifest = CloudManifest::default();
        manifest.upsert("v0000000000000001", "我的密码库", 1_700_000_000_000, 4_261);
        manifest.upsert("v0000000000000002", "工作库", 1_700_000_100_000, 440);
        manifest.upsert("v0000000000000001", "我的密码库", 1_700_000_200_000, 4_300);
        assert_eq!(manifest.vaults.len(), 2);
        let text = manifest.to_json();
        let parsed = CloudManifest::parse(Some(&text));
        assert_eq!(parsed, manifest);
        assert_eq!(parsed.vaults[0].size, 4_300);
        // 坏 JSON → 空清单
        assert!(CloudManifest::parse(Some("oops")).vaults.is_empty());
        assert!(CloudManifest::parse(None).vaults.is_empty());
    }
}

/// 合法的云端键：`v` / `k` 前缀 + 恰好 16 位 hex（大小写均可）。
/// 其它任何形态都拒绝；服务端清单里的 key 不可信，
/// 必须过这一关才能拼进远端路径。
pub fn is_valid_cloud_key(key: &str) -> bool {
    let Some(prefix) = key.as_bytes().first() else {
        return false;
    };
    if (*prefix != b'v' && *prefix != b'k') || key.len() != 17 {
        return false;
    }
    key[1..].bytes().all(|b| b.is_ascii_hexdigit())
}

#[cfg(test)]
mod key_tests {
    use super::*;

    #[test]
    fn cloud_key_whitelist() {
        assert!(is_valid_cloud_key("v0123456789abcdef"));
        assert!(is_valid_cloud_key("k0123456789abcdef"));
        assert!(is_valid_cloud_key("v0123456789ABCDEF")); // hex 大小写均可
        assert!(is_valid_cloud_key("k0123456789AbCdEf"));
        // 长度不对、非 hex、路径片段一律拒绝
        assert!(!is_valid_cloud_key(&format!("k{}", "a".repeat(64))));
        assert!(!is_valid_cloud_key(""));
        assert!(!is_valid_cloud_key("../../secret"));
        assert!(!is_valid_cloud_key("v../.."));
        assert!(!is_valid_cloud_key("kZZZZZZZZZZZZZZZZ"));
    }

    #[test]
    fn manifest_parse_drops_invalid_keys() {
        let json = r#"{"vaults":[{"key":"v0123456789abcdef","name":"ok"},{"key":"../../evil","name":"bad"}]}"#;
        let m = CloudManifest::parse(Some(json));
        assert_eq!(m.vaults.len(), 1);
        // 非法长键与空键同样被丢弃
        let bad_key_json = format!(
            r#"{{"vaults":[{{"key":"k{}","name":"bad"}},{{"key":"","name":"empty"}}]}}"#,
            "a".repeat(64)
        );
        assert!(CloudManifest::parse(Some(&bad_key_json)).vaults.is_empty());
        assert_eq!(m.vaults[0].key, "v0123456789abcdef");
    }
}
