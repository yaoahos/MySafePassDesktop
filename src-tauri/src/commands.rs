//! Tauri 命令层：React UI 通过 invoke 调用。
//!
//! 状态模型：一个全局 AppState（Mutex 保护）。
//! - current 为 Some 表示密码库已解锁；主密码只保存在内存里，进程退出即消失。
//! - 每次修改后立即落盘（对齐 Android 端"改完即存"的语义）。

use std::collections::HashMap;
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;

use base64::Engine as _;
use serde::{Deserialize, Serialize};
use tauri::State;

use crate::sp::backup::{BackupInfo, BackupManager};
use crate::sp::cloud::{CloudManifest, CloudVaultEntry};
use crate::sp::codec;
use crate::sp::container::VaultContainer;
use crate::sp::dpapi;
use crate::sp::fsutil::write_atomic;
use crate::sp::generator::{self, GeneratorOptions};
use crate::sp::hibp;
use crate::sp::model::{
    default_label_color, new_id, now_ms, FieldHistoryEntry, FieldType, Label, LabelSpec, Vault,
    VaultItem, VaultMeta,
};
use crate::sp::policy;
use crate::sp::security::{self, SecurityReport};
use crate::sp::store::VaultStore;
use crate::sp::strength::{self, StrengthResult};
use crate::sp::sync::{ConflictStrategy, SyncCacheEntry, SyncDirection, SyncEngine, SyncResult};
use crate::sp::webdav::{WebDavClient, WebDavConfig};
use crate::sp::xml;

type CmdResult<T> = Result<T, String>;

/// 所有 IPC 文本 / Base64 导入的统一上限：容器本身压缩后不超过 64MB，
/// 在 base64 解码或字符串解析之前先挡住超大输入，避免解析阶段 OOM。
const MAX_IMPORT_TEXT_BYTES: usize = 64 * 1024 * 1024;

fn ensure_import_size(text: &str) -> CmdResult<()> {
    if text.len() > MAX_IMPORT_TEXT_BYTES {
        Err("文件过大（上限 64 MB），已取消导入".to_string())
    } else {
        Ok(())
    }
}

const LOCK_BROKEN: &str = "内部状态锁已损坏";
const NO_OPEN_VAULT: &str = "请先解锁一个密码库";
/// 同步闸门拦截时给用户看的提示（替代此前误导性的 `NO_OPEN_VAULT`）。
const SYNC_BUSY: &str = "正在同步中，请稍候";

fn err<E: std::fmt::Display>(e: E) -> String {
    e.to_string()
}

/// 解锁失败计数持久化：杀进程也清不掉；同时对系统时间回退做保护。
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
struct UnlockGuard {
    #[serde(default)]
    failed: u32,
    #[serde(default)]
    locked_until_ms: i64,
}

fn unlock_guard_path(data_root: &std::path::Path) -> std::path::PathBuf {
    data_root.join("unlock_guard.json")
}

fn read_unlock_guard(data_root: &std::path::Path) -> UnlockGuard {
    fs::read_to_string(unlock_guard_path(data_root))
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default()
}

fn write_unlock_guard(data_root: &std::path::Path, guard: &UnlockGuard) {
    if let Ok(text) = serde_json::to_string(guard) {
        let _ = write_atomic(&unlock_guard_path(data_root), text.as_bytes());
    }
}

fn lockout_now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

// ---------------------------------------------------------------- 状态

pub struct CurrentVault {
    pub container: VaultContainer,
    pub meta: VaultMeta,
    pub password: String,
}

/// 把当前库从内存里摘下来，并顺手把主密码缓冲擦零（DEK 由 VaultContainer::drop 擦）。
/// 递增世代：任何「用户主动」换库/锁定都属于一次世代切换，同步流程据此判断是否可写回。
pub fn drop_current(inner: &mut AppStateInner) {
    inner.current_epoch = inner.current_epoch.wrapping_add(1);
    if let Some(mut cur) = inner.current.take() {
        unsafe { crate::sp::crypto::wipe(cur.password.as_bytes_mut()) };
        cur.password.clear();
    }
}

pub struct AppStateInner {
    pub data_root: PathBuf,
    pub store: VaultStore,
    pub current: Option<CurrentVault>,
    /// 当前库世代：每次「用户主动」解锁/创建/导入/恢复/锁定/删除当前库时 +1。
    /// 同步期间 current 会被 take 出来，用它判断结束时用户是否已经锁定或换库，
    /// 避免把旧库写回内存造成「界面已锁定但后端仍解锁」或「界面是 B、数据是 A」串库。
    pub current_epoch: u64,
    pub settings: AppSettings,
    pub settings_path: PathBuf,
    /// 自动拉取：上次远端 Last-Modified 缓存（对齐 Android lastRemoteMtime）
    pub last_remote_mtime: i64,
    /// 自动拉取：上次检查时间（对齐 Android lastPullCheckAt，防坚果云限流）
    pub last_pull_check_at: i64,
    /// 同步缓存（按云端键）：版本指纹 + 内容指纹，用来跳过无谓的整包下载与重传。
    /// 只存指纹，不含任何密钥或明文内容。
    pub sync_cache: HashMap<String, SyncCacheEntry>,
    pub sync_cache_path: PathBuf,
}

pub struct AppState {
    pub inner: Mutex<AppStateInner>,
    /// 同步单飞闸门：同一时刻只允许一个同步/拉取跑完整条链路。
    ///
    /// 同步过程中 `current` 会被整体 take 出来（`run_sync` / `webdav_restore_to_cloud`），
    /// 期间第二次调用会撞上 `NO_OPEN_VAULT`，用户看到的是「请先解锁一个密码库」这种
    /// 与事实无关的报错；更麻烦的是两个任务交替写本地文件与云端清单。用独立闸门提前拦住。
    pub sync_busy: AtomicBool,
}

/// 同步闸门的 RAII 守卫：持有时置位，drop 时复位（任何提前 return 都不会漏放）。
pub struct SyncGate<'a>(&'a AtomicBool);

impl<'a> SyncGate<'a> {
    fn acquire(flag: &'a AtomicBool) -> CmdResult<Self> {
        flag.compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .map(|_| SyncGate(flag))
            .map_err(|_| SYNC_BUSY.to_string())
    }
}

impl Drop for SyncGate<'_> {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct AppSettings {
    /// "system" | "light" | "dark"
    pub theme: String,
    /// 主题强调色（#RRGGBB，对齐手机端 ThemeScreen 的 themePresets）
    pub accent: String,
    /// 自动锁定秒数（对齐手机端 autoLockSeconds）：-1 = 从不，0 = 切到后台立即锁定，>0 = 后台离开或前台闲置该秒数后锁定
    pub auto_lock_seconds: i32,
    pub hibp_api_key: String,
    pub webdav: WebDavConfig,
    /// 0 = 关闭自动备份，否则每 N 天（对齐手机端 autoBackupDays，默认 1）
    pub auto_backup_days: i32,
    /// 上次备份时间（epoch millis，对齐手机端 lastBackupAt）
    pub last_backup_at: i64,
    /// 保存后自动同步（对齐手机端 autoSync，默认开）
    pub auto_sync: bool,
    /// 自动拉取云端更新间隔秒数（0 = 关闭，对齐手机端 pullIntervalSeconds）
    pub pull_interval_seconds: i32,
    /// 搜索是否匹配密码/机密字段（对齐手机端 searchPasswords）
    pub search_passwords: bool,
    /// 默认展示的标签（对齐手机端 defaultLabelId，null = 全部条目）
    pub default_label_id: Option<String>,
    /// 最近打开的密码库（对齐手机端 lastVaultId）
    pub last_vault_id: Option<String>,
    /// 启动时自动检查更新（新版本只提示，不自动下载）
    #[serde(default = "default_true")]
    pub check_updates_on_launch: bool,
    /// 更新渠道：gitee（国内直连，默认）/ github（备用，失败自动回退）
    #[serde(default = "default_update_channel")]
    pub update_channel: String,
}

fn default_true() -> bool {
    true
}

fn default_update_channel() -> String {
    "gitee".to_string()
}

impl Default for AppSettings {
    fn default() -> Self {
        AppSettings {
            theme: "system".to_string(),
            accent: "#1677FF".to_string(),
            auto_lock_seconds: 300,
            hibp_api_key: String::new(),
            webdav: WebDavConfig::default(),
            auto_backup_days: 1,
            last_backup_at: 0,
            auto_sync: true,
            pull_interval_seconds: 60,
            search_passwords: false,
            default_label_id: None,
            last_vault_id: None,
            check_updates_on_launch: true,
            update_channel: default_update_channel(),
        }
    }
}

impl AppState {
    pub fn new(data_root: &PathBuf) -> CmdResult<Self> {
        fs::create_dir_all(data_root).map_err(err)?;
        let store = VaultStore::new(data_root).map_err(err)?;
        let settings_path = data_root.join("settings.json");
        let mut settings: AppSettings = match fs::read_to_string(&settings_path) {
            Ok(text) => serde_json::from_str(&text).unwrap_or_default(),
            Err(_) => AppSettings::default(),
        };
        // 敏感字段落盘是 DPAPI 密文，读入时解码为内存明文。
        // DPAPI 密文绑定当前 Windows 用户与机器：换机、重装系统或手工改过配置后解不开。
        // 解不开时把该字段置空再继续启动——不能让一份解不开的配置把整个应用挡在门外，
        // 用户进设置页重新输入即可；解不出的密文也会在下一次保存时被覆盖掉。
        settings.hibp_api_key = dpapi::decode_secret(&settings.hibp_api_key).unwrap_or_default();
        settings.webdav.password =
            dpapi::decode_secret(&settings.webdav.password).unwrap_or_default();
        let sync_cache_path = data_root.join("sync-cache.json");
        let sync_cache: HashMap<String, SyncCacheEntry> = fs::read_to_string(&sync_cache_path)
            .ok()
            .and_then(|text| serde_json::from_str(&text).ok())
            .unwrap_or_default();
        Ok(AppState {
            inner: Mutex::new(AppStateInner {
                data_root: data_root.clone(),
                store,
                current: None,
                current_epoch: 0,
                settings,
                settings_path,
                last_remote_mtime: 0,
                last_pull_check_at: 0,
                sync_cache,
                sync_cache_path,
            }),
            sync_busy: AtomicBool::new(false),
        })
    }
}

impl AppStateInner {
    /// 用户主动解锁/创建/导入/恢复：递增世代后设置当前库。
    fn set_current(&mut self, cur: CurrentVault) {
        self.current_epoch = self.current_epoch.wrapping_add(1);
        self.current = Some(cur);
    }

