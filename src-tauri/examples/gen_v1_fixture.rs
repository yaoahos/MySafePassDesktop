//! 一次性工具：生成当前 v1 容器的跨端 fixture，供 Android 侧读取验证。
//!
//! 用法：cargo run --example gen_v1_fixture -- <输出目录>
//! 产物（明文确定：条目、标签、时间戳、contentKey 全部固定；salt 与 DEK 每次随机，
//! 因此 .spv 的字节每次不同，但解出来的 vault JSON 恒定）：
//!   known1.spv / known1.password.txt / known1.vault.json   内容丰富库 + 中文 emoji 主密码
//!   known2.spv / known2.password.txt / known2.vault.json   单条目库 + 纯 ASCII 主密码
//!
//! 目录约定：Android/core/src/test/resources/interop 里放的就是这里生成的产物
//! （Kotlin 读 Rust）；反向由 Desktop/interop 的 Fixtures.kt 生成，Rust 读 Kotlin。

use mysafepass::sp::container::VaultContainer;
use mysafepass::sp::model::{Field, FieldType, ItemStatus, Label, Tombstone, Vault, VaultItem};

/// 中文 + emoji 主密码：验证口令按 UTF-8 编码进 Argon2id。
const RICH_PASSWORD: &str = "测试密码123!🚀";
/// 纯 ASCII 主密码：验证最短路径不受 locale 影响。
const SIMPLE_PASSWORD: &str = "cross-v1-Master1!";

/// 固定内容密钥（base64 of 0x00..=0x1F），让夹具明文 JSON 确定。
const FIXTURE_CONTENT_KEY: &str = "AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8=";

fn label(id: &str, name: &str, color: u32, sort_order: i32) -> Label {
    Label {
        id: id.to_string(),
        name: name.to_string(),
        color: color as i32,
        sort_order,
    }
}

