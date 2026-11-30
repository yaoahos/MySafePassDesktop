# MySafePass core 规范（byte-level）

> 本文档逐字节描述 MySafePass 的密码库容器、明文模型、存储布局、云端布局与同步算法，
> 供**两端实现**（桌面 Rust `src-tauri/src/sp/`、Android `core/`）与第三方审阅对照。
>
> 唯一目标是 **字节兼容**：桌面端与 Android 端可以互读同一份 `.spv`、共用同一个
> WebDAV 目录、对同一份数据算出同一个内容指纹。
>
> 容器当前格式为 **v1**，KDF 为 Argon2id。`version` 与 `kdf_id` 都是头部里的显式字段，
> 读写时按声明值分派：当前实现识别 v1，遇到尚未实现的版本会明确报「不支持的数据库版本」。
>
> 所有常量都标注了出处；以源码为准，本文若与源码冲突，源码优先。

| 端 | 目录 | 语言 |
|---|---|---|
| 桌面 | `Desktop/src-tauri/src/sp/` | Rust |
| 移动 | `Android/core/src/main/kotlin/com/yaoahos/mysafepass/core/` | Kotlin / JVM |

---

## 1. 加密原语

### 1.1 密钥派生（KDF）

| 项 | 值 | Kotlin | Rust |
|---|---|---|---|
| 算法 | Argon2id, v1.3（`0x13`） | `Argon2Parameters.ARGON2_id` + `ARGON2_VERSION_13` | `Algorithm::Argon2id` / `Version::V0x13` |
| m_cost | **65 536 KiB（64 MiB）** | `Crypto.ARGON2_M_COST_KIB` | `crypto::ARGON2_M_COST_KIB` |
| t_cost | **3** | `Crypto.ARGON2_T_COST` | `ARGON2_T_COST` |
| p_cost | **1** | `Crypto.ARGON2_P_COST` | `ARGON2_P_COST` |
| 输出 | 32 字节 | `KEY_BITS / 8` | `KEY_BYTES` |
| 口令编码 | UTF-8 字节，无结尾 NUL | `String(password).toByteArray(UTF_8)` | `password.as_bytes()` |
| 实现 | BouncyCastle `Argon2BytesGenerator` | — | RustCrypto `argon2` |

- 参数是**格式的一部分**：读写时都必须逐项等于上表，文件头写了别的值直接拒绝
  （防止「弱参数降级」——把 m_cost 改小再重算 KEK）。
- 内存硬设计让 GPU 只能并行少量实例，单卡口令猜测速度比同耗时 CPU 派生方案低两个数量级。
- 移动端 `deriveKeyArgon2id` 还要求 `mCostKib ∈ [8, 131 072]`，超限抛 `Argon2 内存参数异常`；
  桌面端对应 `ARGON2_MAX_M_COST_KIB`。这是给测试传参用的护栏，正常路径恒为固定值。

**共享向量**（两端各有断言，任一端改常量都会红）：

- 口令 `MySafePass-Test`、salt `00..0f`、当前参数 → `08A58108D6C59292ABEEF3B2B6EB5E04144DBC19E54311B618B057AF423809B3`
- 中文口令 `测试密码123!🚀`、同上参数 → `684F8733…B33C8948`（完整值见两端测试）

### 1.2 AES-GCM

- `AES/GCM/NoPadding`，密钥 32 字节（AES-256），IV 12 字节**每次加密新生成**，tag 128 位。
- 输出布局恒为 `IV(12) || ciphertext || tag(16)`；解密要求 `len >= 28`，否则「密文长度无效」。
- 两处用途各有独立 AAD，见 1.4。

### 1.3 两层密钥（KEK / DEK）

- 主密码只派生 **KEK**；真正加密库内容的是建库时随机生成的 **DEK**（32 字节）。
- `wrap(DEK) = AES-GCM(KEK, DEK, aad = KDF 头)` → `12 + 32 + 16 = 60 字节`，长度恒定。
- `unwrap` 后要求明文恰好 32 字节，否则「数据密钥长度无效」。
- 改主密码 = 换 salt + 重派生 KEK + 重新包裹同一个 DEK：**payload 密文逐字节不变**，
  云端文件因此不会因为改密码而整包重传。