    /// 同步结束安全写回：仅当取出现后的世代未变、且期间无人解锁新库时，
    /// 才把同步后的容器恢复为当前库；否则丢弃它（DEK 由 VaultContainer::drop 擦，
    /// 主密码缓冲在此擦零），避免覆盖用户锁定/换库后的状态。
    fn restore_after_sync(&mut self, epoch_at_start: u64, mut cur: CurrentVault) {
        if self.current_epoch == epoch_at_start && self.current.is_none() {
            self.current = Some(cur);
        } else {
            unsafe { crate::sp::crypto::wipe(cur.password.as_bytes_mut()) };
            cur.password.clear();
        }
    }

    fn persist_settings(&self) -> CmdResult<()> {
        // 敏感字段以 DPAPI 密文落盘，内存中保持明文
        let mut s = self.settings.clone();
        // 加密失败时直接返回错误阻止落盘，避免敏感字段以明文写进 settings.json。
        s.hibp_api_key = dpapi::encode_secret(&s.hibp_api_key)?;
        s.webdav.password = dpapi::encode_secret(&s.webdav.password)?;
        let text = serde_json::to_string_pretty(&s).map_err(err)?;
        write_atomic(&self.settings_path, text.as_bytes()).map_err(err)
    }

    /// 同步缓存落盘。写失败不致命：下一次同步只是退化成完整流程（下载整包）。
    fn persist_sync_cache(&self) {
        if let Ok(text) = serde_json::to_string(&self.sync_cache) {
            let _ = write_atomic(&self.sync_cache_path, text.as_bytes());
        }
    }

    fn backups_dir(&self) -> PathBuf {
        // 安装目录下 backup（对齐手机端"默认备份目录"约定）；调试构建固定用数据目录，
        // 避免测试互相污染 target 目录。
        if !cfg!(debug_assertions) {
            if let Some(dir) = default_backup_dir() {
                return dir;
            }
        }
        self.data_root.join("backups")
    }

    /// 校验备份文件路径必须落在允许的备份目录内，且扩展名为 .spv。
    /// 用 canonicalize 解析 .. / 符号链接后再比对，防止 backup_delete / backup_restore
    /// 被传入任意路径造成任意文件删除或读取。
    fn checked_backup_path(&self, path: &str) -> CmdResult<PathBuf> {
        let canonical = fs::canonicalize(path).map_err(err)?;
        if canonical.extension().and_then(|e| e.to_str()) != Some("spv") {
            return Err("只能操作 .spv 备份文件".to_string());
        }
        let allowed = [self.backups_dir(), self.data_root.join("backups")];
        if !allowed.iter().any(|dir| {
            fs::canonicalize(dir)
                .map(|root| canonical.starts_with(root))
                .unwrap_or(false)
        }) {
            return Err("备份文件路径不在允许目录内".to_string());
        }
        Ok(canonical)
    }

    /// 改动后统一落盘（自动保存语义）。
    fn save_current(&mut self) -> CmdResult<()> {
        let cur = self.current.as_mut().ok_or(NO_OPEN_VAULT)?;
        self.store.save(&mut cur.container, &cur.meta).map_err(err)
    }

    /// 记录最近打开的密码库（对齐手机端 lastVaultId；写盘失败不致命）。
    fn mark_last_vault(&mut self, id: &str) {
        if self.settings.last_vault_id.as_deref() == Some(id) {
            return;
        }
        self.settings.last_vault_id = Some(id.to_string());
        let _ = self.persist_settings();
    }

    /// 对齐手机端 AppViewModel.maybeAutoBackup：创建/解锁后检查间隔，超期则
    /// 备份 + 保留 10 份 + 记录 lastBackupAt；失败静默（Kotlin runCatching）。
    fn maybe_auto_backup(&mut self) {
        let days = self.settings.auto_backup_days;
        if days <= 0 {
            return;
        }
        let now = lockout_now_ms();
        if now - self.settings.last_backup_at < i64::from(days) * 86_400_000 {
            return;
        }
        let (file, name) = match self.current.as_ref() {
            Some(cur) => (
                self.store.vault_file(&cur.meta),
                cur.container.vault.name.clone(),
            ),
            None => return,
        };
        let mgr = match BackupManager::new(&self.backups_dir()) {
            Ok(m) => m,
            Err(_) => return,
        };
        if mgr.backup(&file, &name).is_err() {
            return;
        }
        let _ = mgr.prune(10);
        self.settings.last_backup_at = now;
        let _ = self.persist_settings();
    }
}

// ---------------------------------------------------------------- 保险库管理

#[tauri::command]
pub fn list_vaults(state: State<AppState>) -> CmdResult<Vec<VaultMeta>> {
    let inner = state.inner.lock().map_err(|_| LOCK_BROKEN)?;
    inner.store.list().map_err(err)
}

#[tauri::command]
pub fn create_vault(
    state: State<AppState>,
    name: String,
    password: String,
) -> CmdResult<VaultMeta> {
    if password.is_empty() {
        return Err("主密码不能为空".to_string());
    }
    // 与 UI 同一条策略：长度、纯数字、弱口令、重复片段、字符类别。
    policy::validate(&password)?;
    let mut inner = state.inner.lock().map_err(|_| LOCK_BROKEN)?;
    let trimmed = name.trim();
    if !trimmed.is_empty() {
        let exists = inner
            .store
            .list()
            .map_err(err)?
            .into_iter()
            .any(|m| m.name.eq_ignore_ascii_case(trimmed));
        if exists {
            return Err(format!("已存在同名密码库“{trimmed}”"));
        }
    }
    let (container, meta) = inner.store.create(&name, &password).map_err(err)?;
    inner.set_current(CurrentVault {
        container,
        meta: meta.clone(),
        password,
    });
    inner.mark_last_vault(&meta.id);
    inner.maybe_auto_backup();
    Ok(meta)
}

#[tauri::command]
pub fn open_vault(state: State<AppState>, id: String, password: String) -> CmdResult<Vault> {
    let mut inner = state.inner.lock().map_err(|_| LOCK_BROKEN)?;
    let meta = inner
        .store
        .list()
        .map_err(err)?
        .into_iter()
        .find(|m| m.id == id)
        .ok_or("找不到该密码库")?;
    let now = now_ms();
    let mut guard = read_unlock_guard(&inner.data_root);
    if now < guard.locked_until_ms {
        let seconds = ((guard.locked_until_ms - now) / 1000).max(1);
        return Err(format!("尝试次数过多，请 {seconds} 秒后再试"));
    }
    let container = match inner.store.open(&meta, &password) {
        Ok(container) => container,
        Err(e) => {
            if e.to_string().contains("主密码错误") {
                guard.failed += 1;
                let mut hint = format!("主密码错误，还可尝试 {} 次", 5 - guard.failed.min(5));
                if guard.failed >= 5 {
                    guard.failed = 0;
                    guard.locked_until_ms = now + 5 * 60_000;
                    hint = "连续输错 5 次，已锁定 5 分钟".to_string();
                }
                write_unlock_guard(&inner.data_root, &guard);
                return Err(hint);
            }
            return Err(err(e));
        }
    };
    guard.failed = 0;
    guard.locked_until_ms = 0;
    write_unlock_guard(&inner.data_root, &guard);
    let vault = container.vault.clone();
    let meta_id = meta.id.clone();
    // 记下这个库的云端键：设置页判"已在本机"要看键，不能只看名字
    let mut meta = meta;
    if let Some(key) = cloud_cache_key(&vault) {
        if meta.cloud_key != key {
            meta.cloud_key = key;
            let _ = inner.store.update_meta(&meta);
        }
    }
    inner.set_current(CurrentVault {
        container,
        meta,
        password,
    });
    inner.mark_last_vault(&meta_id);
    inner.maybe_auto_backup();
    Ok(vault)
}

#[tauri::command]
pub fn close_vault(state: State<AppState>) -> CmdResult<()> {
    if let Ok(mut inner) = state.inner.lock() {
        drop_current(&mut inner);
    }
    Ok(())
}

#[tauri::command]
pub fn current_vault(state: State<AppState>) -> CmdResult<Option<Vault>> {
    let inner = state.inner.lock().map_err(|_| LOCK_BROKEN)?;
    Ok(inner.current.as_ref().map(|c| c.container.vault.clone()))
}

#[tauri::command]
pub fn delete_vault(state: State<AppState>, id: String) -> CmdResult<()> {
    let mut inner = state.inner.lock().map_err(|_| LOCK_BROKEN)?;
    if inner.current.as_ref().is_some_and(|c| c.meta.id == id) {
        drop_current(&mut inner);
    }
    // 只删本地文件与本地索引，**不动云端**：清云端要走设置页「云端密码库」里那个
    // 独立的删除按钮。误删本机副本还能从云端重新下载，也不会连带别的设备。
    let found = inner
        .store
        .list()
        .map_err(err)?
        .into_iter()
        .find(|m| m.id == id);
    // 本地已经不存在这个库（例如文件已被删掉、只是界面上还残留一条）：
    // 删除是幂等操作，这里按成功处理，让界面刷新后自然消失。
    if let Some(meta) = found {
        inner.store.delete(&meta).map_err(err)?;
    }
    Ok(())
}

#[tauri::command]
pub fn rename_vault(state: State<AppState>, id: String, name: String) -> CmdResult<()> {
    let trimmed = name.trim().to_string();
    if trimmed.is_empty() {
        return Err("名称不能为空".to_string());
    }
    let mut inner = state.inner.lock().map_err(|_| LOCK_BROKEN)?;
    // 与 create_vault 一致：本地不允许两个同名库（忽略大小写），排除自身。
    let dup = inner
        .store
        .list()
        .map_err(err)?
        .into_iter()
        .any(|m| m.id != id && m.name.eq_ignore_ascii_case(&trimmed));
    if dup {
        return Err(format!("已存在同名密码库“{trimmed}”"));
    }
    let matches_current = inner.current.as_ref().is_some_and(|c| c.meta.id == id);
    if matches_current {
        let cur = inner.current.as_mut().unwrap();
        cur.container.vault.name = trimmed;
        cur.meta.name = cur.container.vault.name.clone();
        cur.container.vault.touch();
        return inner.save_current();
    }
    let found = inner
        .store
        .list()
        .map_err(err)?
        .into_iter()
        .find(|m| m.id == id);
    if let Some(mut meta) = found {
        meta.name = trimmed;
        return inner.store.update_meta(&meta).map_err(err);
    }
    // 兜底：界面上的库对象可能是导入/恢复前的旧 id（恢复会重新分配 id），
    // 这种情况直接改"当前打开的库"——用户看到的同一个库，不会误改别的库。
    match inner.current.as_mut() {
        Some(cur) => {
            cur.container.vault.name = trimmed;
            cur.meta.name = cur.container.vault.name.clone();
            cur.container.vault.touch();
            inner.save_current()
        }
        None => Err("找不到该密码库".to_string()),
    }
}

