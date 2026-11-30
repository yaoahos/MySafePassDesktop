import { invoke } from "@tauri-apps/api/core";
import type {
  AppSettings,
  BackupInfo,
  CloudVaultEntry,
  GeneratorOptions,
  SecurityReport,
  StrengthResult,
  SyncStrategy,
  SyncSummary,
  UpdateInfo,
  Vault,
  VaultItem,
  VaultMeta,
  WebDavConfig,
} from "./types";

// 后端命令层：src-tauri/src/commands.rs（参数名 camelCase，Rust 自动转换）

/**
 * 系统文件对话框打开期间为 true。
 * 「切到后台立即锁定」会把窗口失焦当切后台，必须豁免自己弹的对话框，
 * 否则选个文件回来就被锁了。
 */
export const nativeDialog = { busy: false };
/** 自己发起的窗口动作（截屏取景前最小化、全屏切换）不算切后台，该时刻前豁免自动锁定 */
export const lockSuspend = { until: 0 };

export const listVaults = () => invoke<VaultMeta[]>("list_vaults");

export const createVault = (name: string, password: string) =>
  invoke<VaultMeta>("create_vault", { name, password });

export const openVault = (id: string, password: string) =>
  invoke<Vault>("open_vault", { id, password });

export const closeVault = () => invoke<void>("close_vault");

export const currentVault = () => invoke<Vault | null>("current_vault");

export const deleteVault = (id: string) => invoke<void>("delete_vault", { id });

export const renameVault = (id: string, name: string) =>
  invoke<void>("rename_vault", { id, name });

export const updateVault = (vault: Vault) => invoke<void>("update_vault", { vault });

export const putItem = (item: VaultItem) => invoke<Vault>("put_item", { item });

export const deleteItem = (id: string) => invoke<Vault>("delete_item", { id });

export const deleteFieldHistory = (itemId: string, fieldId: string, index: number) =>
  invoke<Vault>("delete_field_history", { itemId, fieldId, index });

export const changeMasterPassword = (oldPassword: string, newPassword: string) =>
  invoke<void>("change_master_password", { oldPassword, newPassword });

export const importVaultBytes = (
  base64Data: string,
  password: string,
  name: string,
  fromCloud = false,
) => invoke<VaultMeta>("import_vault_bytes", { base64Data, password, name, fromCloud });

export const generatePassword = (options?: GeneratorOptions) =>
  invoke<string>("generate_password", { options });

export const generatePassphrase = (
  wordCount?: number,
  separator?: string,
  capitalize?: boolean,
  includeNumber?: boolean,
) =>
  invoke<string>("generate_passphrase", { wordCount, separator, capitalize, includeNumber });

export const evaluateStrength = (password: string) =>
  invoke<StrengthResult>("evaluate_strength", { password });

export const securityReport = () => invoke<SecurityReport>("security_report");

export const securityReportFull = () => invoke<SecurityReport>("security_report_full");

export const exportCsv = () => invoke<string>("export_csv");

export const exportXml = () => invoke<string>("export_xml");

export const exportVaultJson = () => invoke<string>("export_vault_json");

/** 弹出系统保存对话框并写入（base64 内容，返回实际保存路径；取消返回 null） */
export const saveExport = async (defaultName: string, base64Data: string) => {
  nativeDialog.busy = true;
  try {
    return await invoke<string | null>("save_export", { defaultName, base64Data });
  } finally {
    nativeDialog.busy = false;
  }
};

export const importCsv = (text: string) => invoke<number>("import_csv", { text });

export const importXml = (text: string) =>
  invoke<number>("import_xml", { text });

/** 导入明文 JSON 里的条目到当前密码库（不新建库，对齐手机端「导入条目」） */
export const importJsonItems = (json: string) => invoke<number>("import_json_items", { json });

export const backupCreate = () => invoke<BackupInfo>("backup_create");

export const backupList = () => invoke<BackupInfo[]>("backup_list");

export const backupRestore = (path: string, password: string) =>
  invoke<Vault>("backup_restore", { path, password });

export const backupDelete = (path: string) => invoke<void>("backup_delete", { path });

export const getSettings = () => invoke<AppSettings>("get_settings");

export const setSettings = (settings: AppSettings) => invoke<void>("set_settings", { settings });

export const webdavSync = (config: WebDavConfig, strategy?: SyncStrategy) =>
  invoke<SyncSummary>("webdav_sync", { config, strategy });

export const webdavPull = (config: WebDavConfig) => invoke<SyncSummary>("webdav_pull", { config });

/** 「云端已删除」弹窗里的"恢复到云端"：无条件把本地库重新上传并维护清单 */
export const webdavRestoreToCloud = (config: WebDavConfig) =>
  invoke<SyncSummary>("webdav_restore_to_cloud", { config });

/** 自动拉取：先 HEAD 比对，云端没变化时返回 null（对齐手机端 pullIfRemoteChanged） */
export const webdavPullIfChanged = (config: WebDavConfig) =>
  invoke<SyncSummary | null>("webdav_pull_if_changed", { config });

/** 导出加密备份（.spv，Base64；前端转 Blob 下载，可拷回手机） */
export const exportVaultSpv = () => invoke<string>("export_vault_spv");

/** 云端密码库清单（读取 WebDAV 上的 index 文件） */
export const webdavListCloud = (config: WebDavConfig) =>
  invoke<CloudVaultEntry[]>("webdav_list_cloud", { config });

/** 下载指定云端密码库密文（Base64；找不到返回 null） */
export const webdavGetVault = (config: WebDavConfig, key: string) =>
  invoke<string | null>("webdav_get_vault", { config, key });

/** 删除云端密码库（密文 + 清单条目） */
export const webdavDeleteCloud = (config: WebDavConfig, key: string) =>
  invoke<void>("webdav_delete_cloud", { config, key });

/** 当前库的云端稳定键（只由内容密钥决定，改名不变） */
export const cloudKey = () => invoke<string>("cloud_key");

// ---- 检查更新 / 软件内自更新（对齐手机端 AboutScreen）----

export const getAppVersion = () => invoke<string>("app_version");

export const checkUpdate = () => invoke<UpdateInfo>("check_update");

/** 下载地址与校验值由后端从官方 Release 重新获取，不接受前端传入的 URL。 */
export const updateDownloadAndInstall = () =>
  invoke<string>("update_download_and_install");

// ---- 选文件 / 截图（文件字段、二维码识图，对齐手机端文件选择与扫码）----

export interface PickedFile {
  name: string;
  size: number;
  /** 内容 Base64（不带 data: 前缀） */
  base64: string;
}

/** 系统「打开文件」对话框并读出内容；取消返回 null。imageOnly=true 时只显示图片 */
export const pickAnyFile = async (imageOnly = false) => {
  nativeDialog.busy = true;
  try {
    return await invoke<PickedFile | null>("pick_any_file", { imageOnly });
  } finally {
    nativeDialog.busy = false;
  }
};

/** 截取整个虚拟屏幕（多显示器并集）为 PNG，返回 Base64 */
export const captureScreenPng = () => invoke<string>("capture_screen_png");