### 1.4 AAD 绑定（安全核心）

| 用途 | AAD | 长度 |
|---|---|---|
| DEK 包裹 | KDF 头 = `magic(4) \| version(4) \| kdf_id(4) \| m_cost(4) \| t_cost(4) \| p_cost(4)` | 24 |
| payload | **完整文件头** = KDF 头 + `salt_len(4) \| salt \| wrapped_len(4) \| wrapped_dek \| payload_len(4)` | 24+4+16+4+60+4 = 112 |

两个 AAD 都是**从文件里读出来的原始字节**参与计算，不是重新拼常量。效果：

- 换 salt、换 wrapped_dek、改长度声明、改 KDF 参数 → payload 解不开；
- 换 KDF 头 → DEK 解不开；
- 尾部追加任意字节 → 直接「文件尾部有多余数据」；
- 不存在「只改头不改密文」的可乘之机。

### 1.5 编码工具

- **Base64**：标准字母表、带 `=` padding、非 URL-safe。只用于 `Vault.contentKey`。
  读取时容忍缺失 padding（便于人工比对），写出恒带 padding。
- **Hex**：大写、两位补零、无分隔符。用于 HIBP 查询与内容指纹。
  例外：云端键用小写 hex（见 5.2）。
- **SHA-1**：唯一用途是 HIBP k-匿名查询，不参与任何文件格式。
- **随机源**：JVM `SecureRandom` / Rust `OsRng`，用于 salt、DEK、IV、contentKey。
- **清零**：Rust 侧 KEK 用后 `wipe()`；JVM 侧只清 `PBEKeySpec` 副本，`ByteArray` 依赖 GC
  （JVM 无法保证），属实现差异，不影响字节兼容。

### 1.6 contentKey

- `Vault.contentKey` = **Base64 的 32 字节随机密钥**，明文存放在库 JSON 里（外层已被 DEK 加密）。
- 建库/首次保存时惰性生成；之后**永不改变**——改主密码不改它，导入/恢复也原样保留。
- 它是「这个密码库」的身份：云端文件名由它派生（5.2），同步时用它判断两端是否同源。
- 因此**改名不会换云端文件**，而两个不同来源的同名库也不会撞到同一个文件。

---

## 2. 容器格式（`.spv`）

### 2.1 字节布局

全部整数为大端 int32（Kotlin `DataOutputStream` / Rust `to_be_bytes`）。

| 偏移 | 字段 | 大小 | 约束 |
|---|---|---|---|
| 0 | `magic` | 4 | ASCII `SPV1` |
| 4 | `version` | 4 | 必须 = `1` |
| 8 | `kdf_id` | 4 | 必须 = `2`（Argon2id） |
| 12 | `m_cost` | 4 | 必须 = `65536` |
| 16 | `t_cost` | 4 | 必须 = `3` |
| 20 | `p_cost` | 4 | 必须 = `1` |
| 24 | `salt_len` | 4 | 必须 = `16` |
| 28 | `salt` | 16 | 随机 |
| 44 | `wrapped_len` | 4 | 必须 = `60` |
| 48 | `wrapped_dek` | 60 | `IV(12)\|\|GCM(DEK)\|\|tag(16)` |
| 108 | `payload_len` | 4 | `28 ≤ n ≤ 64 MiB` |
| 112 | `payload` | n | `IV(12)\|\|GCM(gzip(JSON))\|\|tag(16)` |

头部固定 **112 字节**，之后紧跟密文，**不允许任何尾部剩余字节**。

### 2.2 长度校验（防伪造头撑爆内存）

读每个长度字段时按顺序做三件事，任一失败即报格式错误：