/// UI 整体编辑后回写（替换当前 vault 并 touch + 落盘）。
#[tauri::command]
pub fn update_vault(state: State<AppState>, vault: Vault) -> CmdResult<()> {
    let mut inner = state.inner.lock().map_err(|_| LOCK_BROKEN)?;
    let cur = inner.current.as_mut().ok_or(NO_OPEN_VAULT)?;
    cur.container.vault = vault;
    cur.container.vault.touch();
    inner.save_current()
}

#[tauri::command]
pub fn put_item(state: State<AppState>, mut item: VaultItem) -> CmdResult<Vault> {
    let mut inner = state.inner.lock().map_err(|_| LOCK_BROKEN)?;
    let cur = inner.current.as_mut().ok_or(NO_OPEN_VAULT)?;
    let previous = cur
        .container
        .vault
        .items
        .iter()
        .find(|i| i.id == item.id)
        .cloned();
    if let Some(old_item) = previous {
        record_field_history(&old_item, &mut item);
        if let Some(existing) = cur
            .container
            .vault
            .items
            .iter_mut()
            .find(|i| i.id == item.id)
        {
            *existing = item;
        }
    } else {
        cur.container.vault.items.push(item);
    }
    cur.container.vault.touch();
    inner.save_current()?;
    Ok(inner.current.as_ref().unwrap().container.vault.clone())
}

/// 密码/秘密字段的值变了，就把旧值记进历史（新的在前，最多 20 条）。
fn record_field_history(old: &VaultItem, new: &mut VaultItem) {
    for field in new.fields.iter_mut() {
        if !matches!(field.r#type, FieldType::Password | FieldType::Secret) {
            continue;
        }
        let Some(prev) = old.fields.iter().find(|f| f.id == field.id) else {
            continue;
        };
        if prev.value.is_empty() || prev.value == field.value {
            continue;
        }
        // 只跳过"相邻重复"，A→B→A 这种回退仍会留下记录
        if field.history.first().is_some_and(|h| h.value == prev.value) {
            continue;
        }
        field.history.insert(
            0,
            FieldHistoryEntry {
                value: prev.value.clone(),
                changed_at: now_ms(),
            },
        );
        field.history.truncate(HISTORY_LIMIT);
    }
}

/// 每个字段最多保留的历史条数。
const HISTORY_LIMIT: usize = 20;

/// 删除某条密码历史（立即落盘）。
#[tauri::command]
pub fn delete_field_history(
    state: State<AppState>,
    item_id: String,
    field_id: String,
    index: usize,
) -> CmdResult<Vault> {
    let mut inner = state.inner.lock().map_err(|_| LOCK_BROKEN)?;
    let cur = inner.current.as_mut().ok_or(NO_OPEN_VAULT)?;
    let item = cur
        .container
        .vault
        .items
        .iter_mut()
        .find(|i| i.id == item_id)
        .ok_or_else(|| "找不到该条目".to_string())?;
    let field = item
        .fields
        .iter_mut()
        .find(|f| f.id == field_id)
        .ok_or_else(|| "找不到该字段".to_string())?;
    if index >= field.history.len() {
        return Err("找不到该历史记录".to_string());
    }
    field.history.remove(index);
    cur.container.vault.touch();
    inner.save_current()?;
    Ok(inner.current.as_ref().unwrap().container.vault.clone())
}

#[tauri::command]
pub fn delete_item(state: State<AppState>, id: String) -> CmdResult<Vault> {
    let mut inner = state.inner.lock().map_err(|_| LOCK_BROKEN)?;
    let cur = inner.current.as_mut().ok_or(NO_OPEN_VAULT)?;
    cur.container.vault.purge_item(&id, None);
    cur.container.vault.touch();
    inner.save_current()?;
    Ok(inner.current.as_ref().unwrap().container.vault.clone())
}

#[tauri::command]
pub fn change_master_password(
    state: State<AppState>,
    old_password: String,
    new_password: String,
) -> CmdResult<()> {
    // 与 create_vault 一致：纵深校验，避免绕过 UI 的调用把主密码改成弱密码。
    policy::validate(&new_password)?;
    let mut inner = state.inner.lock().map_err(|_| LOCK_BROKEN)?;
    let cur = inner.current.as_mut().ok_or(NO_OPEN_VAULT)?;
    if !cur.container.password_correct(&old_password) {
        return Err("主密码错误".to_string());
    }
    let changed = cur.container.change_password(&new_password);
    cur.container = changed;
    // 旧主密码的堆缓冲必须先擦零，再换成新的（与 drop_current 一致）。
    unsafe { crate::sp::crypto::wipe(cur.password.as_bytes_mut()) };
    cur.password = new_password;
    inner.save_current()
}

#[tauri::command]
pub fn import_vault_bytes(
    state: State<AppState>,
    base64_data: String,
    password: String,
    name: String,
    from_cloud: Option<bool>,
) -> CmdResult<VaultMeta> {
    ensure_import_size(&base64_data)?;
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(base64_data.trim())
        .map_err(|_| "文件内容解码失败（应为 Base64）".to_string())?;
    let mut inner = state.inner.lock().map_err(|_| LOCK_BROKEN)?;
    let (container, meta) = inner
        .store
        .import_encrypted(&bytes, &password, &name, from_cloud.unwrap_or(false))
        .map_err(err)?;
    inner.set_current(CurrentVault {
        container,
        meta: meta.clone(),
        password,
    });
    inner.mark_last_vault(&meta.id);
    Ok(meta)
}

#[tauri::command]
pub fn import_vault_json(
    state: State<AppState>,
    json: String,
    password: String,
    name: String,
) -> CmdResult<VaultMeta> {
    ensure_import_size(&json)?;
    let vault = codec::from_json(&json).map_err(err)?;
    let mut inner = state.inner.lock().map_err(|_| LOCK_BROKEN)?;
    let (container, meta) = inner
        .store
        .import_plain(vault, &password, &name)
        .map_err(err)?;
    inner.set_current(CurrentVault {
        container,
        meta: meta.clone(),
        password,
    });
    inner.mark_last_vault(&meta.id);
    Ok(meta)
}

/// 导入明文 JSON 导出文件里的**条目**到当前密码库（对齐手机端「导入条目」，不新建库）。
#[tauri::command]
pub fn import_json_items(state: State<AppState>, json: String) -> CmdResult<u32> {
    ensure_import_size(&json)?;
    let vault = codec::from_json(&json).map_err(err)?;
    if vault.items.is_empty() {
        return Err("JSON 里没有可导入的条目".to_string());
    }
    let mut by_id: HashMap<String, LabelSpec> = HashMap::new();
    for label in &vault.labels {
        by_id.insert(
            label.id.clone(),
            LabelSpec {
                name: label.name.clone(),
                color: Some(label.color),
                sort_order: Some(label.sort_order),
            },
        );
    }
    let pairs: Vec<(VaultItem, Vec<LabelSpec>)> = vault
        .items
        .into_iter()
        .map(|it| {
            let specs = it
                .label_ids
                .iter()
                .filter_map(|id| by_id.get(id).cloned())
                .collect::<Vec<_>>();
            (it, specs)
        })
        .collect();
    let mut inner = state.inner.lock().map_err(|_| LOCK_BROKEN)?;
    append_items(&mut inner, pairs)
}

#[tauri::command]
pub fn generate_password(options: Option<GeneratorOptions>) -> String {
    generator::generate(&options.unwrap_or_default())
}

#[tauri::command]
pub fn generate_passphrase(
    word_count: Option<i32>,
    separator: Option<String>,
    capitalize: Option<bool>,
    include_number: Option<bool>,
) -> String {
    generator::passphrase(
        word_count.unwrap_or(4),
        separator.as_deref().unwrap_or("-"),
        capitalize.unwrap_or(false),
        include_number.unwrap_or(false),
    )
}

#[tauri::command]
pub fn evaluate_strength(password: String) -> StrengthResult {
    strength::evaluate(&password)
}

#[tauri::command]
pub fn security_report(state: State<AppState>) -> CmdResult<SecurityReport> {
    let inner = state.inner.lock().map_err(|_| LOCK_BROKEN)?;
    let cur = inner.current.as_ref().ok_or(NO_OPEN_VAULT)?;
    Ok(security::analyze(&cur.container.vault, &HashMap::new()))
}

/// 带 HIBP 泄露检查的完整安全报告（k-匿名：密码本身不出本机）。
#[tauri::command]
pub async fn security_report_full(state: State<'_, AppState>) -> CmdResult<SecurityReport> {
    let vault = {
        let inner = state.inner.lock().map_err(|_| LOCK_BROKEN)?;
        inner
            .current
            .as_ref()
            .ok_or(NO_OPEN_VAULT)?
            .container
            .vault
            .clone()
    };
    let index = security::password_index(&vault);
    // 复用全局 Client 连接池；用信号量把并发限制在 4，避免一次性对 HIBP 打太多请求被限流。
    let client = hibp::shared();
    let sem = std::sync::Arc::new(tokio::sync::Semaphore::new(4));
    let mut tasks = tokio::task::JoinSet::new();
    for (password, ids) in index {
        let sem = std::sync::Arc::clone(&sem);
        tasks.spawn(async move {
            let _permit = sem.acquire().await.expect("信号量不会关闭");
            let n = client.password_count(&password).await.ok();
            (ids, n)
        });
    }
    let mut counts: HashMap<String, i64> = HashMap::new();
    while let Some(Ok((ids, Some(n)))) = tasks.join_next().await {
        let n = n as i64;
        for id in ids {
            counts.insert(id, n);
        }
    }
    Ok(security::analyze(&vault, &counts))
}

// ---------------------------------------------------------------- 导入 / 导出

/// 给导入的条目解析标签：按名字找已有标签，找不到就建一个。
///
/// 导入文件里带的颜色/排序只在"新建标签"时生效；同名标签已存在时沿用库里
/// 的样式，只有当库里还是默认颜色时才补上（避免导入把用户调过的样式覆盖掉）。
fn resolve_labels(vault: &mut Vault, specs: Vec<LabelSpec>) -> Vec<String> {
    let mut ids = Vec::new();
    for spec in specs {
        let name = spec.name.trim().to_string();
        if name.is_empty() {
            continue;
        }
        let existing = vault.labels.iter().position(|l| l.name == name);
        let id = match existing {
            Some(index) => {
                let label = &mut vault.labels[index];
                if label.color == default_label_color() {
                    if let Some(color) = spec.color {
                        label.color = color;
                    }
                }
                if label.sort_order == 0 {
                    if let Some(order) = spec.sort_order {
                        label.sort_order = order;
                    }
                }
                label.id.clone()
            }
            None => {
                let sort_order = spec.sort_order.unwrap_or_else(|| {
                    vault
                        .labels
                        .iter()
                        .map(|l| l.sort_order)
                        .max()
                        .unwrap_or(-1)
                        + 1
                });
                let label = Label {
                    id: new_id(),
                    name: name.clone(),
                    color: spec.color.unwrap_or_else(default_label_color),
                    sort_order,
                };
                let id = label.id.clone();
                vault.labels.push(label);
                id
            }
        };
        if !ids.contains(&id) {
            ids.push(id);
        }
    }
    ids
}

