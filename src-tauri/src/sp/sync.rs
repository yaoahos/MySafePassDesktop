//! 对齐 Android SyncEngine.kt（224 行，多密码库云端布局）。
//!
//! 每个密码库一个云端文件：`<remoteDir>/MySafePass-<key>.spv`，key 由内容密钥派生
//! （CloudManifest.keyForContent）；清单固定为 `<remoteDir>/MySafePass-index.json`。
//! 只认 v1 容器与本项目的文件名/键：不读取其它文件名、键，也不认领别的库。
//! 上传顺带维护清单（失败不影响同步）。
//! 四个分支：无远端→上传；仅远端新→下载；仅本地新→上传；双新→冲突策略。

use crate::sp::webdav::WebDavError;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::sp::cloud::{key_for_content, CloudManifest};
use crate::sp::container::VaultContainer;
use crate::sp::crypto::to_hex;
use crate::sp::merger::{drop_expired_tombstones, merge};
use crate::sp::model::{now_ms, Vault};
use crate::sp::webdav::{RemoteStat, WebDavClient, WebDavConfig};

/// 云端版本的指纹：HEAD 拿到的 ETag / Last-Modified / Content-Length。
///
/// 用途：同步前先发一个 HEAD（约 200 字节），和上次同步记下的指纹比对，
/// 一致就说明云端没变，可以直接跳过整包 GET（大库省下数 MB 下载）。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct RemoteRev {
    pub etag: String,
    pub last_modified: i64,
    pub size: i64,
}

impl RemoteRev {
    pub fn from_stat(stat: &RemoteStat) -> Self {
        RemoteRev {
            etag: stat.etag.clone().unwrap_or_default(),
            last_modified: stat.last_modified as i64,
            size: stat.size,
        }
    }

    /// 服务器给了 ETag 就只认 ETag（坚果云、Nextcloud 都稳定返回）；
    /// 没给才退回 (Last-Modified, Content-Length) 组合。
    pub fn matches(&self, stat: &RemoteStat) -> bool {
        let etag = stat.etag.clone().unwrap_or_default();
        if !self.etag.is_empty() && !etag.is_empty() {
            return self.etag == etag;
        }
        self.last_modified == stat.last_modified as i64 && self.size == stat.size
    }
}

/// 每个密码库在本地记的同步状态（按云端键存放，改名不影响）。
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct SyncCacheEntry {
    /// 上次与云端一致时的版本指纹；`None` = 还没有可用指纹（下一次走完整流程）
    pub rev: Option<RemoteRev>,
    /// 上次成功同步时的内容指纹，用来抑制"内容没变却整包重传"
    pub content_hash: String,
    /// 云端清单里还没登记本库（上传时读不到清单，只能先传库文件）→ 下次同步补登记
    #[serde(default)]
    pub manifest_dirty: bool,
}