1. 与规范值比较（salt 必须 16、wrapped 必须 60、payload ≥ 28）；
2. `size <= 剩余可读字节数`；
3. 通过后才分配数组。

payload 上限 64 MiB（`MAX_PAYLOAD_BYTES`），解压后的 JSON 上限 256 MiB
（`MAX_PLAINTEXT_BYTES`，防 gzip 炸弹），超出报「数据库内容解压后过大」。

### 2.3 明文载荷

- payload 明文 = `gzip(JSON)`，JSON 是 `Vault` 对象（UTF-8、无 BOM），序列化配置见第 3 节。
- gzip 是自描述格式，压缩级别（两端都用 6）不影响互读，但两端都必须「先解压再解析」。
- 实测 300 条目的库可压到原 JSON 的一半以下；条目越多压缩比越高。

### 2.4 读写行为

- **每次 `toBytes()` / `saveTo()` 都用 DEK 重新加密，且 IV 全新随机**：同一内容两次保存
  字节不同。互操作测试必须**解密后比较**，不能直接比文件字节。
- 保存走原子写（临时文件 → 落盘 → 改名，见 4.2）。
- 新建库：随机 salt + 随机 DEK + `contentKey` 惰性生成。
- 改主密码：新 salt + 新 KEK + 重新包裹原 DEK，payload 原样复用。

### 2.5 错误映射（两端文案一致）

| 情况 | 错误 |
|---|---|
| magic 不是 `SPV1` | 「无法读取数据库文件：不是有效的保险库文件」 |
| `version` 不受支持 | 「无法读取数据库文件：不支持的数据库版本：N」 |
| `kdf_id != 2` | 「无法读取数据库文件：不支持的密钥派生算法：N」 |
| m/t/p 与固定值不符 | 「…Argon2 内存参数 / 迭代次数 / 并行度 与当前格式不一致」 |
| salt / wrapped 长度非规范 | 「…salt 长度异常 / 密钥包裹 长度异常」 |
| payload 越界 | 「…密文 长度异常」 |
| 尾部有多余数据 | 「…文件尾部有多余数据」 |
| DEK 解包失败 | 「主密码错误，或数据库文件已损坏」 |
| payload 解密失败 | 同上（无法区分错密码与损坏，这是有意的） |
| gzip 解压失败 / 超限 | 「数据库内容解压失败：…」/「数据库内容解压后过大」 |
| JSON 解析失败 | 「数据库内容无法解析：…」 |

---

## 3. 明文模型与序列化

### 3.1 序列化配置

两端共用同一套约定，缺一不可（任一处不同都会让明文 JSON 的 SHA-256 变化）：

- 字段名 = 属性名（camelCase），枚举值是**大写变体名**（`ACTIVE` / `PASSWORD` / `MULTILINE` …）。
- **所有字段始终写出**，包括 `deletedAt: null`、空数组 `[]`、默认值。
  例外（`@EncodeDefault(NEVER)`，空值不写）：`Field.history`、`Field.fileName`、
  `Field.fileMime`、`Vault.cloudKey`。
- 解析时**忽略未知字段**、缺字段用默认值；`Field.sensitive` 的默认值依赖 `type`
  （`PASSWORD` / `SECRET` → true），故两端都手写该字段的反序列化。
- JSON 紧凑输出：无缩进、无多余空格。`core/src/test/.../FileFieldTest.kt` 的
  `golden fixture re-serializes byte identical` 会把 `known1.vault.json` 重序列化后逐字节比对，
  是这条约定的守门测试。
- 时间戳统一为毫秒级 Unix 时间（`Long` / `i64`）。

### 3.2 结构