fn append_items(
    inner: &mut AppStateInner,
    pairs: Vec<(VaultItem, Vec<LabelSpec>)>,
) -> CmdResult<u32> {
    let cur = inner.current.as_mut().ok_or(NO_OPEN_VAULT)?;
    let mut count = 0u32;
    for (mut item, specs) in pairs {
        item.label_ids = resolve_labels(&mut cur.container.vault, specs);
        cur.container.vault.items.push(item);
        count += 1;
    }
    cur.container.vault.touch();
    inner.save_current()?;
    Ok(count)
}

#[tauri::command]
pub fn export_csv(state: State<AppState>) -> CmdResult<String> {
    let inner = state.inner.lock().map_err(|_| LOCK_BROKEN)?;
    let cur = inner.current.as_ref().ok_or(NO_OPEN_VAULT)?;
    Ok(codec::to_csv(&cur.container.vault))
}

#[tauri::command]
pub fn export_xml(state: State<AppState>) -> CmdResult<String> {
    let inner = state.inner.lock().map_err(|_| LOCK_BROKEN)?;
    let cur = inner.current.as_ref().ok_or(NO_OPEN_VAULT)?;
    Ok(xml::export(&cur.container.vault))
}

#[tauri::command]
pub fn export_vault_json(state: State<AppState>) -> CmdResult<String> {
    let inner = state.inner.lock().map_err(|_| LOCK_BROKEN)?;
    let cur = inner.current.as_ref().ok_or(NO_OPEN_VAULT)?;
    codec::to_json(&cur.container.vault).map_err(err)
}

#[tauri::command]
pub fn import_csv(state: State<AppState>, text: String) -> CmdResult<u32> {
    ensure_import_size(&text)?;
    let pairs = codec::items_from_csv(&text);
    if pairs.is_empty() {
        return Err("没有解析到可导入的条目（需要标题/用户名/密码列）".to_string());
    }
    let mut inner = state.inner.lock().map_err(|_| LOCK_BROKEN)?;
    append_items(&mut inner, pairs)
}

#[tauri::command]
pub fn import_xml(state: State<AppState>, text: String) -> CmdResult<u32> {
    ensure_import_size(&text)?;
    let cards = xml::parse(&text)?;
    if cards.is_empty() {
        return Err("XML 里没有可导入的条目".to_string());
    }
    let pairs: Vec<(VaultItem, Vec<LabelSpec>)> =
        cards.into_iter().map(|c| (c.item, c.labels)).collect();
    let mut inner = state.inner.lock().map_err(|_| LOCK_BROKEN)?;
    append_items(&mut inner, pairs)
}

/// 把当前库导出为加密 .spv 文件的 Base64（前端 Blob 下载，可拷回手机）。
#[tauri::command]
pub fn export_vault_spv(state: State<AppState>) -> CmdResult<String> {
    let mut inner = state.inner.lock().map_err(|_| LOCK_BROKEN)?;
    let file = {
        let cur = inner.current.as_ref().ok_or(NO_OPEN_VAULT)?;
        inner.store.vault_file(&cur.meta)
    };
    // 先落盘，再读盘，保证导出的是最新状态
    inner.save_current()?;
    let bytes = fs::read(&file).map_err(err)?;
    Ok(base64::engine::general_purpose::STANDARD.encode(bytes))
}

// ---------------------------------------------------------------- 保存对话框

/// 安装目录下 backup（默认导出/备份目录）；目录不可写则返回 None。
fn default_backup_dir() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    let dir = exe.parent()?.join("backup");
    std::fs::create_dir_all(&dir).ok()?;
    let probe = dir.join(".write-probe");
    std::fs::write(&probe, b"ok").ok()?;
    let _ = std::fs::remove_file(&probe);
    Some(dir)
}

/// 弹出系统保存对话框并写入内容（base64 传入，文本与二进制导出通用）。
#[tauri::command]
pub async fn save_export(
    app: tauri::AppHandle,
    default_name: String,
    base64_data: String,
) -> CmdResult<Option<String>> {
    use base64::Engine as _;
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(base64_data.as_bytes())
        .map_err(|e| format!("内容解码失败：{e}"))?;
    let dir = default_backup_dir();
    let name = default_name.clone();
    let picked = tauri::async_runtime::spawn_blocking(move || {
        use tauri_plugin_dialog::DialogExt;
        let mut dlg = app.dialog().file();
        if let Some(dir) = dir {
            dlg = dlg.set_directory(dir);
        }
        dlg.set_file_name(name).blocking_save_file()
    })
    .await
    .map_err(|e| format!("保存对话框失败：{e}"))?;

    let Some(fp) = picked else {
        return Ok(None); // 用户取消
    };
    let Some(path) = fp.as_path().map(|p| p.to_path_buf()) else {
        return Err("保存位置无效".to_string());
    };
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    std::fs::write(&path, bytes).map_err(|e| format!("写入失败：{e}"))?;
    Ok(Some(path.to_string_lossy().to_string()))
}

// ---------------------------------------------------------------- 选文件 / 截图（文件字段、二维码识图）

/// 读文件的安全上限：防止误选超大文件把内存/Base64 撑爆（文件字段的 50KB 由前端按手机端文案判定）。
const PICK_FILE_MAX_BYTES: u64 = 16 * 1024 * 1024;

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PickedFile {
    pub name: String,
    pub size: u64,
    /// 内容 Base64（不带 data: 前缀）
    pub base64: String,
}

/// 系统「打开文件」对话框：读出文件名/大小/内容。取消返回 None。
#[tauri::command]
pub async fn pick_any_file(
    app: tauri::AppHandle,
    image_only: bool,
) -> CmdResult<Option<PickedFile>> {
    let picked = tauri::async_runtime::spawn_blocking(move || {
        use tauri_plugin_dialog::DialogExt;
        let mut dlg = app.dialog().file();
        if image_only {
            dlg = dlg.add_filter("图片", &["png", "jpg", "jpeg", "gif", "bmp", "webp"]);
        }
        dlg.blocking_pick_file()
    })
    .await
    .map_err(|e| format!("打开对话框失败：{e}"))?;

    let Some(fp) = picked else {
        return Ok(None); // 用户取消
    };
    let Some(path) = fp.as_path().map(|p| p.to_path_buf()) else {
        return Err("文件路径无效".to_string());
    };
    let meta = std::fs::metadata(&path).map_err(|e| format!("读取文件失败：{e}"))?;
    if meta.len() > PICK_FILE_MAX_BYTES {
        return Err("文件过大，无法读取（上限 16MB）".to_string());
    }
    let bytes = std::fs::read(&path).map_err(|e| format!("读取文件失败：{e}"))?;
    let name = path
        .file_name()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_default();
    use base64::Engine as _;
    Ok(Some(PickedFile {
        name,
        size: bytes.len() as u64,
        base64: base64::engine::general_purpose::STANDARD.encode(&bytes),
    }))
}

/// 截取整个虚拟屏幕（多显示器并集）为 PNG，返回 Base64。用于「截图识别」二维码。
#[tauri::command]
pub async fn capture_screen_png() -> CmdResult<String> {
    tauri::async_runtime::spawn_blocking(|| {
        let script = r#"
Add-Type -AssemblyName System.Windows.Forms,System.Drawing
$b=[System.Windows.Forms.SystemInformation]::VirtualScreen
$bmp=New-Object System.Drawing.Bitmap $b.Width,$b.Height
$g=[System.Drawing.Graphics]::FromImage($bmp)
$g.CopyFromScreen($b.X,$b.Y,0,0,$bmp.Size)
$ms=New-Object System.IO.MemoryStream
$bmp.Save($ms,[System.Drawing.Imaging.ImageFormat]::Png)
$g.Dispose();$bmp.Dispose()
[Convert]::ToBase64String($ms.ToArray())
"#;
        let mut cmd = std::process::Command::new("powershell");
        cmd.args([
            "-NoProfile",
            "-NonInteractive",
            "-WindowStyle",
            "Hidden",
            "-Command",
            script,
        ]);
        // 不闪黑窗（CREATE_NO_WINDOW）
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(0x0800_0000);
        }
        let out = cmd.output().map_err(|e| format!("调用截图命令失败：{e}"))?;
        if !out.status.success() {
            let err = String::from_utf8_lossy(&out.stderr);
            return Err(format!("截图失败：{}", err.trim()));
        }
        let text = String::from_utf8_lossy(&out.stdout).trim().to_string();
        if text.is_empty() {
            return Err("截图失败：没有输出".to_string());
        }
        Ok(text)
    })
    .await
    .map_err(|e| format!("截图任务失败：{e}"))?
}

// ---------------------------------------------------------------- 备份

#[tauri::command]
pub fn backup_create(state: State<AppState>) -> CmdResult<BackupInfo> {
    let mut inner = state.inner.lock().map_err(|_| LOCK_BROKEN)?;
    let (file, name) = {
        let cur = inner.current.as_ref().ok_or(NO_OPEN_VAULT)?;
        (
            inner.store.vault_file(&cur.meta),
            cur.container.vault.name.clone(),
        )
    };
    let mgr = BackupManager::new(&inner.backups_dir()).map_err(err)?;
    let info = mgr.backup(&file, &name).map_err(err)?;
    let _ = mgr.prune(10);
    // 对齐手机端 backupNow()：记录 lastBackupAt 并落盘
    inner.settings.last_backup_at = now_ms();
    inner.persist_settings()?;
    Ok(info)
}

#[tauri::command]
pub fn backup_list(state: State<AppState>) -> CmdResult<Vec<BackupInfo>> {
    let inner = state.inner.lock().map_err(|_| LOCK_BROKEN)?;
    // 合并"安装目录 backup"与数据目录下的 backups（调试构建固定用后者）
    let mut all: Vec<BackupInfo> = Vec::new();
    for dir in [inner.backups_dir(), inner.data_root.join("backups")] {
        if !dir.exists() {
            continue;
        }
        if let Ok(mgr) = BackupManager::new(&dir) {
            if let Ok(list) = mgr.list() {
                for b in list {
                    if !all.iter().any(|x| x.path == b.path) {
                        all.push(b);
                    }
                }
            }
        }
    }
    all.sort_by_key(|b| std::cmp::Reverse(b.created_at));
    Ok(all)
}