fn field(id: &str, label: &str, value: &str, r#type: FieldType) -> Field {
    Field {
        id: id.to_string(),
        label: label.to_string(),
        value: value.to_string(),
        r#type,
        sensitive: matches!(r#type, FieldType::Password | FieldType::Secret),
        ..Field::default()
    }
}

fn item(id: &str, template: &str, title: &str, fields: Vec<Field>) -> VaultItem {
    VaultItem {
        id: id.to_string(),
        template_id: template.to_string(),
        title: title.to_string(),
        fields,
        ..VaultItem::default()
    }
}

/// 内容丰富的库：5 个条目（含归档/回收站）、2 个标签、1 条墓碑、中文与 emoji 文本。
fn rich_vault() -> Vault {
    let mut github = item(
        "item-0000-0000-0000-000000000001",
        "login",
        "GitHub",
        vec![
            field(
                "fld-0000-0000-0000-000000000001",
                "账号",
                "user@example.com",
                FieldType::Text,
            ),
            field(
                "fld-0000-0000-0000-000000000002",
                "密码",
                "P@ssw0rd!",
                FieldType::Password,
            ),
            field(
                "fld-0000-0000-0000-000000000003",
                "网址",
                "https://example.com",
                FieldType::Url,
            ),
        ],
    );
    github.url = "https://example.com".to_string();
    github.label_ids = vec!["lbl-0000-0000-0000-000000000002".to_string()];
    github.favorite = true;
    github.created_at = 1_700_000_000_000;
    github.updated_at = 1_700_000_100_000;
    github.icon_key = "key".to_string();

    let mut card = item(
        "item-0000-0000-0000-000000000002",
        "bank_card",
        "招商银行",
        vec![
            field(
                "fld-0000-0000-0000-000000000004",
                "卡号",
                "6222021234567890",
                FieldType::Text,
            ),
            field(
                "fld-0000-0000-0000-000000000005",
                "持卡人",
                "张三",
                FieldType::Text,
            ),
            field(
                "fld-0000-0000-0000-000000000006",
                "有效期",
                "12/30",
                FieldType::Text,
            ),
            field(
                "fld-0000-0000-0000-000000000007",
                "CVV",
                "123",
                FieldType::Password,
            ),
            field(
                "fld-0000-0000-0000-000000000008",
                "银行",
                "招商银行",
                FieldType::Text,
            ),
        ],
    );
    card.notes = "额度5万\n临时冻结电话 95555".to_string();
    card.notes_label = "卡片备注".to_string();
    card.notes_type = FieldType::Multiline;
    card.notes_position = 2;
    card.created_at = 1_700_000_200_000;
    card.updated_at = 1_700_000_300_000;

    let mut wifi = item(
        "item-0000-0000-0000-000000000003",
        "wifi",
        "MyWiFi-5G",
        vec![
            field(
                "fld-0000-0000-0000-000000000009",
                "网络名称",
                "MyWiFi-5G",
                FieldType::Text,
            ),
            field(
                "fld-0000-0000-0000-000000000010",
                "密码",
                "中文密码测试",
                FieldType::Password,
            ),
            field(
                "fld-0000-0000-0000-000000000011",
                "加密方式",
                "WPA2",
                FieldType::Text,
            ),
        ],
    );
    wifi.status = ItemStatus::Archived;
    wifi.created_at = 1_700_000_400_000;
    wifi.updated_at = 1_700_000_500_000;

    let mut note = item(
        "item-0000-0000-0000-000000000004",
        "note",
        "安全笔记",
        Vec::new(),
    );
    note.notes = "许可证：ABCD-1234-EFGH".to_string();
    note.status = ItemStatus::Trashed;
    note.created_at = 1_700_000_600_000;
    note.updated_at = 1_700_000_700_000;
    note.deleted_at = Some(1_700_000_700_000);

    let mut email = item(
        "item-0000-0000-0000-000000000005",
        "email",
        "我的邮箱",
        vec![
            field(
                "fld-0000-0000-0000-000000000012",
                "邮箱",
                "my@mail.com",
                FieldType::Email,
            ),
            field(
                "fld-0000-0000-0000-000000000013",
                "密码",
                "émoji🔐密码",
                FieldType::Password,
            ),
            field(
                "fld-0000-0000-0000-000000000014",
                "服务器",
                "imap.mail.com",
                FieldType::Text,
            ),
        ],
    );
    email.created_at = 1_700_000_800_000;
    email.updated_at = 1_700_000_900_000;
    email.icon_key = "letter".to_string();

    Vault {
        schema: 1,
        id: "vault-0000-0000-0000-000000000001".to_string(),
        name: "测试密码库🚀".to_string(),
        items: vec![github, card, wifi, note, email],
        labels: vec![
            label("lbl-0000-0000-0000-000000000001", "银行", 0xFF0F_766E, 0),
            label("lbl-0000-0000-0000-000000000002", "工作", 0xFFE9_1E63, 1),
        ],
        created_at: 1_690_000_000_000,
        updated_at: 1_700_001_000_000,
        revision: 42,
        last_synced_at: 1_700_000_950_000,
        device_id: "device-0000-0000-0000-000000000001".to_string(),
        content_key: FIXTURE_CONTENT_KEY.to_string(),
        cloud_key: String::new(),
        tombstones: vec![Tombstone {
            id: "item-0000-0000-0000-000000000009".to_string(),
            deleted_at: 1_700_000_990_000,
        }],
    }
}

/// 最小库：只放一个条目，方便人工核对。
fn simple_vault() -> Vault {
    let mut entry = item(
        "item-0000-0000-0000-000000000001",
        "login",
        "跨端条目",
        vec![
            field(
                "fld-0000-0000-0000-000000000001",
                "账号",
                "cross@example.com",
                FieldType::Text,
            ),
            field(
                "fld-0000-0000-0000-000000000002",
                "密码",
                "Pw-跨端-9f3a",
                FieldType::Password,
            ),
        ],
    );
    entry.created_at = 1_700_001_100_000;
    entry.updated_at = 1_700_001_200_000;

    Vault {
        schema: 1,
        id: "vault-0000-0000-0000-000000000002".to_string(),
        name: "跨端v1".to_string(),
        items: vec![entry],
        labels: Vec::new(),
        created_at: 1_700_001_100_000,
        updated_at: 1_700_001_200_000,
        revision: 0,
        last_synced_at: 0,
        device_id: "device-0000-0000-0000-000000000002".to_string(),
        content_key: FIXTURE_CONTENT_KEY.to_string(),
        cloud_key: String::new(),
        tombstones: Vec::new(),
    }
}

fn write_set(dir: &std::path::Path, stem: &str, vault: Vault, password: &str) {
    let mut container = VaultContainer::create(vault, password);
    let bytes = container.to_bytes();
    std::fs::write(dir.join(format!("{stem}.spv")), &bytes).unwrap();
    std::fs::write(dir.join(format!("{stem}.password.txt")), password).unwrap();
    // 必须写成紧凑 JSON：Android 侧 `golden fixture re-serializes byte identical` 会
    // 把这份明文重新序列化后逐字节比对，任何缩进或键序差异都会让测试失败。
    std::fs::write(
        dir.join(format!("{stem}.vault.json")),
        serde_json::to_vec(&container.vault).unwrap(),
    )
    .unwrap();
    println!(
        "{stem}: {} bytes, items={}",
        bytes.len(),
        container.vault.items.len()
    );
}

fn main() {
    let out = std::env::args()
        .nth(1)
        .expect("用法：cargo run --example gen_v1_fixture -- <输出目录>");
    let dir = std::path::Path::new(&out);
    std::fs::create_dir_all(dir).unwrap();

    write_set(dir, "known1", rich_vault(), RICH_PASSWORD);
    write_set(dir, "known2", simple_vault(), SIMPLE_PASSWORD);
    println!("done -> {}", dir.display());
}