```text
Vault
├── schema: Int = 1
├── id: String                 库 id（导入会重新分配，不参与同源判定）
├── name: String
├── items: [VaultItem]
│   ├── id, templateId, title
│   ├── fields: [Field]        id, label, value, type, sensitive, history[]
│   │                          + 文件字段专用 fileName / fileMime
│   ├── notes, notesLabel, notesType, notesPosition
│   ├── url, labelIds[], favorite
│   ├── status: ACTIVE | ARCHIVED | TRASHED
│   ├── createdAt, updatedAt, deletedAt?
│   └── iconKey, iconData
├── labels: [Label]            id, name, color(ARGB Int), sortOrder
├── createdAt, updatedAt
├── revision: Long
├── lastSyncedAt: Long
├── deviceId: String
├── contentKey: String         Base64(32B)，见 1.6
├── cloudKey: String           空值不写；仅用于本机记录云端键
└── tombstones: [Tombstone]    id, deletedAt（默认保留 90 天）
```

`FieldType`：`TEXT`、`PASSWORD`、`SECRET`、`TOTP`、`URL`、`EMAIL`、`PHONE`、`MULTILINE`、`FILE`。

**没有条目级附件**：模型里不存在 `attachments` 字段，JSON 里出现该键会被当作
未知字段忽略。单文件数据只用 `FILE` 字段（`value` 存 Base64，≤ 50 KB，元数据在
`fileName` / `fileMime`），随库一起加密与同步。

### 3.3 墓碑（删除不复活）

- 删除条目写入 `Tombstone{id, deletedAt}`，`TOMBSTONE_TTL_MS = 90 天`。
- 合并时墓碑取并集、保留更晚的删除时间；「删除后又有更新」的条目才撤销墓碑。
- 过期墓碑会被两端各自的 `dropExpiredTombstones` 抹掉，**且内容指纹基于归一化结果计算**，
  否则一个早已过期的墓碑就会让每次同步都判成「本地有改动」并整库重传。

---

## 4. 本地存储

### 4.1 目录

```text
<dataRoot>/
├── vaults/
│   ├── <vaultId>.spv     密码库容器（id 由建库时随机生成）
│   └── index.json        库索引：vaults[] = { id, name, fileName, createdAt,
│                          lastOpenedAt, lastSyncedAt, cloudKey }
├── backups/              本地备份
├── window.json           窗口位置与尺寸（仅桌面）
└── settings.json         设置（敏感字段为 DPAPI 密文，仅桌面）
```

- `index.json` 只记录「有哪些库」，不含任何密文；库列表读不出来时按空列表处理，不写回。
- 同名库允许并存：判定「是不是同一个库」看 `cloudKey`（= 内容密钥派生），不看名字。

### 4.2 原子写

所有 `.spv`、`index.json`、备份都走同一套：写同目录临时文件 → 写入并 flush →
`rename` 覆盖目标。中途断电只会留下临时文件，不会出现半截的库。

### 4.3 备份

- 备份 = **原始复制** `.spv` 字节（不重新加密），命名 `<库名安全化>-<yyyyMMdd-HHmmss>.spv`。
- 写完回读校验字节，校验通过才改名落盘，失败删除临时文件并报错。
- 恢复 = 选中 `.spv` + 输入该文件主密码 → 分配新库 id、新 DEK，`contentKey` 原样保留。

---

## 5. 云端布局与同步

### 5.1 目录

```text
<remoteDir>/
├── MySafePass-index.json        清单
└── MySafePass-<key>.spv         每个密码库一个文件
```

文件名必须纯 ASCII（部分网盘对中文文件名支持很差），所以文件名里不放库名，
名字与时间的映射放在清单里。

### 5.2 云端键

```text
key = 'k' + hex(内容密钥前 8 字节)      // 17 字符，小写 hex
```

- **只由内容密钥决定**，与库名无关 → 改名不换文件、不会在云端留下副本。
- 内容密钥不是合法 32 字节 Base64 时**直接报错**（「当前密码库缺少有效内容密钥，无法同步」），
  不再按库名或哈希兜底——兜底才会让两个不同的库撞到同一个文件名。
- 桌面端与移动端用同一个算法，因此两端对同一个库算出同一个键。

### 5.3 清单

```json
{ "vaults": [ { "key": "k1a2b3c4d5e6f7a8", "name": "我的密码库",
                "updatedAt": 1700000000000, "size": 4261 } ] }
```