/// 用备份覆盖（同 id 库）或按新库导入（id 已不存在）。
#[tauri::command]
pub fn backup_restore(state: State<AppState>, path: String, password: String) -> CmdResult<Vault> {
    let mut inner = state.inner.lock().map_err(|_| LOCK_BROKEN)?;
    let path = inner.checked_backup_path(&path)?;
    let bytes = fs::read(&path).map_err(err)?;
    // 只接受当前实现能识别的容器；无法识别就明确报错，不做猜测性解析。
    let container = VaultContainer::open(&bytes, &password)
        .map_err(|e| format!("备份文件无法读取，无法恢复：{e}"))?;
    let existing = inner
        .store
        .list()
        .map_err(err)?
        .into_iter()
        .find(|m| m.id == container.vault.id);
    match existing {
        Some(meta) => {
            let mut c = container;
            inner.store.save(&mut c, &meta).map_err(err)?;
            let vault = c.vault.clone();
            inner.mark_last_vault(&meta.id);
            inner.set_current(CurrentVault {
                container: c,
                meta,
                password,
            });
            Ok(vault)
        }
        None => {
            let name = container.vault.name.clone();
            let (c, meta) = inner
                .store
                .create_from_vault(container.vault.clone(), &password)
                .map_err(err)?;
            let vault = c.vault.clone();
            let _ = name;
            inner.mark_last_vault(&meta.id);
            inner.set_current(CurrentVault {
                container: c,
                meta,
                password,
            });
            Ok(vault)
        }
    }
}

#[tauri::command]
pub fn backup_delete(state: State<AppState>, path: String) -> CmdResult<()> {
    let inner = state.inner.lock().map_err(|_| LOCK_BROKEN)?;
    let path = inner.checked_backup_path(&path)?;
    fs::remove_file(&path).map_err(err)
}

// ---------------------------------------------------------------- 设置

#[tauri::command]
pub fn get_settings(state: State<AppState>) -> CmdResult<AppSettings> {
    let inner = state.inner.lock().map_err(|_| LOCK_BROKEN)?;
    Ok(inner.settings.clone())
}

#[tauri::command]
pub fn set_settings(state: State<AppState>, settings: AppSettings) -> CmdResult<()> {
    let mut inner = state.inner.lock().map_err(|_| LOCK_BROKEN)?;
    inner.settings = settings;
    inner.persist_settings()
}

// ---------------------------------------------------------------- WebDAV 同步

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SyncSummary {
    pub direction: String,
    pub conflicts: i32,
    pub message: String,
}

fn to_summary(r: &SyncResult) -> SyncSummary {
    let direction = serde_json::to_value(r.direction)
        .ok()
        .and_then(|v| v.as_str().map(String::from))
        .unwrap_or_default();
    SyncSummary {
        direction,
        conflicts: r.conflicts,
        message: r.message.clone(),
    }
}

#[tauri::command]
pub async fn webdav_test_connection(config: WebDavConfig) -> CmdResult<String> {
    let client = WebDavClient::new(config).map_err(err)?;
    client.test().await.map_err(err)?;
    Ok("连接成功".to_string())
}

/// 列出云端密码库（只读 WebDAV 清单 MySafePass-index.json）。
#[tauri::command]
pub async fn webdav_list_cloud(config: WebDavConfig) -> CmdResult<Vec<CloudVaultEntry>> {
    let client = WebDavClient::new(config.clone()).map_err(err)?;
    let bytes = client
        .get_limited(
            &config.manifest_path(),
            crate::sp::webdav::MAX_MANIFEST_BYTES,
        )
        .await
        .map_err(err)?;
    Ok(bytes
        .map(|b| CloudManifest::parse(Some(&String::from_utf8_lossy(&b))).vaults)
        .unwrap_or_default())
}

/// 下载指定云端密码库的密文（Base64），供前端用主密码导入并切换。
#[tauri::command]
pub async fn webdav_get_vault(config: WebDavConfig, key: String) -> CmdResult<Option<String>> {
    if !crate::sp::cloud::is_valid_cloud_key(&key) {
        return Err("云端库标识无效".to_string());
    }
    let client = WebDavClient::new(config.clone()).map_err(err)?;
    let bytes = client.get(&config.remote_path(&key)).await.map_err(err)?;
    Ok(bytes.map(|b| {
        use base64::Engine as _;
        base64::engine::general_purpose::STANDARD.encode(b)
    }))
}

/// 删除云端密码库：删除密文文件并从清单中移除该条目（用于改名后清理原键）。
#[tauri::command]
pub async fn webdav_delete_cloud(config: WebDavConfig, key: String) -> CmdResult<()> {
    if !crate::sp::cloud::is_valid_cloud_key(&key) {
        return Err("云端库标识无效".to_string());
    }
    let client = WebDavClient::new(config.clone()).map_err(err)?;
    client
        .delete(&config.remote_path(&key))
        .await
        .map_err(err)?;
    // 清单只读当前名；读不到/没有条目就不写，绝不用空清单覆盖云端。
    let Some(bytes) = client
        .get_limited(
            &config.manifest_path(),
            crate::sp::webdav::MAX_MANIFEST_BYTES,
        )
        .await
        .map_err(err)?
    else {
        return Ok(());
    };
    let mut manifest = CloudManifest::parse(Some(&String::from_utf8_lossy(&bytes)));
    if manifest.vaults.iter().any(|e| e.key == key) {
        manifest.remove(&key);
        client
            .put(&config.manifest_path(), manifest.to_json().as_bytes())
            .await
            .map_err(err)?;
    }
    Ok(())
}

/// 云端稳定键：只由库的**内容密钥**决定（改名不变）。
#[tauri::command]
pub fn cloud_key(state: State<AppState>) -> CmdResult<String> {
    let content_key = {
        let inner = state.inner.lock().map_err(|_| LOCK_BROKEN)?;
        inner
            .current
            .as_ref()
            .map(|c| c.container.vault.content_key.clone())
            .unwrap_or_default()
    };
    crate::sp::cloud::key_for_content(&content_key)
        .ok_or_else(|| "当前密码库缺少有效内容密钥，无法同步".to_string())
}

/// 同步缓存用的键：与云端文件名同源，只由内容密钥决定，改名不影响。
fn cloud_cache_key(vault: &Vault) -> Option<String> {
    crate::sp::cloud::key_for_content(&vault.content_key)
}

fn build_engine(inner: &AppStateInner, config: &WebDavConfig) -> CmdResult<SyncEngine> {
    let cur = inner.current.as_ref().ok_or(NO_OPEN_VAULT)?;
    let client = WebDavClient::new(config.clone()).map_err(err)?;
    let cache_key = cloud_cache_key(&cur.container.vault)
        .ok_or_else(|| "当前密码库缺少有效内容密钥，无法同步".to_string())?;
    let cache = inner
        .sync_cache
        .get(&cache_key)
        .cloned()
        .unwrap_or_default();
    SyncEngine::new(
        client,
        config.clone(),
        &cur.container.vault.content_key,
        cache,
    )
    .map_err(err)
}

async fn run_sync(
    state: State<'_, AppState>,
    config: WebDavConfig,
    strategy: Option<ConflictStrategy>,
    pull: bool,
) -> CmdResult<SyncSummary> {
    // 单飞：抢不到闸门说明已经有一次同步在跑，直接回「正在同步中」，
    // 而不是让第二个任务去 take 已被拿走的 current、撞出「请先解锁一个密码库」。
    let _gate = SyncGate::acquire(&state.sync_busy)?;
    // 引擎构建（需要引用 current），随后把 current 整体取出，await 期间不碰锁。
    // 同时记下世代：await 期间用户若锁定或换库会递增它，结束时据此决定是否写回。
    let (mut engine, cur, epoch_at_start) = {
        let mut inner = state.inner.lock().map_err(|_| LOCK_BROKEN)?;
        let engine = build_engine(&inner, &config)?;
        let epoch_at_start = inner.current_epoch;
        let cur = inner.current.take().ok_or(NO_OPEN_VAULT)?;
        (engine, cur, epoch_at_start)
    };
    let password = cur.password.clone();
    let CurrentVault {
        container,
        meta,
        password: _,
    } = cur;
    let outcome = if pull {
        engine.pull_remote(container, &password).await
    } else {
        engine
            .sync(
                container,
                &password,
                strategy.unwrap_or(ConflictStrategy::Merge),
            )
            .await
    };
    let mut inner = state.inner.lock().map_err(|_| LOCK_BROKEN)?;
    match outcome {
        Ok(result) => {
            let summary = to_summary(&result);
            // 同名冲突：云端没有写入任何东西，本地也不要保存（容器里的 lastSyncedAt
            // 只是临时值），原样留着等用户改名后再同步。
            if result.direction == SyncDirection::NameConflict {
                inner.restore_after_sync(
                    epoch_at_start,
                    CurrentVault {
                        container: result.container,
                        meta,
                        password,
                    },
                );
                return Ok(summary);
            }
            let mut restored = CurrentVault {
                container: result.container,
                meta,
                password,
            };
            inner
                .store
                .save(&mut restored.container, &restored.meta)
                .map_err(err)?;
            // 记下这次的版本指纹与内容指纹，下次同步先用 HEAD 比对再决定要不要下载
            if let Some(key) = cloud_cache_key(&restored.container.vault) {
                inner.sync_cache.insert(key.clone(), engine.cache_entry());
                inner.persist_sync_cache();
                // 记下云端键：以后判断"云端这个库是不是本机这个库"只看键，不看名字
                if restored.meta.cloud_key != key {
                    restored.meta.cloud_key = key;
                    let _ = inner.store.update_meta(&restored.meta);
                }
            }
            inner.restore_after_sync(epoch_at_start, restored);
            Ok(summary)
        }
        Err(e) => {
            // 容器已被引擎消费，但同步失败时本地文件没有改动——重新打开恢复解锁状态。
            // 若期间用户已锁定或换库，restore_after_sync 会丢弃这份恢复。
            match inner.store.open(&meta, &password) {
                Ok(c) => inner.restore_after_sync(
                    epoch_at_start,
                    CurrentVault {
                        container: c,
                        meta,
                        password,
                    },
                ),
                Err(_) => drop_current(&mut inner),
            }
            Err(e.to_string())
        }
    }
}

#[tauri::command]
pub async fn webdav_sync(
    state: State<'_, AppState>,
    config: WebDavConfig,
    strategy: Option<ConflictStrategy>,
) -> CmdResult<SyncSummary> {
    run_sync(state, config, strategy, false).await
}

#[tauri::command]
pub async fn webdav_pull(
    state: State<'_, AppState>,
    config: WebDavConfig,
) -> CmdResult<SyncSummary> {
    run_sync(state, config, None, true).await
}

