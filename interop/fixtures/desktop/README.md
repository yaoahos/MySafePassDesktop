# 跨端互操作样本

用于验证两端对**当前容器格式**的读写一致：magic `SPV1`、version = 1、KDF = Argon2id（64 MiB / t=3 / p=1），payload 为 gzip(JSON) 后 AES-256-GCM，完整文件头作为 AAD。

两个方向各有样本，互不重叠：

| 方向 | 位置 | 由谁生成 | 由谁读取 |
|---|---|---|---|
| Kotlin → Rust | `../android/known1.spv`、`../android/known2.spv` | `Desktop/interop` 的 `Fixtures.kt gen` | 桌面端 `read_fixture` 示例 |
| Rust → Kotlin | `Android/core/src/test/resources/interop/known1.spv`、`known2.spv` | 桌面端 `gen_v1_fixture` 示例 | 安卓端 `VaultContainerTest` |

两端用的是同一组库内容与口令，所以交叉验证时可以直接比对明文 JSON：

| 样本 | 内容 | 口令文件 |
|---|---|---|
| `known1` | 5 个条目（含归档 / 回收站）、2 个标签、1 条墓碑、中文与 emoji 文本 | `known1.password.txt`（`测试密码123!🚀`） |
| `known2` | 单条目（Kotlin 侧为空库） | `known2.password.txt` |

## 重新生成

Kotlin 侧样本（同时供 Rust 读取）：

```powershell
cd Desktop\interop
gradle run --args="gen fixtures/android"
```

Rust 侧样本（写入 Android 测试资源）：

```powershell
cd Desktop\src-tauri
cargo run --example gen_v1_fixture -- ..\..\Android\core\src\test\resources\interop
```

## 校验

```powershell
cd Desktop\src-tauri
cargo run --example read_fixture -- `
  ..\interop\fixtures\android\known1.spv `
  ..\interop\fixtures\android\known1.password.txt `
  $env:TEMP\v1open.json
# v1open.json 应与 known1.vault.json 内容一致（桌面端已用 SHA-256 比对通过）
```

反向（Rust 重写后交回 Android）：

```powershell
cargo run --example rewrite_fixture -- `
  ..\interop\fixtures\android\known1.spv `
  ..\interop\fixtures\android\known1.password.txt `
  $env:TEMP\known1.rust.spv
# 输出文件是临时产物，不要回写到 fixtures 目录
```