- 解析规则：坏 JSON → 空清单；同一个 `key` 出现多次时**保留最后一条**（后写者胜）。
- key 白名单：`v` + 16 位 hex，或 `k` + 16 位 hex；其它形态整条丢弃。
- 写入采用**条件写**：`PUT` 带 `If-Match: <当前 ETag>`，避免两个设备同时同步时
  后写者覆盖先写者刚登记的库。
- 遇到 `412 Precondition Failed` 说明清单刚被别人改过：重取 ETag 再写，最多 3 轮
  （间隔 150 / 300 ms），仍失败才报「云端清单写入冲突，请稍后重试」。
- 上传后登记清单失败不影响同步结果，置 `manifestDirty`，下次同步先补登记。

### 5.4 同步流程

前置：`contentKey` → 云端键；无有效键直接报错。

1. **补登记**：上次 `manifestDirty` → 先重写清单。
2. **快速判等（HEAD）**：缓存里有版本指纹（ETag，缺失时退 `Last-Modified + Content-Length`）
   且与云端一致：
   - 本地也没改（`updatedAt <= lastSyncedAt`）→ 「已是最新状态」，0 字节正文；
   - 本地改了但归一化内容指纹等于缓存值 → 「内容未变化，已跳过上传」；
   - 否则跳过下载直接上传。
3. **完整流程**：GET 云端文件（限额读取）→ 四个分支：
   - 云端无、本地有 → 上传；
   - 云端有、本地无（`lastSyncedAt == 0`）→ 下载；
   - 两边都有 → 解密后按策略处理（默认 `MERGE`）；
   - 云端文件消失但本地曾同步过 → 读清单判断是「别人同名库」还是「云端已删除」，
     后者返回 `REMOTE_DELETED`，由调用方决定删本地还是恢复云端。
4. **内容指纹**：`SHA-256(归一化 JSON)`，归一化 = 清空 `id`、`deviceId`、`revision`、
   `updatedAt`、`lastSyncedAt` + 丢弃过期墓碑。只有指纹不同才整包上传。

### 5.5 合并（`merge(local, remote, lastSyncedAt)`）

纯函数，两端算法一致：

- 条目按 `id` 求并集；两侧都存在时比较 `updatedAt`，较新者胜。
- `updatedAt` 相同但内容不同（`sameContent` 比较 title/fields/notes/url/labelIds/favorite 等
  6 项）→ 判定冲突，保留本地版本并另存一份「冲突副本」，`conflicts` 计数 +1。
- 墓碑取并集；条目若在删除之后又被修改（`updatedAt > deletedAt`），撤销墓碑。
- 永久删除的条目不会被另一端的旧副本复活。
- 标签按 id 求并集，同名不同 id 各自保留（合并不做重命名）。
- 合并结果 `updatedAt` 推到 `now`，`lastSyncedAt` 也更新。

### 5.6 网络限额与隐私

| 响应 | 上限 | 超限表现 |
|---|---|---|
| 单个库文件 | 64 MiB | 「云端响应过大，已取消下载」 |
| 清单 | 2 MiB | 同上 |
| 目录列举（PROPFIND） | 2 MiB | 同上 |
| HIBP range | 1–2 MiB | 查询失败，不落任何明文 |
| GitHub Release JSON | 4 MiB | 更新检查失败 |

- 全部**流式读取**：先看 `Content-Length`，再边读边计数，超限立刻断开，不先整包进内存。
- 错误信息只保留状态码与自制文案，**不回显服务端 body 与 `Location`**（可能含反射内容）。
- Basic 凭据只发给 `baseUrl` 的主机；跨源重定向由 HTTP 客户端剥离 `Authorization`。
- 明文 HTTP 需要用户显式确认（`allowInsecureHttp`），因为 Basic 凭据等同明文。
- UA：桌面 `MySafePass-Desktop/1.0`、移动 `MySafePass-Android/1.0`。

---