/// 「云端已删除」弹窗里的"恢复到云端"：无条件把本地库推上去并维护清单。
#[tauri::command]
pub async fn webdav_restore_to_cloud(
    state: State<'_, AppState>,
    config: WebDavConfig,
) -> CmdResult<SyncSummary> {
    // 与 run_sync 共用同一把闸门：它也 take current，和普通同步撞在一起同样会互相踩。
    let _gate = SyncGate::acquire(&state.sync_busy)?;
    let (mut engine, cur, epoch_at_start) = {
        let mut inner = state.inner.lock().map_err(|_| LOCK_BROKEN)?;
        let engine = build_engine(&inner, &config)?;
        let epoch_at_start = inner.current_epoch;
        let cur = inner.current.take().ok_or(NO_OPEN_VAULT)?;
        (engine, cur, epoch_at_start)
    };
    let CurrentVault {
        container,
        meta,
        password,
    } = cur;
    let outcome = engine.restore_to_cloud(container).await;
    let mut inner = state.inner.lock().map_err(|_| LOCK_BROKEN)?;
    match outcome {
        Ok(result) => {
            let summary = to_summary(&result);
            let mut restored = CurrentVault {
                container: result.container,
                meta,
                password,
            };
            inner
                .store
                .save(&mut restored.container, &restored.meta)
                .map_err(err)?;
            if let Some(key) = cloud_cache_key(&restored.container.vault) {
                inner.sync_cache.insert(key.clone(), engine.cache_entry());
                inner.persist_sync_cache();
                // 记下云端键：以后判断"云端这个库是不是本机这个库"只看键，不看名字
                if restored.meta.cloud_key != key {
                    restored.meta.cloud_key = key;
                    let _ = inner.store.update_meta(&restored.meta);
                }
            }
            inner.restore_after_sync(epoch_at_start, restored);
            Ok(summary)
        }
        Err(e) => {
            match inner.store.open(&meta, &password) {
                Ok(c) => inner.restore_after_sync(
                    epoch_at_start,
                    CurrentVault {
                        container: c,
                        meta,
                        password,
                    },
                ),
                Err(_) => drop_current(&mut inner),
            }
            Err(e.to_string())
        }
    }
}

/// 自动拉取：只做 HEAD 比对，云端没变化时不下载整库（对齐 Android pullIfRemoteChanged）。
/// 返回 Some(summary) 表示检测到云端变化并已按“本地修改优先”静默同步。
#[tauri::command]
pub async fn webdav_pull_if_changed(
    state: State<'_, AppState>,
    config: WebDavConfig,
) -> CmdResult<Option<SyncSummary>> {
    if !config.is_configured() {
        return Ok(None);
    }
    let (key, last_synced, interval, cached_rev, cached_size) = {
        let inner = state.inner.lock().map_err(|_| LOCK_BROKEN)?;
        let cur = match inner.current.as_ref() {
            Some(c) => c,
            None => return Ok(None),
        };
        let key = match cloud_cache_key(&cur.container.vault) {
            Some(key) => key,
            None => return Ok(None),
        };
        let cached = inner.sync_cache.get(&key);
        (
            key,
            cur.container.vault.last_synced_at,
            inner.settings.pull_interval_seconds,
            cached.and_then(|c| c.rev.clone()),
            cached
                .map(|c| c.rev.as_ref().map(|r| r.size).unwrap_or(0))
                .unwrap_or(0),
        )
    };
    if interval <= 0 {
        return Ok(None);
    }
    // 自适应间隔：库越大，检查越稀（坚果云免费版 600 次 / 30 分钟、下载 3 GB / 月）。
    // 8.9 MB 的库 ≈ 4.5 分钟一次；小库保持用户设置的 60 秒。
    let size_mb = cached_size.max(0) as f64 / 1_048_576.0;
    let adaptive = (30.0 * size_mb).clamp(60.0, 900.0) as i64;
    let effective = i64::from(interval).max(adaptive);
    let now = now_ms();
    {
        // 限流（坚果云免费版 600 次 / 30 分钟）：先记时间再发请求
        let mut inner = state.inner.lock().map_err(|_| LOCK_BROKEN)?;
        if now - inner.last_pull_check_at < effective * 1_000 {
            return Ok(None);
        }
        inner.last_pull_check_at = now;
    }
    let client = WebDavClient::new(config.clone()).map_err(err)?;
    // 云端文件名与库名无关：由内容密钥派生（改名/换服务器都不会变）
    let path = config.remote_path(&key);
    let stat = client.stat(&path).await.map_err(err)?;
    let changed = match stat {
        // 云端文件不存在：可能被别处删除，交给同步引擎判断（会给出 RemoteDeleted）
        None => true,
        Some(s) => {
            let mtime = s.last_modified as i64;
            let changed = match cached_rev.as_ref() {
                // 有版本指纹时直接比 ETag（最准，不受服务器时间精度影响）
                Some(rev) => !rev.matches(&s),
                None => {
                    let inner = state.inner.lock().map_err(|_| LOCK_BROKEN)?;
                    if mtime <= 0 {
                        // 服务器没给 Last-Modified，只能保守地认为有变化
                        true
                    } else if inner.last_remote_mtime <= 0 {
                        // 首次检查：比本机上次同步时间新才算有更新
                        mtime > last_synced
                    } else {
                        mtime != inner.last_remote_mtime
                    }
                }
            };
            {
                let mut inner = state.inner.lock().map_err(|_| LOCK_BROKEN)?;
                inner.last_remote_mtime = mtime;
            }
            changed
        }
    };
    if !changed {
        return Ok(None);
    }
    // 确有变化 → 静默同步，策略用「合并」而不是「本地覆盖云端」：
    // 两端都改过时 KEEP_LOCAL 会把对端改动整片盖掉，与手机端 doSync 默认的 MERGE 相反，
    // 也违反「不按时间戳挑赢家、两侧都合并」。撞上正在进行的同步就静默跳过，下次轮询再试。
    let summary = match run_sync(state.clone(), config, None, false).await {
        Ok(s) => s,
        Err(e) if e == SYNC_BUSY => return Ok(None),
        Err(e) => return Err(e),
    };
    // 同步后服务器时间会变，重新记录，避免下一次把自己刚上传的当成远端更新
    if let Ok(Some(s2)) = client.stat(&path).await {
        let mut inner = state.inner.lock().map_err(|_| LOCK_BROKEN)?;
        inner.last_remote_mtime = s2.last_modified as i64;
    }
    Ok(Some(summary))
}

// ---------------------------------------------------------------- 更新检查（对齐手机端 AboutScreen）

/// 更新信息
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateInfo {
    pub current: String,
    pub latest: String,
    pub has_update: bool,
    pub url: String,
    pub asset_url: String,
    pub asset_size: u64,
    pub notes: String,
    /// 命中的更新渠道（Gitee / GitHub）
    pub channel: String,
}

/// 版本比较：按段取前导数字（对齐 Android 的 `GitHubUpdater.numbers()`）。
/// 多段、预发布后缀都能正确处理，1.1.10 不会被当成 1.1.1。
fn version_numbers(v: &str) -> Vec<u32> {
    let clean = v.trim().trim_start_matches(['v', 'V']);
    let mut numbers = Vec::new();
    for part in clean.split(['.', '-', '+', ' ']) {
        let digits: String = part
            .trim()
            .trim_start_matches(|c: char| c.is_ascii_alphabetic())
            .chars()
            .take_while(|c| c.is_ascii_digit())
            .collect();
        // 遇到 beta / rc 之类预发布标识就停止，后续构建号不参与版本高低比较。
        match digits.parse::<u32>() {
            Ok(n) => numbers.push(n),
            Err(_) => break,
        }
    }
    numbers
}

fn version_is_newer(candidate: &str, current: &str) -> bool {
    let a = version_numbers(candidate);
    let b = version_numbers(current);
    let size = a.len().max(b.len());
    for i in 0..size {
        let l = a.get(i).copied().unwrap_or(0);
        let r = b.get(i).copied().unwrap_or(0);
        if l != r {
            return l > r;
        }
    }
    false
}

/// 把 Unix 时间戳格式成本地的「月-日 时:分」，用于限流提示里的重试时间
fn format_unix_local(ts: i64) -> String {
    use chrono::{Local, TimeZone};
    match Local.timestamp_opt(ts, 0).single() {
        Some(t) => t.format("%m-%d %H:%M").to_string(),
        None => "稍后".to_string(),
    }
}

/// 桌面版 Release 仓库（推送后即可用；未发布时返回可读错误）
const UPDATE_REPO: &str = "yaoahos/MySafePassDesktop";

/// 更新渠道；Gitee 为国内默认，GitHub 作为备用与自动回退。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum UpdateChannel {
    Gitee,
    GitHub,
}

impl UpdateChannel {
    fn from_key(key: &str) -> Self {
        if key.eq_ignore_ascii_case("github") {
            Self::GitHub
        } else {
            Self::Gitee
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Gitee => "Gitee",
            Self::GitHub => "GitHub",
        }
    }

    fn api(self) -> String {
        match self {
            Self::Gitee => format!("https://gitee.com/api/v5/repos/{UPDATE_REPO}/releases/latest"),
            Self::GitHub => format!("https://api.github.com/repos/{UPDATE_REPO}/releases/latest"),
        }
    }

    fn page_base(self) -> &'static str {
        match self {
            Self::Gitee => "https://gitee.com/yaoahos/MySafePassDesktop",
            Self::GitHub => "https://github.com/yaoahos/MySafePassDesktop",
        }
    }

    /// 首选渠道排最前，其余按国内优先顺序兜底。
    fn ordered_from(self) -> Vec<Self> {
        let other = match self {
            Self::Gitee => Self::GitHub,
            Self::GitHub => Self::Gitee,
        };
        vec![self, other]
    }
}

/// 检查更新失败的原因。所有面向用户的文案都从这里出：
/// 将来换更新源（GitHub → 自建地址 / 对象存储）时只改这个类型，前端不用动。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum UpdateFailure {
    /// 被更新服务限流；能拿到重置时间时告诉用户几点之后可以再试
    RateLimited(Option<i64>),
    Connect,
    Timeout,
    Unavailable,
    BadPayload,
    NoRelease,
}

impl UpdateFailure {
    fn text(self) -> String {
        match self {
            UpdateFailure::RateLimited(Some(ts)) => {
                format!("更新检查已被限制，请在 {} 后再试", format_unix_local(ts))
            }
            UpdateFailure::RateLimited(None) => "更新检查已被限制，请稍后再试".to_string(),
            UpdateFailure::Connect => "连接不上更新服务，请检查网络或代理".to_string(),
            UpdateFailure::Timeout => "更新服务响应太慢，请检查网络或代理".to_string(),
            UpdateFailure::Unavailable => "更新服务暂时不可用，请稍后再试".to_string(),
            UpdateFailure::BadPayload => "更新服务返回内容异常，请稍后再试".to_string(),
            UpdateFailure::NoRelease => "还没有可更新的版本".to_string(),
        }
    }
}