/// 同步意义上的内容指纹：抹掉每次同步都会变、但用户不可见的字段。
///
/// `last_synced_at` / `updated_at` / `device_id` / `revision` 变化不该算"内容变了"，
/// 否则每次同步都会重新上传一遍整个库（`merge()` 每轮都会把 `updated_at` 推到 now）。
pub fn content_hash(vault: &Vault) -> String {
    let mut copy = vault.clone();
    copy.last_synced_at = 0;
    copy.updated_at = 0;
    // 导入/恢复会给同一份数据分配新的库 id，两端 id 不同不代表内容不同；
    // 云端文件名由内容密钥派生，与 id 无关。
    copy.id = String::new();
    copy.device_id.clear();
    copy.revision = 0;
    match serde_json::to_vec(&copy) {
        Ok(bytes) => to_hex(&Sha256::digest(&bytes)),
        Err(_) => String::new(),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum SyncDirection {
    None,
    Uploaded,
    Downloaded,
    Merged,
    Conflict,
    /// 云端已删除该密码库（别处删除），调用方应删除本地库并回到解锁 / 初始界面
    RemoteDeleted,
    /// 云端已有同名但不同内容的密码库：本次不上传，调用方应提示用户改名后再同步
    NameConflict,
}

/// 上传结果：同名冲突时不上传，把云端那一端的库名回给调用方提示用户改名。
enum UploadOutcome {
    Uploaded,
    NameTaken(String),
}

fn name_conflict_result(local: VaultContainer, other_name: String) -> SyncResult {
    SyncResult {
        container: local,
        direction: SyncDirection::NameConflict,
        conflicts: 0,
        message: format!("云端已有同名密码库「{other_name}」，请改名后再同步"),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum ConflictStrategy {
    /// 保留本地并覆盖云端（仅"恢复到云端"这类显式操作使用）。
    KeepLocal,
    /// 双端合并，产生冲突副本。默认策略。
    Merge,
}

#[derive(Debug)]
pub struct SyncResult {
    /// 调用方必须持久化这个容器（下载/合并后可能是新实例）。
    pub container: VaultContainer,
    pub direction: SyncDirection,
    pub conflicts: i32,
    pub message: String,
}

/// 对齐 SyncException(message, cause)：cause 不进 message。
#[derive(Debug, thiserror::Error)]
#[error("{0}")]
pub struct SyncError(pub String);

fn dav_err(err: crate::sp::webdav::WebDavError) -> SyncError {
    SyncError(err.message)
}

pub struct SyncEngine {
    webdav: WebDavClient,
    config: WebDavConfig,
    /// 云端文件名里的 ASCII 键。**只由内容密钥（contentKey）决定**：
    /// 内容密钥是建库时随机生成的，跨设备拷贝、跨改名都不变 → 同一密码库永远同一个键。
    /// 没有合法内容密钥就无法同步（`SyncEngine::new` 直接报错），不存在按库名兜底的路径。
    remote_key: String,
    /// 上次同步缓存（版本指纹 + 内容指纹），同步成功后由调用方持久化。
    cache: SyncCacheEntry,
}

impl SyncEngine {
    /// 把本库登记进云端清单（条件写 + 冲突重试）。
    ///
    /// 每一轮重试都**重新读云端清单再 upsert**：412 的语义是「别的设备刚写过」，
    /// 拿进入循环前的旧快照重写，会把对方刚登记的库抹掉（文件还在，列表里却看不到）。
    /// 读清单失败时直接报错、不写，避免用空清单覆盖云端。
    async fn put_manifest_entry(
        &self,
        key: &str,
        name: &str,
        updated_at: i64,
        size: i64,
    ) -> Result<(), WebDavError> {
        let path = self.config.manifest_path();
        let mut last: Option<WebDavError> = None;
        for attempt in 0..3u32 {
            let mut manifest = match self.read_manifest_text().await {
                Ok(Some(bytes)) => {
                    CloudManifest::parse(Some(String::from_utf8_lossy(&bytes).as_ref()))
                }
                // 清单不存在：允许新建（只含本库这一条）。
                Ok(None) => CloudManifest::default(),
                // 读失败：绝不拿空清单覆盖云端。
                Err(e) => return Err(e),
            };
            manifest.upsert(key, name, updated_at, size);
            let etag = self
                .webdav
                .stat(&path)
                .await
                .ok()
                .flatten()
                .and_then(|s| s.etag);
            match self
                .webdav
                .put_if_match(&path, manifest.to_json().as_bytes(), etag.as_deref())
                .await
            {
                Ok(()) => return Ok(()),
                Err(e) => {
                    let conflict = e.status == Some(412);
                    last = Some(e);
                    if !conflict {
                        break;
                    }
                    if attempt == 2 {
                        // 三轮都撞 412：不是偶发抖动，是真的有人在并行写清单。
                        return Err(WebDavError {
                            message: "云端清单写入冲突（其它设备刚更新过），请稍后重试".to_string(),
                            status: Some(412),
                        });
                    }
                    tokio::time::sleep(std::time::Duration::from_millis(
                        150 * (attempt as u64 + 1),
                    ))
                    .await;
                }
            }
        }
        Err(last.unwrap_or_else(|| WebDavError {
            message: "云端清单写入失败，请稍后重试".to_string(),
            status: None,
        }))
    }
    pub fn new(
        webdav: WebDavClient,
        config: WebDavConfig,
        content_key: &str,
        cache: SyncCacheEntry,
    ) -> Result<Self, String> {
        let remote_key = key_for_content(content_key)
            .ok_or_else(|| "当前密码库缺少有效内容密钥，无法同步；请重新创建该库".to_string())?;
        Ok(SyncEngine {
            webdav,
            config,
            remote_key,
            cache,
        })
    }

    /// 同步结束后的缓存快照，调用方负责落盘。
    pub fn cache_entry(&self) -> SyncCacheEntry {
        self.cache.clone()
    }

    /// 云端清单只读当前名 MySafePass-index.json；读不到返回 None，绝不写空清单覆盖。
    async fn read_manifest_text(&self) -> Result<Option<Vec<u8>>, crate::sp::webdav::WebDavError> {
        self.webdav
            .get_limited(
                &self.config.manifest_path(),
                crate::sp::webdav::MAX_MANIFEST_BYTES,
            )
            .await
    }

    /// 强制用云端覆盖本地，无视时间戳（WebDAV 界面的"拉取云端数据"）。
    pub async fn pull_remote(
        &mut self,
        local: VaultContainer,
        password: &str,
    ) -> Result<SyncResult, SyncError> {
        let remote_path = self.config.remote_path(&self.remote_key);
        let remote_bytes = self
            .webdav
            .get(&remote_path)
            .await
            .map_err(dav_err)?
            .ok_or_else(|| {
                SyncError("云端没有找到这个密码库的文件，请确认已同步过或检查远程目录".to_string())
            })?;
        let remote = VaultContainer::open(&remote_bytes, password).map_err(|_| {
            SyncError("无法用当前主密码解密远端数据库，请确认两端使用同一主密码".to_string())
        })?;
        if !local.vault.content_key.is_empty()
            && !remote.vault.content_key.is_empty()
            && local.vault.content_key != remote.vault.content_key
        {
            return Err(SyncError(
                "远端数据库与本地数据库不是同一来源（内容密钥不一致），已停止拉取".to_string(),
            ));
        }
        let mut downloaded = remote.vault.clone();
        downloaded.last_synced_at = now_ms();
        downloaded.device_id = local.vault.device_id.clone();
        // 内容是刚下载的，指纹未知 → 下次同步走完整流程重新取指纹
        self.cache.rev = None;
        self.cache.content_hash = content_hash(&downloaded);
        Ok(SyncResult {
            container: local.with_vault(downloaded),
            direction: SyncDirection::Downloaded,
            conflicts: 0,
            message: "已用云端数据覆盖本地".to_string(),
        })
    }

    pub async fn sync(
        &mut self,
        mut local: VaultContainer,
        password: &str,
        conflict_strategy: ConflictStrategy,
    ) -> Result<SyncResult, SyncError> {
        let remote_key = self.remote_key.clone();
        let remote_path = self.config.remote_path(&remote_key);

        // 上一次上传因为"清单读不到"而没能登记本库：这次先把清单补上，
        // 否则云端列表里会一直缺这个库（条目少了用户就以为库丢了）。
        if self.cache.manifest_dirty {
            self.repair_manifest(&mut local).await;
        }

        // ---- 快速判断：只有之前成功同步过（缓存里有版本指纹）才用 HEAD ----
        // 没有指纹（首次同步 / 服务器不支持 HEAD / 刚手动覆盖过）→ 走完整流程，
        // 与完整流程行为一致；这样绝不会把"HEAD 不支持"误判成"云端已删除"。
        let mut head: Option<RemoteStat> = None;
        if let Some(rev) = self.cache.rev.clone() {
            if let Ok(Some(stat)) = self.webdav.stat(&remote_path).await {
                if rev.matches(&stat) {
                    let local_changed = local.vault.updated_at > local.vault.last_synced_at;
                    if !local_changed {
                        // 云端没变、本地也没改：一个 HEAD 结束，正文 0 字节
                        return Ok(SyncResult {
                            container: local,
                            direction: SyncDirection::None,
                            conflicts: 0,
                            message: "已是最新状态".to_string(),
                        });
                    }
                    // 云端没变、本地有改动：跳过下载，直接上传
                    // 指纹用归一化后的库（缓存里那份也是），否则本地留着一个过期墓碑时
                    // 这里永远比不上，宁可多传一次整包。
                    if !self.cache.content_hash.is_empty()
                        && content_hash(&drop_expired_tombstones(&local.vault))
                            == self.cache.content_hash
                    {
                        local.vault.last_synced_at = local.vault.updated_at.max(now_ms());
                        return Ok(SyncResult {
                            container: local,
                            direction: SyncDirection::None,
                            conflicts: 0,
                            message: "内容未变化，已跳过上传".to_string(),
                        });
                    }
                    local.ensure_content_key();
                    let prev_synced = local.vault.last_synced_at;
                    local.vault.last_synced_at = local.vault.updated_at.max(now_ms());
                    if let UploadOutcome::NameTaken(other) =
                        self.upload(&remote_path, &mut local, &remote_key).await?
                    {
                        local.vault.last_synced_at = prev_synced;
                        return Ok(name_conflict_result(local, other));
                    }
                    return Ok(SyncResult {
                        container: local,
                        direction: SyncDirection::Uploaded,
                        conflicts: 0,
                        // 上传就是上传，不因调用方用哪种策略而换措辞（"保留本地版本并覆盖云端"
                        // 读起来像出了冲突，实际上只是正常上传）
                        message: "已上传本地更新".to_string(),
                    });
                }
                head = Some(stat);
            }
        }

        let remote_bytes = self.webdav.get(&remote_path).await.map_err(dav_err)?;

        // 云端当前路径没有本库文件：若曾同步过，读清单确认是不是"别人的同名库"。
        // 清单只读当前名 MySafePass-index.json；读不到就按"云端已删除"处理，
        // 绝不写空清单覆盖。不认领任何其它键，也不读取别的文件名。
        if remote_bytes.is_none() && local.vault.last_synced_at > 0 {
            let manifest_text = self.read_manifest_text().await.map_err(dav_err)?;
            if let Some(bytes) = manifest_text.as_ref() {
                let manifest = CloudManifest::parse(Some(String::from_utf8_lossy(bytes).as_ref()));
                let want = local.vault.name.trim().to_lowercase();
                if let Some(entry) = manifest
                    .vaults
                    .iter()
                    .find(|e| e.key != remote_key && e.name.trim().to_lowercase() == want)
                {
                    // 云端已有同名库、且本库文件不在云端：让用户改名后再同步
                    return Ok(name_conflict_result(local, entry.name.clone()));
                }
            }
            // 本地若还有未同步修改，提示一并带出（删本地会丢数据）。
            let pending = local.vault.updated_at > local.vault.last_synced_at + 3_000;
            return Ok(SyncResult {
                container: local,
                direction: SyncDirection::RemoteDeleted,
                conflicts: 0,
                message: if pending {
                    "云端已删除该密码库（本地有未同步的修改）".to_string()
                } else {
                    "云端已删除该密码库".to_string()
                },
            });
        }

        let Some(remote_bytes) = remote_bytes else {
            local.ensure_content_key();
            local.vault.touch();
            // 不变式：lastSyncedAt >= updatedAt（"本地是否有未同步修改"的判定依赖它）
            let prev_synced = local.vault.last_synced_at;
            local.vault.last_synced_at = local.vault.updated_at;
            if let UploadOutcome::NameTaken(other) =
                self.upload(&remote_path, &mut local, &remote_key).await?
            {
                local.vault.last_synced_at = prev_synced;
                return Ok(name_conflict_result(local, other));
            }
            return Ok(SyncResult {
                container: local,
                direction: SyncDirection::Uploaded,
                conflicts: 0,
                message: "已上传到 WebDAV".to_string(),
            });
        };

        let remote = VaultContainer::open(&remote_bytes, password).map_err(|_| {
            SyncError("无法用当前主密码解密远端数据库，请确认两端使用同一主密码".to_string())
        })?;

        if !local.vault.content_key.is_empty()
            && !remote.vault.content_key.is_empty()
            && local.vault.content_key != remote.vault.content_key
        {
            return Err(SyncError(
                "远端数据库与本地数据库不是同一来源（内容密钥不一致），已停止同步".to_string(),
            ));
        }

        let last = local.vault.last_synced_at;
        // 两端时钟不可比：按 updated_at 猜「谁更新」，时钟偏差时会把「对端有改动」
        // 误判成「没改动」，甚至拿本地旧数据覆盖云端。因此默认一律合并，
        // 用内容指纹（`content_hash`）而不是时间戳决定方向和要不要回传；
        // 时间戳只用于显式 `KeepLocal` 判断"本机到底改没改"——它与
        // `last_synced_at` 同源、都取自本机时钟，不需要容差。
        let local_changed = local.vault.updated_at > last;

        // 过期墓碑只是簿记残留：一端清掉、另一端还留着，不该被当成内容差异。
        // 合并与内容指纹统一基于归一化后的库，否则「清墓碑」会被判成本机改动并整库重传。
        let local_clean = drop_expired_tombstones(&local.vault);
        let remote_clean = drop_expired_tombstones(&remote.vault);

        let result = match conflict_strategy {
            ConflictStrategy::KeepLocal if local_changed => {
                let prev_synced = local.vault.last_synced_at;
                local.vault.last_synced_at = local.vault.updated_at.max(now_ms());
                if let UploadOutcome::NameTaken(other) =
                    self.upload(&remote_path, &mut local, &remote_key).await?
                {
                    local.vault.last_synced_at = prev_synced;
                    return Ok(name_conflict_result(local, other));
                }
                Ok(SyncResult {
                    container: local,
                    direction: SyncDirection::Uploaded,
                    conflicts: 0,
                    message: "已上传本地更新".to_string(),
                })
            }
            _ => {
                let local_hash = content_hash(&local_clean);
                let merged = merge(&local_clean, &remote_clean, last);
                let mut updated = local.with_vault(merged.vault.clone());
                // 库名不参与条目合并：谁更晚改库（改名也算）就跟谁的名字，
                // 否则改名会被对端当成"本地改名"再覆盖回去。
                if remote_clean.updated_at > local_clean.updated_at
                    && remote_clean.updated_at > last
                {
                    updated.vault.name = remote_clean.name.clone();
                }
                updated.vault.last_synced_at = updated.vault.updated_at.max(now_ms());
                // 接下来几处判断用的是同一份内容指纹（upload 与 refresh_rev 只改簿记
                // 字段，content_hash 已抹掉这些），只算一次复用，避免整库反复 clone+序列化。
                let updated_hash = content_hash(&updated.vault);
                // 合并结果与云端完全一致（通常只有对端改过）：不必回传整包。
                if updated_hash == content_hash(&remote_clean) {
                    // 本地内容没变 → 没东西可下载；变了 → 说明这次从云端拿到了更新。
                    // 用内容哈希判断而不是时间戳：两端时钟不可比，且上传方可能把
                    // updated_at 原样带过来，靠时间戳会把"刚下载"误判成"已是最新"。
                    let downloaded = updated_hash != local_hash;
                    self.cache.rev = head.as_ref().map(RemoteRev::from_stat);
                    if self.cache.rev.is_none() {
                        // 这次是完整流程（此前没有指纹），顺手补一次 HEAD，
                        // 下次同步就能直接走快速路径，不用再下载整包。
                        self.cache.rev = self
                            .webdav
                            .stat(&remote_path)
                            .await
                            .ok()
                            .flatten()
                            .map(|stat| RemoteRev::from_stat(&stat));
                    }
                    self.cache.content_hash = updated_hash;
                    return Ok(SyncResult {
                        container: updated,
                        direction: if downloaded {
                            SyncDirection::Downloaded
                        } else {
                            SyncDirection::None
                        },
                        conflicts: merged.conflicts as i32,
                        message: if merged.conflicts > 0 {
                            format!("已合并，产生 {} 个冲突副本", merged.conflicts)
                        } else if downloaded {
                            "已下载远端更新".to_string()
                        } else {
                            "已是最新状态".to_string()
                        },
                    });
                }
                if let UploadOutcome::NameTaken(other) =
                    self.upload(&remote_path, &mut updated, &remote_key).await?
                {
                    return Ok(name_conflict_result(updated, other));
                }
                // 合并结果与本机一致 → 云端没带来新内容，这次只是本机改动，记为 Uploaded；
                // 否则说明真的合并了两边的改动。
                let only_local = updated_hash == local_hash;
                let message = if merged.conflicts > 0 {
                    format!("已合并，产生 {} 个冲突副本", merged.conflicts)
                } else if !only_local {
                    "已合并本地与远端更新".to_string()
                } else {
                    "已上传本地更新".to_string()
                };
                Ok(SyncResult {
                    container: updated,
                    direction: if only_local {
                        SyncDirection::Uploaded
                    } else {
                        SyncDirection::Merged
                    },
                    conflicts: merged.conflicts as i32,
                    message,
                })
            }
        }?;
        Ok(result)
    }

    /// 把本地库强制上传到云端（"云端已删除"弹窗里的"恢复到云端"）：
    /// 不看时间戳、不判断云端是否存在，直接写云端文件并维护清单。
    pub async fn restore_to_cloud(
        &mut self,
        mut local: VaultContainer,
    ) -> Result<SyncResult, SyncError> {
        let remote_path = self.config.remote_path(&self.remote_key);
        let remote_key = self.remote_key.clone();
        local.ensure_content_key();
        local.vault.touch();
        local.vault.last_synced_at = local.vault.updated_at;
        if let UploadOutcome::NameTaken(other) =
            self.upload(&remote_path, &mut local, &remote_key).await?
        {
            return Ok(name_conflict_result(local, other));
        }
        Ok(SyncResult {
            container: local,
            direction: SyncDirection::Uploaded,
            conflicts: 0,
            message: "已恢复到云端".to_string(),
        })
    }

    /// 上传密码库本体，并顺带维护云端清单（清单失败不影响整次同步）。
    ///
    /// 写库之前先读清单：云端若已有**同名但不同 key** 的密码库，直接返回 `NameTaken`
    /// 不再写入，避免云端出现两个同名库（key 不同、用户无从分辨）。
    async fn upload(
        &mut self,
        remote_path: &str,
        container: &mut VaultContainer,
        remote_key: &str,
    ) -> Result<UploadOutcome, SyncError> {
        // 先读清单：既用于同名检测，也决定"写完库文件后要不要重写清单"。
        // 注意区分「云端确实没有清单」(Ok(None)) 与「读失败」(Err)：后者绝不能
        // 当成空清单写回去，否则会把别的库的条目全清掉（新建一个库 → 云端只剩它）。
        let manifest_text = match self.read_manifest_text().await {
            Ok(Some(bytes)) => Some(String::from_utf8_lossy(&bytes).to_string()),
            Ok(None) => None,
            Err(_) => {
                // 读不到清单：只上传库文件、跳过清单重写，等下次能读到再补。
                // 这里绝不能把"读失败"当成空清单写回去，否则会把别的库的条目全清掉。
                let bytes = container.to_bytes();
                self.webdav
                    .put(remote_path, &bytes)
                    .await
                    .map_err(dav_err)?;
                self.refresh_rev(container, remote_path).await;
                self.cache.manifest_dirty = true;
                return Ok(UploadOutcome::Uploaded);
            }
        };
        let manifest = CloudManifest::parse(manifest_text.as_deref());
        let want = container.vault.name.trim().to_lowercase();
        if let Some(other) = manifest
            .vaults
            .iter()
            .find(|e| e.key != remote_key && e.name.trim().to_lowercase() == want)
        {
            return Ok(UploadOutcome::NameTaken(other.name.clone()));
        }
        let bytes = container.to_bytes();
        self.webdav
            .put(remote_path, &bytes)
            .await
            .map_err(dav_err)?;
        // 记下新的版本指纹：下一次同步用 HEAD 比对即可，不必再下载整包。
        // 服务器不支持 HEAD 时留空 → 下次退回完整流程，行为安全。
        self.refresh_rev(container, remote_path).await;
        // 清单是所有密码库共用的一份文件：从同名检查那次 GET 到这里隔着一次整包上传，
        // 期间别的设备很可能刚写过清单。登记时内部会重读最新清单再 upsert 本库，
        // 412 也会重读重试，不会把别人新加的条目抹掉。
        // 写清单失败不能当成已登记：留标记，下次同步开头补写（repair_manifest）。
        let manifest_ok = self
            .put_manifest_entry(
                remote_key,
                &container.vault.name,
                container.vault.updated_at,
                bytes.len() as i64,
            )
            .await
            .is_ok();
        self.cache.manifest_dirty = !manifest_ok;
        Ok(UploadOutcome::Uploaded)
    }

    /// 补登记：把本库写进云端清单（不动库文件）。读不到就留标记等下次。
    async fn repair_manifest(&mut self, container: &mut VaultContainer) {
        let size = container.to_bytes().len() as i64;
        if self
            .put_manifest_entry(
                &self.remote_key,
                &container.vault.name,
                container.vault.updated_at,
                size,
            )
            .await
            .is_ok()
        {
            self.cache.manifest_dirty = false;
        }
    }

    /// 上传后刷新版本指纹（下一步同步可走 HEAD 快路径）。
    async fn refresh_rev(&mut self, container: &VaultContainer, remote_path: &str) {
        self.cache.rev = self
            .webdav
            .stat(remote_path)
            .await
            .ok()
            .flatten()
            .map(|s| RemoteRev::from_stat(&s));
        self.cache.content_hash = content_hash(&container.vault);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sp::model::VaultItem;

    /// 合并策略不看时间戳：只要远端有内容，两边的条目都必须留下。
    /// （sync() 不再用 updated_at 判「谁更新」，两台设备时钟不一致不会再漏同步。）
    #[test]
    fn merge_keeps_both_sides_regardless_of_timestamps() {
        let mut local = Vault {
            updated_at: 5_000,
            ..Default::default()
        };
        local.items.push(VaultItem {
            id: "local-only".to_string(),
            title: "本机新增".to_string(),
            ..Default::default()
        });

        // 远端这条的时间戳比本地 lastSyncedAt 还早——按时间戳判定的做法会当成「远端没变」
        let mut remote = Vault {
            updated_at: 1_000,
            ..Default::default()
        };
        remote.items.push(VaultItem {
            id: "remote-only".to_string(),
            title: "对端新增".to_string(),
            ..Default::default()
        });

        let merged = merge(&local, &remote, 3_000);
        let ids: Vec<&str> = merged.vault.items.iter().map(|i| i.id.as_str()).collect();
        assert!(ids.contains(&"local-only"), "本机条目不能丢：{ids:?}");
        assert!(
            ids.contains(&"remote-only"),
            "对端条目必须合并进来：{ids:?}"
        );
    }
    /// 云端版本指纹：有 ETag 就只比 ETag，没有才退回 (Last-Modified, Content-Length)。
    #[test]
    fn remote_rev_prefers_etag() {
        let stat = |mtime: u64, size: i64, etag: Option<&str>| crate::sp::webdav::RemoteStat {
            last_modified: mtime,
            size,
            etag: etag.map(|s| s.to_string()),
        };
        let rev = RemoteRev::from_stat(&stat(100, 42, Some("\"abc\"")));
        // ETag 相同：mtime/size 变了也算没变（某些服务器 mtime 精度只到秒）
        assert!(rev.matches(&stat(999, 1, Some("\"abc\""))));
        assert!(!rev.matches(&stat(100, 42, Some("\"def\""))));
        // 服务器不给 ETag：退回 (mtime, size)
        let no_etag = RemoteRev::from_stat(&stat(5, 7, None));
        assert!(no_etag.matches(&stat(5, 7, None)));
        assert!(!no_etag.matches(&stat(5, 8, None)));
    }

    /// 内容指纹必须忽略"每次同步都会变"的三个字段，否则每次都判定为有改动而整包重传。
    #[test]
    fn content_hash_ignores_sync_bookkeeping() {
        let mut vault = Vault::default();
        let base = content_hash(&vault);
        vault.last_synced_at += 1_000;
        vault.device_id = "另一台设备".to_string();
        vault.revision += 3;
        assert_eq!(content_hash(&vault), base, "同步簿记字段不应算内容变化");
        vault.name = "改过的名字".to_string();
        assert_ne!(content_hash(&vault), base, "真实内容变化必须改变指纹");
    }

    /// 云端文件版本戳落到缓存条目后能原样往返（sync-cache.json 的线上格式）。
    #[test]
    fn sync_cache_entry_roundtrip() {
        let entry = SyncCacheEntry {
            rev: Some(RemoteRev {
                etag: "\"x\"".to_string(),
                last_modified: 1_700_000_000,
                size: 8_870_000,
            }),
            content_hash: "AB12".to_string(),
            manifest_dirty: false,
        };
        let text = serde_json::to_string(&entry).unwrap();
        let back: SyncCacheEntry = serde_json::from_str(&text).unwrap();
        assert_eq!(back.rev, entry.rev);
        assert_eq!(back.content_hash, entry.content_hash);
        // 字段缺失时用默认值，不影响启动
        let empty: SyncCacheEntry = serde_json::from_str("{}").unwrap();
        assert!(empty.rev.is_none());
        assert!(empty.content_hash.is_empty());
    }

    #[test]
    fn conflict_strategy_serializes_uppercase() {
        let json = serde_json::to_string(&ConflictStrategy::KeepLocal).unwrap();
        assert_eq!(json, "\"KEEP_LOCAL\"");
        let json = serde_json::to_string(&ConflictStrategy::Merge).unwrap();
        assert_eq!(json, "\"MERGE\"");
        let dir = serde_json::to_string(&SyncDirection::Merged).unwrap();
        assert_eq!(dir, "\"MERGED\"");
    }

    #[test]
    fn remote_keys_match_mobile_layout() {
        let config = WebDavConfig::default();
        let key = "k4242424242424242";
        assert_eq!(
            config.remote_path(key),
            format!("MySafePass/MySafePass-{key}.spv")
        );
        assert_eq!(config.manifest_path(), "MySafePass/MySafePass-index.json");
    }

    /// 云端文件名只由内容密钥派生：同一密码库改名后文件名不变（改名不会再触发"云端被删除"）。
    #[test]
    fn remote_key_follows_content_key_not_name() {
        use base64::Engine as _;
        let config = WebDavConfig::default();
        let content_key = base64::engine::general_purpose::STANDARD.encode([0x42u8; 32]);
        let key = crate::sp::cloud::key_for_content(&content_key).expect("content key");
        assert!(key.starts_with('k'));
        // k + 前 8 字节 hex（与手机端一致）
        assert_eq!(key.len(), 1 + 16);
        assert_eq!(
            config.remote_path(&key),
            format!("MySafePass/MySafePass-{key}.spv")
        );
        // 键取自内容密钥，与库名无关；改名不会改变云端文件名
        assert_eq!(crate::sp::cloud::key_for_content(&content_key), Some(key));
    }

    /// 前端按字符串判断同步方向：必须是 SCREAMING_SNAKE_CASE，
    /// 且大小写形态要和前端比较的字面量逐字一致，否则云端删除弹窗不会触发。
    #[test]
    fn sync_direction_wire_names() {
        use serde_json::json;
        assert_eq!(
            serde_json::to_value(SyncDirection::None).unwrap(),
            json!("NONE")
        );
        assert_eq!(
            serde_json::to_value(SyncDirection::Uploaded).unwrap(),
            json!("UPLOADED")
        );
        assert_eq!(
            serde_json::to_value(SyncDirection::Downloaded).unwrap(),
            json!("DOWNLOADED")
        );
        assert_eq!(
            serde_json::to_value(SyncDirection::Merged).unwrap(),
            json!("MERGED")
        );
        assert_eq!(
            serde_json::to_value(SyncDirection::Conflict).unwrap(),
            json!("CONFLICT")
        );
        assert_eq!(
            serde_json::to_value(SyncDirection::RemoteDeleted).unwrap(),
            json!("REMOTE_DELETED")
        );
    }
}