## 6. 安全分析、生成器与泄露查询

- **安全中心**四类统计：已泄露（HIBP）、弱密码（强度评分）、重复使用（同值出现 ≥2 次）、
  长期未更新（> 180 天）。统计只在解锁期间在内存中做，不落盘。
- **HIBP**：SHA-1(密码) → 只发送前 5 位 hex，本地比对返回列表的剩余后缀；
  网络与解析失败都只降级为「未检查」，不会把密码写进日志。
- **密码生成器**：随机密码（可指定字符集、排除易混淆字符）与口令短语
  （词数、分隔符、首字母大写、是否加数字）。随机源同 1.5。
- **强度**：长度 + 字符类别 + 常见弱口令/重复片段/(键盘)序列的扣分模型；两端评分口径一致。

---

## 7. 导入导出

| 格式 | 说明 |
|---|---|
| CSV（Bitwarden 兼容列） | 导入/导出；秘密字段类型会保留 |
| XML（通用结构） | 导入/导出，含标签颜色与排序 |
| JSON（明文模型） | 导入/导出，字段最完整 |
| `.spv` | 加密备份，原样复制字节 |

导入一律走「解析 → 补默认值 → 分配新 id（库/条目去重）→ 落盘」；不认识的字段丢弃但不报错。
导出明文前必须显式确认风险；导出加密备份不需要。

---

## 8. 移植与改动注意事项

1. **改常量前先对齐另一端**：`ARGON2_*`、`IV_BYTES`、`TAG_BYTES`、`KEY_BYTES`、`SALT_BYTES`
   任何一处不同都会导致跨端读不了，向量测试会红。
2. **不要给文件头加字段**：它已经是 payload 的 AAD，加字段等于换格式；
   要扩展就放在加密的 JSON 里（那里天然可扩展、两端都忽略未知字段）。
3. **不要为不存在的旧格式写兼容分支**：当前格式是 v1，凭空猜测未知格式只会扩大攻击面；
   真要升级格式，应新增明确的版本分支，而不是靠启发式复原。
4. **AAD 必须来自文件原始字节**，不要「先解析成结构体再重新序列化」，
   否则长度字段的字节序/补零差异会让校验悄悄失效。
5. **长度校验三步顺序不能乱**：先规范值、再剩余长度、最后分配。
6. **内容指纹的归一化字段集必须两端一致**，否则会互相判「对方有改动」，无限整包互传。
7. **云端键不接受兜底**：拿不到有效内容密钥就报错，让用户重建库，而不是发明一个键。

---

## 9. 互操作测试

| 用例 | 位置 | 证明什么 |
|---|---|---|
| 容器往返 + 头部断言 | `container.rs` / `VaultContainerTest.kt` | magic/version/KDF/长度 逐字节正确 |
| 非规范长度被拒 | 两端 | salt 8、wrapped 59、payload 27 都进不来 |
| 头部与密文绑定 | 两端 | 改任一头部字节 → 解密失败 |
| 尾部多余字节被拒 | 两端 | 不允许拼接数据 |
| 口令错误 / 密文篡改 | 两端 | 统一映射为「主密码错误，或数据库文件已损坏」 |
| Argon2id 向量 | 两端 + Python `argon2-cffi` | 三方一致，口令 UTF-8 编码无歧义 |
| Kotlin → Rust | `Desktop/interop`（`Fixtures.kt gen` → `read_fixture`） | Rust 能解手机端写出的 `.spv`，明文 JSON SHA-256 一致 |
| Rust → Kotlin | `gen_v1_fixture` → `VaultContainerTest` | 手机端能解桌面端写出的 `.spv` |
| 明文重序列化逐字节一致 | `FileFieldTest` | 第 3.1 节序列化约定被守住 |
| 双设备同步 / 冲突 / 同名库 | `sync.rs` 与 `SyncEngineTest` | 清单条件写、墓碑、合并规则 |

夹具生成与校验命令见 `Desktop/interop/fixtures/desktop/README.md`。