/// Release 安装包资产：地址、字节数、GitHub 提供的 SHA-256 digest。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
struct InstallerAsset {
    url: String,
    size: u64,
    digest: String,
}

/// 从 Release 资产里挑安装包：只接受本项目的 NSIS 安装包名。
///
/// 不能只按 `.exe` 后缀选第一个——同一 Release 里若混入同名模式的其它 EXE，
/// 会装错东西。精确限定 `MySafePass_*_setup.exe` 命名（MSI 也已停发）。
fn pick_installer_asset(assets: Option<&Vec<serde_json::Value>>) -> InstallerAsset {
    assets
        .and_then(|arr| {
            arr.iter().find_map(|a| {
                let name = a.get("name").and_then(|v| v.as_str()).unwrap_or("");
                let lower = name.to_ascii_lowercase();
                if !lower.starts_with("mysafepass_") || !lower.ends_with("-setup.exe") {
                    return None;
                }
                let url = a
                    .get("browser_download_url")
                    .and_then(|u| u.as_str())
                    .unwrap_or("");
                if !url.starts_with("https://") {
                    return None;
                }
                let digest = a
                    .get("digest")
                    .and_then(|d| d.as_str())
                    .unwrap_or("")
                    .to_string();
                Some(InstallerAsset {
                    url: url.to_string(),
                    size: a.get("size").and_then(|s| s.as_u64()).unwrap_or(0),
                    digest,
                })
            })
        })
        .unwrap_or_default()
}

/// Gitee / GitHub 白名单域名。下载时每一跳重定向都要复核，不能只看初始 URL。
///
/// `gitee.com` 的 releases/download 会 302 到 `attach_files`，再 302 到
/// `foruda.gitee.com`；`github.com` 会 302 到 `release-assets.githubusercontent.com`。
fn update_host_allowed(url: &str) -> bool {
    let Some(rest) = url.strip_prefix("https://") else {
        return false;
    };
    let host = rest.split(['/', '?', '#']).next().unwrap_or("");
    [
        "github.com",
        "objects.githubusercontent.com",
        "github-releases.githubusercontent.com",
        "release-assets.githubusercontent.com",
        "gitee.com",
        "api.gitee.com",
        "foruda.gitee.com",
    ]
    .iter()
    .any(|allowed| host.eq_ignore_ascii_case(allowed))
}

/// GitHub Release 的 `digest` 形如 `sha256:<64 位小写十六进制>`。
fn sha256_from_digest(digest: &str) -> Option<String> {
    let hex = digest.strip_prefix("sha256:")?;
    if hex.len() != 64 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    Some(hex.to_ascii_lowercase())
}

/// 按渠道顺序取最新 Release 元数据；首选渠道无发布或没有可用安装包时自动回退。
/// 检查更新与下载共用同一来源，下载命令绝不信任前端传入的地址。
async fn fetch_latest_release(
    client: &reqwest::Client,
    channel: UpdateChannel,
) -> CmdResult<(serde_json::Value, UpdateChannel)> {
    let mut last_err = UpdateFailure::NoRelease.text();
    for ch in channel.ordered_from() {
        match fetch_one_release(client, ch).await {
            Ok(body) => {
                let asset = pick_installer_asset(body.get("assets").and_then(|v| v.as_array()));
                if asset.url.is_empty() || !update_host_allowed(&asset.url) {
                    last_err = "这个版本没有可用的安装包".to_string();
                    continue;
                }
                return Ok((body, ch));
            }
            Err(e) => last_err = e,
        }
    }
    Err(last_err)
}

async fn fetch_one_release(
    client: &reqwest::Client,
    channel: UpdateChannel,
) -> CmdResult<serde_json::Value> {
    let url = channel.api();
    // 网络抖动重试两次；限流与 4xx/5xx 不重试，避免白白消耗配额
    let mut last_err = UpdateFailure::Connect;
    let mut resp = None;
    for attempt in 1..=3u32 {
        match client.get(&url).send().await {
            Ok(r) => {
                resp = Some(r);
                break;
            }
            Err(e) => {
                last_err = if e.is_timeout() {
                    UpdateFailure::Timeout
                } else {
                    UpdateFailure::Connect
                };
                if attempt < 3 {
                    tokio::time::sleep(std::time::Duration::from_millis(700 * attempt as u64))
                        .await;
                }
            }
        }
    }
    let mut resp = resp.ok_or_else(|| last_err.text())?;
    let status = resp.status();
    if status == reqwest::StatusCode::NOT_FOUND {
        return Err(UpdateFailure::NoRelease.text());
    }
    // 403/429 是限流，不是用户网络问题；有重置时间就说清楚几点能再试
    if status == reqwest::StatusCode::FORBIDDEN || status == reqwest::StatusCode::TOO_MANY_REQUESTS
    {
        let reset = resp
            .headers()
            .get("x-ratelimit-reset")
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.trim().parse::<i64>().ok());
        return Err(UpdateFailure::RateLimited(reset).text());
    }
    if !status.is_success() {
        // 不回显服务端响应体：内容不可信，且可能被代理改写成大段 HTML。
        return Err(UpdateFailure::Unavailable.text());
    }
    const MAX_RELEASE_JSON_BYTES: usize = 4 * 1024 * 1024;
    if resp
        .content_length()
        .is_some_and(|len| len > MAX_RELEASE_JSON_BYTES as u64)
    {
        return Err(UpdateFailure::BadPayload.text());
    }
    let mut body = Vec::new();
    while let Some(chunk) = resp
        .chunk()
        .await
        .map_err(|_| UpdateFailure::BadPayload.text())?
    {
        if body.len() + chunk.len() > MAX_RELEASE_JSON_BYTES {
            return Err(UpdateFailure::BadPayload.text());
        }
        body.extend_from_slice(&chunk);
    }
    serde_json::from_slice(&body).map_err(|_| UpdateFailure::BadPayload.text())
}

/// 版本号只信 Cargo manifest，前端硬编码会随版本发布逐渐失真。
#[tauri::command]
pub fn app_version() -> String {
    env!("CARGO_PKG_VERSION").to_string()
}

#[tauri::command]
pub async fn check_update(state: State<'_, AppState>) -> CmdResult<UpdateInfo> {
    let channel = {
        let inner = state.inner.lock().map_err(|_| LOCK_BROKEN)?;
        UpdateChannel::from_key(&inner.settings.update_channel)
    };
    let client = reqwest::Client::builder()
        .user_agent("MySafePass-Desktop")
        .timeout(std::time::Duration::from_secs(20))
        .build()
        .map_err(|e| format!("初始化网络失败：{e}"))?;
    let (body, channel) = fetch_latest_release(&client, channel).await?;
    let tag = body
        .get("tag_name")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let html_url = body
        .get("html_url")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let notes = body
        .get("body")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let asset = pick_installer_asset(body.get("assets").and_then(|v| v.as_array()));
    let latest = tag.trim_start_matches(['v', 'V']).to_string();
    let app_version = env!("CARGO_PKG_VERSION").to_string();
    let has_update = version_is_newer(&latest, &app_version);
    Ok(UpdateInfo {
        current: app_version,
        latest,
        has_update,
        // Gitee 的 Release API 不返回 html_url，按渠道拼接发布页。
        url: if html_url.is_empty() {
            format!("{}/releases/tag/{tag}", channel.page_base())
        } else {
            html_url
        },
        asset_url: asset.url,
        asset_size: asset.size,
        notes,
        channel: channel.label().to_string(),
    })
}

