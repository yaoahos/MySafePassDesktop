/** 版本号由后端 Cargo manifest 提供；这里的值仅作 Rust 命令不可用时的显示兜底。 */
import { getAppVersion } from "./api";

export let APP_VERSION = "1.0.1";

export async function syncAppVersion(): Promise<void> {
  try {
    const v = await getAppVersion();
    if (v) APP_VERSION = v;
  } catch {
    // 保留兜底值，不阻断启动
  }
}
