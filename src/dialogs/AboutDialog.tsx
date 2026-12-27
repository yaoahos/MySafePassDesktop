import { useState } from "react";
import { Dialog } from "../components/Dialog";
import { SelectMenu } from "../components/SelectMenu";
import { LicenseDialog } from "./LicenseDialog";
import { checkUpdate, updateDownloadAndInstall } from "../api";
import { openUrl } from "@tauri-apps/plugin-opener";
import type { UpdateInfo } from "../types";
import type { AppCtx } from "../app-context";
import { APP_VERSION } from "../version";

const PROJECT_URL = "https://github.com/yaoahos/MySafePassDesktop";
const RELEASES_URL = "https://github.com/yaoahos/MySafePassDesktop/releases";

export function AboutDialog({ ctx, onClose }: { ctx: AppCtx; onClose: () => void }) {
  const [checking, setChecking] = useState(false);
  const [info, setInfo] = useState<UpdateInfo | null>(null);
  const [status, setStatus] = useState<string>("尚未检查更新");
  const [installing, setInstalling] = useState(false);
  const [showLicenses, setShowLicenses] = useState(false);

  const open = (url: string) => {
    void openUrl(url).catch(() => ctx.notify("链接打开失败，请稍后重试", "error"));
  };

  const check = async () => {
    setChecking(true);
    setStatus("正在检查更新…");
    try {
      const r = await checkUpdate();
      setInfo(r);
      setStatus(
        (r.hasUpdate ? `发现新版本 ${r.latest}` : `已是最新版本（${r.current}）`) +
          (r.channel ? ` · ${r.channel}` : "")
      );
    } catch (e) {
      setInfo(null);
      setStatus(String(e));
    } finally {
      setChecking(false);
    }
  };

  const install = async () => {
    if (!info?.hasUpdate) return;
    if (!info.assetUrl) {
      open(info.url || RELEASES_URL);
      ctx.notify("这个版本没有安装包，已打开下载页", "success");
      return;
    }
    setInstalling(true);
    try {
      await updateDownloadAndInstall();
      ctx.notify("安装包已启动，请按向导完成安装", "success");
    } catch {
      ctx.notify("下载安装包失败，请检查网络后重试", "error");
    } finally {
      setInstalling(false);
    }
  };

  return (
    <>
    <Dialog title="关于 MySafePass" onClose={onClose} width={560}>
      <div className="about-head">
        <img className="about-logo" src="/icon.png" alt="" />
        <div>
          <button className="about-name" onClick={() => open(PROJECT_URL)} title={PROJECT_URL}>
            MySafePass
          </button>
          <div className="muted small">版本 {APP_VERSION} · Windows 桌面版</div>
        </div>
      </div>

      <div className="about-card">
        <div className="about-title">功能范围</div>
        <div className="about-text">
          Windows 桌面密码管理器：多密码库、自定义字段、条目图标、标签、回收站、密码生成器、强度分析、HIBP
          泄露检查、WebDAV 同步与备份、主题换色，保险库与手机端字节兼容。
        </div>
        <div className="about-text muted">不包含浏览器扩展与自动填充、Passkey、共享协作。</div>
      </div>

      <div className="about-card">
        <div className="about-title">技术栈</div>
        <div className="about-text">Tauri 2 · Rust · React 19 · TypeScript</div>
        <div className="about-text">AES-256-GCM · Argon2id（64 MiB / 3 轮 / 并行 1）</div>
        <div className="about-text muted">保险库格式 v1：版本与 KDF 由头部声明，完整文件头参与认证</div>
      </div>

      <div className="about-card">
        <div className="about-title">开源协议</div>
        <div className="about-text muted">
          本项目以 MIT 许可证发布，允许自由使用、复制、修改、合并、发布、分发及销售，
          但须在所有副本或实质性部分中保留版权声明与许可声明。软件按「原样」提供，不作任何明示或默示担保。
        </div>
      </div>

      <div className="about-card">
        <div className="about-title">开源致谢</div>
        <div className="about-text muted">
          本项目使用 Tauri、React、Vite、RustCrypto、reqwest 等开源项目，各自遵循其仓库中的开源许可证。
          安装包内附组件清单与许可全文，可离线查看。
        </div>
        <div className="about-links">
          <button className="about-link" onClick={() => setShowLicenses(true)}>
            查看完整许可
          </button>
        </div>
      </div>

      <div className="about-card">
        <div className="about-title">安全说明</div>
        <div className="about-text">
          主密码不落盘；保险库使用 AES-256-GCM 加密；设置中的 WebDAV 密码与 HIBP 密钥经 Windows
          DPAPI 加密后写入本机；界面启用严格 CSP。
        </div>
      </div>

      <div className="about-card about-update">
        <div className="about-title">更新</div>
        <div className="about-update-row">
          <label className="about-update-label" htmlFor="about-auto-check">
            <span>启动时自动检查更新</span>
            <span className="about-update-hint">
              每次启动静默查询一次，发现新版本只提示，不会自动下载安装
            </span>
          </label>
          <input
            id="about-auto-check"
            className="about-update-check"
            type="checkbox"
            checked={ctx.settings.checkUpdatesOnLaunch}
            onChange={(e) =>
              void ctx.applySettings({ ...ctx.settings, checkUpdatesOnLaunch: e.target.checked })
            }
          />
        </div>
        <div className="about-update-row">
          <div className="about-update-label">
            <span>更新渠道</span>
            <span className="about-update-hint">首选渠道不可用时自动回退另一渠道</span>
          </div>
          <div className="about-update-select">
            <SelectMenu
              block
              value={ctx.settings.updateChannel || "gitee"}
              title="更新渠道"
              options={[
                { value: "gitee", label: "Gitee" },
                { value: "github", label: "GitHub" },
              ]}
              onChange={(v) => void ctx.applySettings({ ...ctx.settings, updateChannel: v })}
            />
          </div>
        </div>

        <div className="about-update-sep" />

        <div className="about-update-actions">
          <button className="btn" disabled={checking || installing} onClick={() => void check()}>
            {checking ? "正在检查更新…" : "检查更新"}
          </button>
          {info?.hasUpdate && (
            <button className="btn primary" disabled={installing} onClick={() => void install()}>
              {installing ? "下载中…" : info.assetUrl ? "下载并安装" : "打开下载页"}
            </button>
          )}
          <button className="btn" onClick={() => open(RELEASES_URL)}>
            更新日志
          </button>
        </div>
        <div className="about-update-status">{status}</div>
      </div>

      <div className="about-foot muted small">
        MySafePass 是独立实现，与任何第三方产品无关联。
      </div>
    </Dialog>
    {showLicenses && <LicenseDialog onClose={() => setShowLicenses(false)} />}
    </>
  );
}