/// 下载安装包并启动安装（软件内自更新）。
///
/// 安全链路（缺一不可）：
/// 1. 地址、大小、SHA-256 全部由后端从官方 Release 重新获取，前端传什么都不算；
/// 2. 每一跳重定向都复核 Gitee / GitHub 域名白名单；
/// 3. 流式下载并限额，逐字节算 SHA-256 与 Release 的 digest 比对（GitHub 渠道）；
///    Gitee API 不提供 digest/size，改用域名白名单 + NSIS 命名 + MZ 头 + 体积区间校验；
/// 4. 写入随机独占创建的临时文件后才启动安装。
#[tauri::command]
pub async fn update_download_and_install(state: State<'_, AppState>) -> CmdResult<String> {
    use sha2::Digest;
    use std::io::Write;

    const MAX_INSTALLER_BYTES: u64 = 150 * 1024 * 1024;
    const MIN_INSTALLER_BYTES: u64 = 512 * 1024;

    let channel = {
        let inner = state.inner.lock().map_err(|_| LOCK_BROKEN)?;
        UpdateChannel::from_key(&inner.settings.update_channel)
    };
    let api_client = reqwest::Client::builder()
        .user_agent("MySafePass-Desktop")
        .timeout(std::time::Duration::from_secs(20))
        .build()
        .map_err(|e| format!("初始化网络失败：{e}"))?;
    let (body, channel) = fetch_latest_release(&api_client, channel).await?;
    let asset = pick_installer_asset(body.get("assets").and_then(|v| v.as_array()));
    if asset.url.is_empty() {
        return Err("这个版本没有可用的安装包".to_string());
    }
    let expected_hash = sha256_from_digest(&asset.digest);
    if channel == UpdateChannel::GitHub && expected_hash.is_none() {
        return Err("更新源未提供安装包校验值，已取消安装；请到下载页手动安装".to_string());
    }
    let expected_size = (asset.size > 0).then_some(asset.size);
    if expected_size.is_some_and(|size| size > MAX_INSTALLER_BYTES) {
        return Err("安装包大小信息异常，已取消安装".to_string());
    }

    let redirect_policy = reqwest::redirect::Policy::custom(|attempt| {
        if update_host_allowed(attempt.url().as_str()) {
            attempt.follow()
        } else {
            attempt.error("安装包下载地址被重定向到不受信任的主机")
        }
    });
    let client = reqwest::Client::builder()
        .user_agent("MySafePass-Desktop")
        .timeout(std::time::Duration::from_secs(300))
        .redirect(redirect_policy)
        .build()
        .map_err(|e| format!("无法初始化网络：{e}"))?;
    let mut resp = client
        .get(&asset.url)
        .send()
        .await
        .map_err(|e| format!("下载失败：{e}"))?;
    if !resp.status().is_success() {
        return Err(format!("下载失败（HTTP {}）", resp.status().as_u16()));
    }

    // 随机子目录 + create_new：避免固定路径的符号链接/TOCTOU 与上次残留被覆盖。
    let dir = std::env::temp_dir().join(format!("MySafePass-update-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir(&dir).map_err(|e| format!("创建临时目录失败：{e}"))?;
    let raw_name = asset
        .url
        .rsplit('/')
        .next()
        .unwrap_or("MySafePass-setup.exe")
        .to_ascii_lowercase();
    let name: String = raw_name
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_'))
        .collect();
    if !name.ends_with("-setup.exe") || name.len() > 128 {
        let _ = std::fs::remove_dir(&dir);
        return Err("安装包格式不支持".to_string());
    }
    let path = dir.join(&name);
    let mut file = match std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&path)
    {
        Ok(f) => f,
        Err(e) => {
            let _ = std::fs::remove_dir(&dir);
            return Err(format!("创建安装包失败：{e}"));
        }
    };

    let mut hasher = sha2::Sha256::new();
    let mut total: u64 = 0;
    while let Some(chunk) = resp
        .chunk()
        .await
        .map_err(|e| format!("读取安装包失败：{e}"))?
    {
        total = total.saturating_add(chunk.len() as u64);
        if total > MAX_INSTALLER_BYTES || expected_size.is_some_and(|size| total > size) {
            drop(file);
            let _ = std::fs::remove_dir_all(&dir);
            return Err("安装包大小异常，已取消安装".to_string());
        }
        hasher.update(&chunk);
        if let Err(e) = file.write_all(&chunk) {
            drop(file);
            let _ = std::fs::remove_dir_all(&dir);
            return Err(format!("写入安装包失败：{e}"));
        }
    }
    if let Err(e) = file.flush().and_then(|_| file.sync_all()) {
        drop(file);
        let _ = std::fs::remove_dir_all(&dir);
        return Err(format!("写入安装包失败：{e}"));
    }
    drop(file);

    let actual_hash = format!("{:x}", hasher.finalize());
    let head = std::fs::read(&path).map_err(|e| format!("读取安装包失败：{e}"))?;
    let valid = total >= MIN_INSTALLER_BYTES
        && head.starts_with(b"MZ")
        && head.len() as u64 >= MIN_INSTALLER_BYTES
        && expected_size.is_none_or(|size| total == size)
        && expected_hash.as_deref().is_none_or(|hash| actual_hash == hash);
    if !valid {
        let _ = std::fs::remove_dir_all(&dir);
        return Err("安装包校验失败，已取消安装".to_string());
    }

    if let Err(e) = std::process::Command::new(&path).spawn() {
        let _ = std::fs::remove_dir_all(&dir);
        return Err(format!("启动安装程序失败：{e}"));
    }
    Ok(path.to_string_lossy().to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sp::model::Field;

    #[test]
    fn installer_asset_only_accepts_exe() {
        use serde_json::json;

        // 只接受本项目的 NSIS 命名；MSI、随便一个 evil.exe 都不能选。
        let mixed = vec![
            json!({"name": "old.msi", "browser_download_url": "https://x/releases/old.msi", "size": 10}),
            json!({"name": "evil.exe", "browser_download_url": "https://x/releases/evil.exe", "size": 20}),
            json!({"name": "MySafePass_1.0.0_x64-setup.exe", "browser_download_url": "https://x/releases/setup.exe", "size": 30, "digest": "sha256:abc"}),
        ];
        assert_eq!(
            pick_installer_asset(Some(&mixed)),
            InstallerAsset {
                url: "https://x/releases/setup.exe".to_string(),
                size: 30,
                digest: "sha256:abc".to_string(),
            }
        );

        let msi_only = vec![
            json!({"name": "old.msi", "browser_download_url": "https://x/old.msi", "size": 10}),
        ];
        assert_eq!(
            pick_installer_asset(Some(&msi_only)),
            InstallerAsset::default()
        );

        // 大小写不敏感，但 http 地址一律拒绝。
        let upper = vec![
            json!({"name": "MYSAFEPASS_1.0.0_X64-SETUP.EXE", "browser_download_url": "http://x/setup.exe", "size": 30}),
        ];
        assert_eq!(
            pick_installer_asset(Some(&upper)),
            InstallerAsset::default()
        );

        let secure = vec![
            json!({"name": "MySafePass_1.0.0_x64-setup.exe", "browser_download_url": "https://x/setup.exe", "size": 30}),
        ];
        assert_eq!(pick_installer_asset(Some(&secure)).size, 30);

        assert_eq!(pick_installer_asset(None), InstallerAsset::default());
    }

    #[test]
    fn version_compare_handles_two_digit_minor() {
        assert!(version_is_newer("1.1.10", "1.1.9"));
        assert!(!version_is_newer("1.1.9", "1.1.10"));
        assert!(version_is_newer("1.2.0", "1.1.99"));
        assert!(!version_is_newer("1.1.10", "1.1.10"));
        assert!(!version_is_newer("1.1.10-beta.2", "1.1.10"));
    }

    #[test]
    fn update_redirect_host_whitelist() {
        assert!(update_host_allowed("https://github.com/a/b"));
        assert!(update_host_allowed("https://api.gitee.com/api/v5/repos/yaoahos/MySafePassDesktop/releases/latest"));
        assert!(update_host_allowed(
            "https://gitee.com/yaoahos/MySafePassDesktop/releases/download/v1.0.2/MySafePass_1.0.2_x64-setup.exe"
        ));
        assert!(update_host_allowed(
            "https://foruda.gitee.com/attach_file/123/mysafepass_1.0.2_x64-setup.exe?token=abc"
        ));
        assert!(update_host_allowed(
            "https://objects.githubusercontent.com/x"
        ));
        // GitHub 现在把 releases/download 302 到这个域名，缺了它就下载不了
        assert!(update_host_allowed(
            "https://release-assets.githubusercontent.com/github-production-release-asset/1/x?sp=r"
        ));
        assert!(!update_host_allowed("https://evil.example.com/x"));
        assert!(!update_host_allowed("http://gitee.com/x"));
        assert!(!update_host_allowed("https://evilgitee.com/x"));
        assert!(!update_host_allowed("https://gitee.com@evil.example/x"));
        // 形似域名不能混过去
        assert!(!update_host_allowed("https://github.com.evil.example/x"));
    }

    #[test]
    fn update_channel_defaults_to_gitee_and_falls_back() {
        assert_eq!(UpdateChannel::from_key(""), UpdateChannel::Gitee);
        assert_eq!(UpdateChannel::from_key("unknown"), UpdateChannel::Gitee);
        assert_eq!(UpdateChannel::from_key("GITEE"), UpdateChannel::Gitee);
        assert_eq!(UpdateChannel::from_key("GitHub"), UpdateChannel::GitHub);
        assert_eq!(
            UpdateChannel::Gitee.ordered_from(),
            vec![UpdateChannel::Gitee, UpdateChannel::GitHub]
        );
        assert_eq!(
            UpdateChannel::GitHub.ordered_from(),
            vec![UpdateChannel::GitHub, UpdateChannel::Gitee]
        );
        assert!(UpdateChannel::Gitee.api().starts_with("https://gitee.com/api/v5/repos/"));
    }

    #[test]
    fn gitee_installer_asset_without_digest_is_accepted() {
        use serde_json::json;

        let assets = vec![json!({
            "name": "MySafePass_1.0.2_x64-setup.exe",
            "browser_download_url": "https://gitee.com/yaoahos/MySafePassDesktop/releases/download/v1.0.2/MySafePass_1.0.2_x64-setup.exe"
        })];
        let picked = pick_installer_asset(Some(&assets));
        assert!(picked.url.contains("gitee.com"));
        assert_eq!(picked.size, 0);
        assert_eq!(picked.digest, "");
    }

    #[test]
    fn release_digest_must_be_sha256_hex() {
        assert_eq!(
            sha256_from_digest(
                "sha256:99f9006462a9c48fd1dd7a89c9ac1d03c4b84ef020481febae346af6b42bb4bc"
            )
            .as_deref(),
            Some("99f9006462a9c48fd1dd7a89c9ac1d03c4b84ef020481febae346af6b42bb4bc")
        );
        assert_eq!(sha256_from_digest("sha256:abc"), None);
        assert_eq!(sha256_from_digest("md5:abc"), None);
    }

    fn item_with_password(value: &str) -> VaultItem {
        VaultItem {
            id: "item-1".to_string(),
            title: "测试".to_string(),
            fields: vec![Field {
                id: "field-1".to_string(),
                label: "密码".to_string(),
                value: value.to_string(),
                r#type: FieldType::Password,
                sensitive: true,
                history: Vec::new(),
                ..Default::default()
            }],
            ..VaultItem::default()
        }
    }

    #[test]
    fn password_change_appends_previous_value() {
        let old = item_with_password("old-pass");
        let mut new = item_with_password("new-pass");
        record_field_history(&old, &mut new);
        assert_eq!(new.fields[0].history.len(), 1);
        assert_eq!(new.fields[0].history[0].value, "old-pass");
        assert!(new.fields[0].history[0].changed_at > 0);
    }

    #[test]
    fn unchanged_or_empty_value_records_nothing() {
        let old = item_with_password("same");
        let mut new = item_with_password("same");
        record_field_history(&old, &mut new);
        assert!(new.fields[0].history.is_empty());

        let empty_old = item_with_password("");
        let mut filled = item_with_password("filled");
        record_field_history(&empty_old, &mut filled);
        assert!(filled.fields[0].history.is_empty());
    }

    #[test]
    fn history_is_capped_and_skips_adjacent_duplicates() {
        let mut new = item_with_password("v0");
        new.fields[0].history = (0..HISTORY_LIMIT)
            .map(|i| FieldHistoryEntry {
                value: format!("h{i}"),
                changed_at: i as i64,
            })
            .collect();
        let old = item_with_password("previous");
        record_field_history(&old, &mut new);
        assert_eq!(new.fields[0].history.len(), HISTORY_LIMIT);
        assert_eq!(new.fields[0].history[0].value, "previous");

        // 相邻重复不再记录
        let old2 = item_with_password("previous");
        let mut new2 = new.clone();
        record_field_history(&old2, &mut new2);
        assert_eq!(new2.fields[0].history.len(), HISTORY_LIMIT);
    }

    #[test]
    fn imported_labels_keep_color_and_order() {
        let mut vault = Vault::default();
        let color: i32 = 0xFF33_66CCu32 as i32;
        // 新标签：颜色/排序按文件里的来
        let ids = resolve_labels(
            &mut vault,
            vec![LabelSpec {
                name: "工作".to_string(),
                color: Some(color),
                sort_order: Some(3),
            }],
        );
        assert_eq!(ids.len(), 1);
        let created = vault.labels.iter().find(|l| l.name == "工作").unwrap();
        assert_eq!(created.color, color);
        assert_eq!(created.sort_order, 3);

        // 同名标签已存在：沿用库里的 id，不重复创建
        let ids2 = resolve_labels(&mut vault, vec![LabelSpec::named("工作")]);
        assert_eq!(ids2, ids);
        assert_eq!(vault.labels.len(), 1);
    }
}
