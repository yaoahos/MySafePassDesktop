import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import {
  checkUpdate,
  closeVault,
  createVault,
  deleteItem,
  deleteFieldHistory,
  getSettings,
  listVaults,
  openVault,
  putItem,
  setSettings as setSettingsApi,
  currentVault,
  importVaultBytes,
  renameVault,
  webdavSync,
  webdavPullIfChanged,
  webdavRestoreToCloud,
  deleteVault,
  nativeDialog,
  lockSuspend,
} from "./api";
import type { AppSettings, SortMode, SyncSummary, UpdateInfo, Vault, VaultItem, VaultMeta } from "./types";
import type { AppCtx, SectionFilter, ToastKind } from "./app-context";
import { AuthScreens } from "./components/AuthScreens";
import { ItemDetail } from "./components/ItemDetail";
import { ItemList } from "./components/ItemList";
import { Sidebar } from "./components/Sidebar";
import { TopBar, type TopAction } from "./components/TopBar";
import { Dialog } from "./components/Dialog";
import { Icon } from "./components/icons";
import { AboutDialog } from "./dialogs/AboutDialog";
import { GeneratorDialog } from "./dialogs/GeneratorDialog";
import { LabelManagerDialog } from "./dialogs/LabelManagerDialog";
import { NameConflictDialog } from "./dialogs/NameConflictDialog";
import { SecurityDialog } from "./dialogs/SecurityDialog";
import { SettingsDialog } from "./dialogs/SettingsDialog";
import { ThemeDialog } from "./dialogs/ThemeDialog";
import { UpdateDialog } from "./dialogs/UpdateDialog";
import { duplicateItem, itemMatches, newItemFromTemplate } from "./utils";
import { compareTitle } from "./titleOrder";
import { syncAppVersion } from "./version";

type DialogKind = TopAction | "LABELS" | null;

/** 锁定时的界面快照（对齐手机端 LockReturn）：解锁后回到原界面 */
interface LockReturn {
  vaultId: string;
  selectItemId: string | null;
  query: string;
  labelFilter: string | null;
  section: SectionFilter;
}

const DEFAULT_SETTINGS: AppSettings = {
  theme: "system",
  accent: "#1677FF",
  autoLockSeconds: 300,
  hibpApiKey: "",
  webdav: { baseUrl: "", username: "", password: "", remoteDir: "/MySafePass", enabled: false },
  autoBackupDays: 1,
  lastBackupAt: 0,
  autoSync: true,
  pullIntervalSeconds: 60,
  searchPasswords: false,
  defaultLabelId: null,
  lastVaultId: null,
  checkUpdatesOnLaunch: true,
  updateChannel: "gitee",
};

/**
 * 前端兜底超时：必须明显大于后端单次 HTTP 超时（60s），否则前端先 reject、
 * 底层 invoke 仍在跑并占用同步闸门，界面会误报超时且短时间内无法再次同步。
 * 后端有界（单次请求 60s）保证不会真正无限挂起，这里只兜底极端卡死。
 */
const SYNC_TIMEOUT_MS = 150_000;

function withSyncTimeout<T>(p: Promise<T>): Promise<T> {
  return new Promise<T>((resolve, reject) => {
    const timer = setTimeout(() => reject(new Error("同步超时")), SYNC_TIMEOUT_MS);
    p.then(
      (v) => {
        clearTimeout(timer);
        resolve(v);
      },
      (e) => {
        clearTimeout(timer);
        reject(e);
      },
    );
  });
}

/** 同步失败文案：超时单独提示 */
function syncErrorText(prefix: string, e: unknown): string {
  const msg = String(e);
  // 后端同步闸门占用：这是瞬时状态，不是真正的失败，不打扰用户。
  if (msg.includes("正在同步中")) return "刚才那次同步仍在进行，已跳过本次";
  return msg.includes("同步超时") ? `${prefix}同步超时，请检查网络或 WebDAV 设置` : `${prefix}${msg}`;
}

const SECTION_TITLES: Record<SectionFilter, string> = {
  ALL: "全部",
  FAVORITES: "收藏",
  TRASH: "回收站",
};

export default function App() {
  const [booted, setBooted] = useState(false);
  const [vaults, setVaults] = useState<VaultMeta[]>([]);
  const [vault, setVault] = useState<Vault | null>(null);
  const [settings, setSettings] = useState<AppSettings>(DEFAULT_SETTINGS);
  const [dialog, setDialog] = useState<DialogKind>(null);
  /** 同步时发现云端已删除：等用户在弹窗里选「删除本地」或「恢复到云端」 */
  const [remoteGone, setRemoteGone] = useState<{
    id: string;
    name: string;
    pending: boolean;
  } | null>(null);
  /** 同步时云端已有同名密码库：让用户先给本地这个库改名，再继续同步 */
  const [nameConflict, setNameConflict] = useState<{
    id: string;
    name: string;
    message: string;
  } | null>(null);
  const [renamingConflict, setRenamingConflict] = useState(false);
  /** 用户选过「稍后处理」的库 id：自动同步不再弹窗，只在手动同步时提示（持久化到 localStorage） */
  const [remoteGoneSnoozed, setRemoteGoneSnoozed] = useState<Set<string>>(() => {
    try {
      const raw = localStorage.getItem("sp.remoteGoneSnoozed");
      return new Set<string>(raw ? (JSON.parse(raw) as string[]) : []);
    } catch {
      return new Set<string>();
    }
  });

  const snoozeRemoteGone = useCallback((id: string) => {
    setRemoteGoneSnoozed((prev) => {
      const next = new Set(prev);
      next.add(id);
      try {
        localStorage.setItem("sp.remoteGoneSnoozed", JSON.stringify([...next]));
      } catch {
        /* 忽略 */
      }
      return next;
    });
  }, []);

  const forgetRemoteGone = useCallback((id: string) => {
    setRemoteGoneSnoozed((prev) => {
      if (!prev.has(id)) return prev;
      const next = new Set(prev);
      next.delete(id);
      try {
        localStorage.setItem("sp.remoteGoneSnoozed", JSON.stringify([...next]));
      } catch {
        /* 忽略 */
      }
      return next;
    });
  }, []);
  const [section, setSection] = useState<SectionFilter>("ALL");
  const [labelFilter, setLabelFilter] = useState<string | null>(null);
  const [query, setQuery] = useState("");
  const [selectItemId, setSelectItemId] = useState<string | null>(null);
  /** 新建条目草稿：不落库，手动保存才写入（v1 项 6） */
  const [draftNew, setDraftNew] = useState<VaultItem | null>(null);
  /** 从设置页「切换」进入解锁页时要预选密码库 */
  const [preselectVaultId, setPreselectVaultId] = useState<string | null>(null);
  const [toast, setToast] = useState<{ id: number; msg: string; kind: ToastKind } | null>(null);
  /** 启动检查到新版本时弹出的更新窗口（含更新内容与本机/云端版本） */
  const [updatePrompt, setUpdatePrompt] = useState<UpdateInfo | null>(null);
  // 默认按「最近更新」排序（修改时间降序）：最近动过的条目通常就是用户要找的。
  // 排序不持久化，每次启动都回到这个默认值。
  const [sortMode, setSortMode] = useState<SortMode>("UPDATED");
  const [sortAsc, setSortAsc] = useState(false);

  // ------------------------------------------------------------ 基础加载

  useEffect(() => {
    let cancelled = false;
    void (async () => {
      try {
        const s = await getSettings();
        if (!cancelled && s) setSettings({ ...DEFAULT_SETTINGS, ...s, webdav: { ...DEFAULT_SETTINGS.webdav, ...s.webdav } });
      } catch {
        // 没有已保存设置时后端可能报错，使用默认值
      }
      try {
        const [lv, cv] = await Promise.all([listVaults(), currentVault()]);
        if (!cancelled) {
          setVaults(lv);
          setVault(cv);
        }
      } catch (e) {
        if (!cancelled) notify(String(e), "error");
      } finally {
        if (!cancelled) setBooted(true);
      }
    })();
    return () => {
      cancelled = true;
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  // ------------------------------------------------------------ toast（对齐手机端顶部圆角提示卡片）

  const notify = useCallback((msg: string, kind: ToastKind = "info") => {
    setToast({ id: Date.now(), msg, kind });
  }, []);

  // ------------------------------------------------------------ 启动时检查更新（可在「关于」里关闭）

  // 版本号单一可信来源：后端 Cargo manifest。前端常量只作极早期的显示兜底。
  useEffect(() => {
    void syncAppVersion();
  }, []);

  const autoUpdateChecked = useRef(false);
  useEffect(() => {
    // 启动即检查（窗口加载完 1.5 秒后），不必等解锁：停在选库页/解锁页时
    // 也该知道有新版本。提示窗口本身仍只在首页渲染，不会打断输主密码的人。
    if (!booted || autoUpdateChecked.current || !settings.checkUpdatesOnLaunch) return;
    const timer = setTimeout(() => {
      // 「已查过」的标记放在真正发起请求这一刻，而不是排定时器时：
      // 否则 StrictMode 的 effect 重放（挂载→清理→再挂载）会把定时器清掉、
      // 标记却已置位，检查被永久跳过——开发时永远看不到这个弹窗。
      if (autoUpdateChecked.current) return;
      autoUpdateChecked.current = true;
      void (async () => {
        try {
          const r = await checkUpdate();
          // 发现新版本时弹出带更新内容的窗口，而不是一闪而过的提示条
          if (r.hasUpdate) setUpdatePrompt(r);
        } catch (e) {
          // 静默失败：离线或网络受限时不该打扰用户，但留一条日志便于排查
          console.warn("启动检查更新失败", e);
        }
      })();
    }, 1500);
    return () => clearTimeout(timer);
  }, [booted, settings.checkUpdatesOnLaunch]);

  useEffect(() => {
    if (!toast) return;
    // 对齐手机端：错误停留 5 秒，其余 2.5 秒；点一下即关
    const t = window.setTimeout(() => setToast(null), toast.kind === "error" ? 5000 : 2500);
    return () => window.clearTimeout(t);
  }, [toast]);

  // 切换页面（分区/列表视图）时自动关掉顶部提示：上一条说的是上一页做的事，
  // 留到新页面会让人以为新页面也出了同样的问题（对齐手机端 screen 切换清提示）。
  // 用 ref 跳过首次挂载，且 section 变化发生在解锁/开库重置时也不误伤紧随其后的操作提示。
  const prevSection = useRef(section);
  useEffect(() => {
    if (prevSection.current !== section) {
      prevSection.current = section;
      setToast(null);
    }
  }, [section]);

  // 去掉网页感右键菜单（刷新/打印/另存为…）；输入框内保留系统菜单以便粘贴（v1 项 0）
  useEffect(() => {
    const onCtx = (e: MouseEvent) => {
      const t = e.target as HTMLElement | null;
      if (t && (t.tagName === "INPUT" || t.tagName === "TEXTAREA")) return;
      e.preventDefault();
    };
    document.addEventListener("contextmenu", onCtx);
    return () => document.removeEventListener("contextmenu", onCtx);
  }, []);

  // ------------------------------------------------------------ 主题

  useEffect(() => {
    const mq = window.matchMedia("(prefers-color-scheme: dark)");
    const apply = () => {
      const dark = settings.theme === "dark" || (settings.theme === "system" && mq.matches);
      document.documentElement.dataset.theme = dark ? "dark" : "light";
      // 强调色（对齐手机端 ThemeScreen：预设/自定义色覆盖 --primary）
      const accent = /^#[0-9a-fA-F]{6}$/.test(settings.accent || "") ? settings.accent : "#1677FF";
      const root = document.documentElement.style;
      root.setProperty("--primary", accent);
      root.setProperty("--primary-soft", `${accent}1F`);
      // 派生色跟随强调色：卡片淡底/边框、解锁页光晕、hover 底色不再固定为蓝
      const rgb = accent.slice(1).match(/.{2}/g)!.map((h) => parseInt(h, 16));
      const [r, g, b] = rgb;
      const tint = (a: number) => `rgba(${r}, ${g}, ${b}, ${a})`;
      root.setProperty("--card-soft", tint(dark ? 0.045 : 0.035));
      root.setProperty("--card-border", tint(dark ? 0.13 : 0.11));
      root.setProperty("--auth-glow", tint(dark ? 0.09 : 0.07));
      root.setProperty("--auth-ring", tint(dark ? 0.075 : 0.055));
      root.setProperty("--primary-shadow", tint(dark ? 0.22 : 0.16));
      root.setProperty("--primary-fill", tint(dark ? 0.22 : 0.18));
      root.setProperty("--hover", tint(dark ? 0.1 : 0.06));
    };
    apply();
    mq.addEventListener("change", apply);
    return () => mq.removeEventListener("change", apply);
  }, [settings.theme, settings.accent]);

  const applySettings = useCallback(async (next: AppSettings) => {
    setSettings(next);
    try {
      await setSettingsApi(next);
    } catch (e) {
      notify(`保存设置失败：${String(e)}`, "error");
    }
  }, [notify]);

  const setSearchPasswords = useCallback(
    (v: boolean) => {
      void applySettings({ ...settings, searchPasswords: v });
    },
    [applySettings, settings],
  );

  /** 对齐手机端 setSortMode：同模式翻转方向；切模式则标题升序、时间类降序（不持久化） */
  const changeSort = useCallback(
    (m: SortMode) => {
      if (m === sortMode) setSortAsc(!sortAsc);
      else {
        setSortMode(m);
        setSortAsc(m === "TITLE");
      }
    },
    [sortMode, sortAsc],
  );

  // 换库（解锁 / 恢复 / 切换）时收回所有弹窗：恢复完应该就是首页，
  // 不能把上一个库残留的设置弹窗带出来
  useEffect(() => {
    setDialog(null);
  }, [vault?.id]);

  // 设置里改“默认展示”时立即应用（对齐手机端 setDefaultLabel）
  useEffect(() => {
    if (!vault) return;
    const d = settings.defaultLabelId;
    if (d && !vault.labels.some((l) => l.id === d)) return; // 失效 id 忽略
    setLabelFilter(d);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [settings.defaultLabelId]);

  // 标签被删除后，若当前筛选或默认展示指向已不存在的标签，自动回退，
  // 避免出现「按已删 id 过滤、标题为空、侧栏又无法取消」的幽灵视图。
  useEffect(() => {
    if (!vault) return;
    if (labelFilter && !vault.labels.some((l) => l.id === labelFilter)) {
      setLabelFilter(null);
    }
    const d = settings.defaultLabelId;
    if (d && !vault.labels.some((l) => l.id === d)) {
      void applySettings({ ...settings, defaultLabelId: null });
    }
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [vault, labelFilter, settings.defaultLabelId]);

  // ------------------------------------------------------------ 流程

  /** 锁定代次：写操作返回时若代次已变，说明期间被锁定，丢弃结果不重新点亮界面 */
  const lockEpochRef = useRef(0);

  const refreshVaults = useCallback(async () => {
    try {
      setVaults(await listVaults());
    } catch (e) {
      notify(String(e), "error");
    }
  }, []); // eslint-disable-line react-hooks/exhaustive-deps

  const refreshFromBackend = useCallback(async () => {
    try {
      const epoch = lockEpochRef.current;
      const [cv, lv, st] = await Promise.all([currentVault(), listVaults(), getSettings()]);
      // 期间被锁定：丢弃结果，避免"界面已锁定却又重新显示明文库"
      if (epoch !== lockEpochRef.current) return;
      setVault(cv);
      setVaults(lv);
      // 设置也一起刷新：恢复/导入会改写 lastVaultId，前端设置不同步就会拿着
      // 一个不存在的旧 id 去解锁（表现为"找不到该密码库"）
      if (st) {
        setSettings({ ...DEFAULT_SETTINGS, ...st, webdav: { ...DEFAULT_SETTINGS.webdav, ...st.webdav } });
      }
    } catch (e) {
      notify(String(e), "error");
    }
  }, []); // eslint-disable-line react-hooks/exhaustive-deps

  /** 锁定时的界面快照：解锁后回到原界面（对齐手机端 lockReturn） */
  const lockReturnRef = useRef<LockReturn | null>(null);

  /**
   * 写库操作串行队列：把所有 putItem 与 lockNow 的 closeVault 排进同一条链，
   * 避免「保存进行中触发锁定」时 closeVault 与 putItem 并发——
   * 否则二者返回顺序不定，会出现界面已锁定却被保存结果重新点亮、
   * 或保存先落地后 closeVault 把后端清空导致后续操作全失败。
   */
  const vaultOpQueue = useRef<Promise<void>>(Promise.resolve());
  const enqueueVaultOp = useCallback(<T,>(op: () => Promise<T>): Promise<T> => {
    const run = vaultOpQueue.current.then(op, op);
    // 队列只串顺序、不吞错误：无论成功失败都让下一条继续跑
    vaultOpQueue.current = run.then(
      () => undefined,
      () => undefined,
    );
    return run;
  }, []);

  const lockNow = useCallback(() => {
    // 快照当前界面（页面/搜索词/标签筛选），解锁后原样恢复
    lockReturnRef.current = vault
      ? { vaultId: vault.id, selectItemId, query, labelFilter, section }
      : null;
    setVault(null);
    setSelectItemId(null);
    setDialog(null);
    setPreselectVaultId(null);
    setDraftNew(null);
    lockEpochRef.current += 1;
    void enqueueVaultOp(() => closeVault()).catch(() => undefined);
  }, [vault, selectItemId, query, labelFilter, section, enqueueVaultOp]);

  // ------------------------------------------------------------ 同步状态文本（对齐手机端 3 秒状态）

  const [syncState, setSyncState] = useState<{ kind: "working" | "ok" | "err"; text: string } | null>(null);
  const syncStateTimer = useRef<number | null>(null);

  const flashSync = useCallback((kind: "working" | "ok" | "err", text: string) => {
    setSyncState({ kind, text });
    if (syncStateTimer.current !== null) window.clearTimeout(syncStateTimer.current);
    // 成功/失败提示 3 秒后消失；working 也必须有兜底超时——
    // 若同步被闸门拒绝、页面切换或异常路径没走到结果回调，"正在同步…"会一直挂着。
    // 30 秒远大于正常同步耗时，到点自动清除，避免永久显示。
    const ttl = kind === "working" ? 30_000 : 3_000;
    syncStateTimer.current = window.setTimeout(() => setSyncState(null), ttl);
  }, []);

  /** 立刻清掉同步提示（静默场景用：例如用户选过"稍后处理"的云端删除） */
  const clearSync = useCallback(() => {
    if (syncStateTimer.current !== null) window.clearTimeout(syncStateTimer.current);
    syncStateTimer.current = null;
    setSyncState(null);
  }, []);

  /** 同步结果落地：云端已删除 → 弹窗让用户选择；静默拉取不显示上传类成功提示 */
  const applySync = useCallback(
    async (r: SyncSummary, vaultId: string | null, manual = false, silent = false) => {
      if (r.direction === "NAME_CONFLICT") {
        // 云端已有同名库，这次没有写任何东西：让用户改名后再同步
        const id = vaultId ?? vault?.id ?? null;
        const name = (id && vaults.find((v) => v.id === id)?.name) || vault?.name || "";
        if (id) setNameConflict({ id, name, message: r.message });
        // 提示走弹窗（setNameConflict），状态文本保持静默
        clearSync();
        return;
      }
      if (r.direction === "REMOTE_DELETED") {
        // 不自动删除：弹窗让用户选择（删除本地 / 恢复到云端）
        const id = vaultId ?? vault?.id ?? null;
        const name = (id && vaults.find((v) => v.id === id)?.name) || vault?.name || "";
        // 用户选过"稍后处理"的库：自动同步时静默跳过，只有手动同步才再弹
        if (id && !manual && remoteGoneSnoozed.has(id)) {
          clearSync();
          return;
        }
        if (id) setRemoteGone({ id, name, pending: r.message.includes("未同步") });
        flashSync("err", r.message || "云端已删除该密码库，请选择处理方式");
        return;
      }
      await refreshFromBackend();
      // 定时/自动同步已是最新时不要打扰用户；静默拉取即使补传也不显示成功提示
      if (!manual && (silent || r.direction === "NONE")) {
        clearSync();
        return;
      }
      flashSync("ok", r.message || "已同步");
    },
    [refreshFromBackend, flashSync, clearSync, vault?.name, vault?.id, vaults, remoteGoneSnoozed],
  );

  const gotoSelect = useCallback((vaultId?: string) => {
    setPreselectVaultId(vaultId ?? null);
    setVault(null);
    setSelectItemId(null);
    setDialog(null);
    void closeVault().catch(() => undefined);
    void listVaults()
      .then(setVaults)
      .catch(() => undefined);
  }, []);

  const handleUnlock = useCallback(
    async (id: string, password: string): Promise<string | null> => {
      try {
        const v = await openVault(id, password);
        setVault(v);
        setPreselectVaultId(null);
        // 解锁后清掉可能残留的弹窗状态（例如恢复密码库后旧 dialog 又冒出来）
        setDialog(null);
        setSelectItemId(v.items.find((i) => i.status !== "TRASHED")?.id ?? null);
        setSection("ALL");
        // 直接按设置套用默认标签：不依赖副作用时序，开库那一刻就定好
        setLabelFilter(
          settings.defaultLabelId && v.labels.some((l) => l.id === settings.defaultLabelId)
            ? settings.defaultLabelId
            : null
        );
        setQuery("");
        void listVaults().then(setVaults).catch(() => undefined);
        // 解锁后先做 HEAD 判定：云端没变化就不触发同步，避免新打开就补传一次
        void (async () => {
          const cfg = settings.webdav;
          if (!cfg.enabled || !/^https?:\/\//i.test(cfg.baseUrl)) return;
          try {
            const r = await withSyncTimeout(webdavPullIfChanged(cfg));
            if (r) await applySync(r, v.id, false, true);
          } catch (e) {
            console.warn("解锁后自动拉取失败", e);
          }
        })();
        return null;
      } catch (e) {
        return String(e);
      }
    },
    [settings.webdav, refreshFromBackend, flashSync, applySync],
  );

  const handleCreate = useCallback(
    async (name: string, password: string): Promise<string | null> => {
      try {
        await createVault(name, password);
        await refreshFromBackend();
        // 建库不自动推云端：空库没有内容要传，而「建完就同步」会在云端已有同名库时
        // 立刻弹冲突框，用户还没做任何操作就被打断。真正的上传交给首次保存后的自动同步，
        // 或用户自己点同步——那时提示改名才有上下文。
        // create_vault 已切换 current，这里再把条目选中状态理顺
        setSelectItemId(null);
        setSection("ALL");
        setLabelFilter(null);
        setQuery("");
        return null;
      } catch (e) {
        return String(e);
      }
    },
    [refreshFromBackend],
  );

  // ------------------------------------------------------------ 从本地恢复（对齐手机端 UnlockScreen）

  const handleRestoreLocal = useCallback(
    async (fileName: string, base64Data: string, password: string): Promise<string | null> => {
      try {
        const base = fileName.replace(/\.spv$/i, "");
        await importVaultBytes(base64Data, password, base || "恢复的密码库");
        await refreshFromBackend();
        setSelectItemId(null);
        setSection("ALL");
        setLabelFilter(null);
        setQuery("");
        return null;
      } catch (e) {
        return String(e);
      }
    },
    [refreshFromBackend],
  );

  // ------------------------------------------------------------ 自动锁定（对齐手机端两段计时：后台时刻 + 前台闲置）
  //
  // autoLockSeconds：-1 = 从不；0 = 切到后台立即锁定；>0 = 后台离开该秒数或前台闲置该秒数后锁定。

  /**
   * 前台耗时任务计数（同步、导入导出、恢复等）。
   *
   * 这些操作期间用户不会碰鼠标键盘，但也不该被当成"闲置"——上传一个大库可能要几十秒，
   * 到点就锁会把正在进行的写库操作打断（界面被切回解锁页，保存结果无处落地）。
   * 计数 > 0 时闲置计时顺延，任务结束后重新开始完整计时。
   */
  const idleRef = useRef<number | null>(null);
  const backgroundAtRef = useRef<number | null>(null);
  /** 最近一次鼠标/键盘/滚轮/触摸的时刻：用来区分"刚点完按钮"和"真的离开窗口"。 */
  const lastActiveRef = useRef(Date.now());
  const busyTaskRef = useRef(0);
  const idleResetRef = useRef<(() => void) | null>(null);

  const beginBusyTask = useCallback(() => {
    busyTaskRef.current += 1;
  }, []);

  const endBusyTask = useCallback(() => {
    busyTaskRef.current = Math.max(0, busyTaskRef.current - 1);
    if (busyTaskRef.current > 0) return;
    // 任务结束时窗口已不可见（用户在上传期间切走了）：从此刻起算离开时间，
    // 否则"任务期间失焦"会被永久忽略，回来时永远不锁。
    if (document.hidden && backgroundAtRef.current === null) {
      backgroundAtRef.current = Date.now();
      return;
    }
    // 任务刚结束就重新计满一个周期，避免恰好撞上上一轮计时器到点而被立刻锁定。
    idleResetRef.current?.();
  }, []);

  /** 包一层耗时任务：期间暂停闲置锁定 */
  const withBusyTask = useCallback(
    async <T,>(fn: () => Promise<T>): Promise<T> => {
      beginBusyTask();
      try {
        return await fn();
      } finally {
        endBusyTask();
      }
    },
    [beginBusyTask, endBusyTask],
  );

  useEffect(() => {
    const touch = () => {
      lastActiveRef.current = Date.now();
    };
    const events: (keyof WindowEventMap)[] = ["mousemove", "mousedown", "keydown", "wheel", "touchstart"];
    for (const ev of events) window.addEventListener(ev, touch, { passive: true });
    return () => {
      for (const ev of events) window.removeEventListener(ev, touch);
    };
  }, []);

  useEffect(() => {
    if (!vault) return;
    const secs = settings.autoLockSeconds;
    if (secs <= 0) return; // 0 = 立即（走后台判定）；-1 = 从不
    const ms = secs * 1000;
    const reset = () => {
      if (idleRef.current !== null) window.clearTimeout(idleRef.current);
      idleRef.current = window.setTimeout(function tick() {
        // 有耗时任务在跑：顺延一轮，等任务结束后由 endBusyTask 重新计时
        if (busyTaskRef.current > 0) {
          idleRef.current = window.setTimeout(tick, ms);
          return;
        }
        lockNow();
        notify("已根据闲置时间自动锁定", "info");
      }, ms);
    };
    idleResetRef.current = reset;
    reset();
    const events: (keyof WindowEventMap)[] = ["mousemove", "mousedown", "keydown", "wheel", "touchstart"];
    for (const ev of events) window.addEventListener(ev, reset, { passive: true });
    return () => {
      if (idleRef.current !== null) window.clearTimeout(idleRef.current);
      idleResetRef.current = null;
      for (const ev of events) window.removeEventListener(ev, reset);
    };
  }, [vault, settings.autoLockSeconds, lockNow, notify]);

  // 后台段计时：切后台（窗口失焦/隐藏）时记时刻或立即锁；回前台按离开时长判定。
  useEffect(() => {
    if (!vault) return;
    const secs = settings.autoLockSeconds;
    if (secs < 0) return; // 从不
    const onHidden = () => {
      if (nativeDialog.busy) return; // 自己弹的系统文件对话框不算切后台
      // 刚点过按钮就失焦：人不会点完立刻切走，这几乎一定是自己拉起的系统界面
      //（原生 <input type="file">、权限弹窗等），不能当成用户离开。
      if (Date.now() - lastActiveRef.current < 1500) return;
      if (busyTaskRef.current > 0) return; // 上传/同步/导入导出进行中，不算用户离开
      if (Date.now() < lockSuspend.until) return; // 截屏取景等自己发起的窗口动作不算切后台
      if (secs === 0) {
        lockNow();
        notify("已根据自动锁定设置锁定", "info");
      } else {
        backgroundAtRef.current = Date.now();
      }
    };
    const onVisible = () => {
      nativeDialog.busy = false; // 文件对话框关闭回到窗口时顺带复位
      const at = backgroundAtRef.current;
      backgroundAtRef.current = null;
      if (at !== null && secs > 0 && Date.now() - at >= secs * 1000) {
        lockNow();
        notify("离开时间超过自动锁定时长，已锁定", "info");
      }
    };
    const onVisibility = () => (document.hidden ? onHidden() : onVisible());
    // <input type="file"> 弹出的系统对话框同样会让窗口失焦：点到它就算"文件对话框中"
    const onAnyClick = (e: MouseEvent) => {
      const t = e.target as HTMLElement | null;
      if (!t) return;
      // 直接把隐藏的 input[type=file] 当点击目标
      if (t.tagName === "INPUT" && (t as HTMLInputElement).type === "file") {
        nativeDialog.busy = true;
        return;
      }
      // <label> 包裹隐藏 input 的写法：点击 label 同样会拉起系统文件对话框
      const label = t.closest("label");
      if (label?.querySelector('input[type="file"]')) {
        nativeDialog.busy = true;
      }
    };
    window.addEventListener("blur", onHidden);
    window.addEventListener("focus", onVisible);
    document.addEventListener("visibilitychange", onVisibility);
    document.addEventListener("click", onAnyClick, true);
    return () => {
      window.removeEventListener("blur", onHidden);
      window.removeEventListener("focus", onVisible);
      document.removeEventListener("visibilitychange", onVisibility);
      document.removeEventListener("click", onAnyClick, true);
    };
  }, [vault, settings.autoLockSeconds, lockNow, notify]);

  // ------------------------------------------------------------ 自动同步（保存后延迟上传，对齐手机端 scheduleSync）

  const syncSigRef = useRef<{ id: string; sig: string }>({ id: "", sig: "" });
  useEffect(() => {
    if (!vault) {
      syncSigRef.current = { id: "", sig: "" };
      return;
    }
    const sig = `${vault.updatedAt}:${vault.revision}`;
    const prev = syncSigRef.current;
    syncSigRef.current = { id: vault.id, sig };
    // 首次装载、换库（含刚建库）都不算「用户改了内容」：不触发上传。
    // 否则从设置里建库会和云端已有的同名库撞上，用户什么都没做就弹冲突框。
    if (!prev.id || prev.id !== vault.id) return;
    if (prev.sig === sig) return;
    const cfg = settings.webdav;
    if (!settings.autoSync || !cfg.enabled || !/^https?:\/\//i.test(cfg.baseUrl)) return;
    const t = window.setTimeout(() => {
      void (async () => {
        try {
          flashSync("working", "正在同步…");
          const r = await withBusyTask(() => withSyncTimeout(webdavSync(cfg, "MERGE"))); // 合并优先：本地空库不会覆盖云端新增条目
          await applySync(r, vault.id);
        } catch (e) {
          flashSync("err", syncErrorText("自动同步失败：", e));
        }
      })();
    }, 1500); // 对齐手机端 scheduleSync 的 1500ms 防抖
    return () => window.clearTimeout(t);
  }, [vault, settings.autoSync, settings.webdav, applySync, flashSync, withBusyTask]);

  // ------------------------------------------------------------ 自动拉取（HEAD 判定 + 按库大小自适应间隔）

  useEffect(() => {
    const secs = settings.pullIntervalSeconds;
    const cfg = settings.webdav;
    if (!vault || secs <= 0 || !cfg.enabled || !/^https?:\/\//i.test(cfg.baseUrl)) return;
    let stopped = false;
    const check = async () => {
      if (stopped || document.hidden) return; // 窗口不可见时不发请求：省请求数，也省电量
      try {
        const r = await withBusyTask(() => withSyncTimeout(webdavPullIfChanged(cfg)));
        if (r) await applySync(r, vault.id, false, true); // 有更新才刷新，后台补传不提示
      } catch (e) {
        // 对齐手机端 runCatching：拉取失败不打扰用户
        console.warn("自动拉取失败", e);
      }
    };
    // 30 秒心跳，真正的频率由后端按库大小限流（小库 60 秒，8.9 MB 的库约 4.5 分钟，最长 15 分钟）
    const iv = window.setInterval(() => void check(), Math.min(secs, 30) * 1000);
    // 回到窗口立即检查一次（后端仍会限流，不会因此多打请求）
    const onActive = () => {
      if (!document.hidden) void check();
    };
    window.addEventListener("focus", onActive);
    document.addEventListener("visibilitychange", onActive);
    return () => {
      stopped = true;
      window.clearInterval(iv);
      window.removeEventListener("focus", onActive);
      document.removeEventListener("visibilitychange", onActive);
    };
  }, [vault, settings.pullIntervalSeconds, settings.webdav, applySync, withBusyTask]);

  // ------------------------------------------------------------ 切换密码库后回到「全部」视图（含云端下载切换）

  // 换库/开库时套用「默认展示」标签：这里必须由这个 effect 负责，
  // 因为它在 unlock/create/恢复之后都会跑，且晚于 handleUnlock 里的同步赋值
  // （1.0.2 的 bug 就是本 effect 无条件把 labelFilter 清成 null，把默认标签冲掉了）。
  const vaultIdRef = useRef<string | null>(null);
  useEffect(() => {
    const id = vault?.id ?? null;
    if (vaultIdRef.current === id) return;
    vaultIdRef.current = id;
    if (!id || !vault) return;
    // 锁定 → 解锁回到原界面（对齐手机端 consumeLockReturn）：
    // 同一个库就恢复搜索词/标签筛选/选中条目；换库或条目已删则回首页视图。
    const back = lockReturnRef.current;
    lockReturnRef.current = null;
    if (back && back.vaultId === id) {
      setSection(back.section);
      const labelOk = back.labelFilter && vault.labels.some((l) => l.id === back.labelFilter);
      if (labelOk) setLabelFilter(back.labelFilter);
      else {
        const d = settings.defaultLabelId;
        setLabelFilter(d && vault.labels.some((l) => l.id === d) ? d : null);
      }
      setQuery(back.query);
      setDraftNew(null);
      const itemOk = back.selectItemId && vault.items.some((i) => i.id === back.selectItemId);
      setSelectItemId(itemOk ? back.selectItemId : (vault.items.find((i) => i.status !== "TRASHED")?.id ?? null));
      return;
    }
    setSection("ALL");
    const d = settings.defaultLabelId;
    setLabelFilter(d && vault.labels.some((l) => l.id === d) ? d : null);
    setQuery("");
    setDraftNew(null);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [vault?.id]);

  // ------------------------------------------------------------ 手动同步（顶栏"同步"直接执行，对齐手机端 doSync）

  const runSync = useCallback(async () => {
    const cfg = settings.webdav;
    if (!cfg.enabled || !/^https?:\/\//i.test(cfg.baseUrl)) {
      notify("请先在设置 → 同步与备份中配置 WebDAV", "error");
      return;
    }
    flashSync("working", "同步中…");
    try {
      // 与手机端一致：直接同步、本地优先，无需弹窗确认
      const r = await withBusyTask(() => withSyncTimeout(webdavSync(cfg, "MERGE")));
      await applySync(r, vault?.id ?? null, true);
    } catch (e) {
      flashSync("err", syncErrorText("", e));
    }
  }, [settings.webdav, vault?.id, notify, applySync, flashSync, withBusyTask]);

  /** 同名冲突弹窗里确认改名：改完名字立刻再同步一次 */
  const resolveNameConflict = useCallback(
    async (newName: string) => {
      if (!nameConflict || renamingConflict) return;
      setRenamingConflict(true);
      try {
        await renameVault(nameConflict.id, newName);
        setNameConflict(null);
        await refreshFromBackend();
        const cfg = settings.webdav;
        if (!cfg.enabled || !/^https?:\/\//i.test(cfg.baseUrl)) return;
        flashSync("working", "同步中…");
        const r = await withBusyTask(() => withSyncTimeout(webdavSync(cfg, "MERGE")));
        await applySync(r, nameConflict.id, true);
      } catch (e) {
        flashSync("err", `改名失败：${String(e)}`);
      } finally {
        setRenamingConflict(false);
      }
    },
    [nameConflict, renamingConflict, refreshFromBackend, settings.webdav, applySync, flashSync, withBusyTask],
  );

  // ------------------------------------------------------------ 条目操作

  const saveItem = useCallback(
    async (next: VaultItem) => {
      const epoch = lockEpochRef.current;
      const v = await enqueueVaultOp(() => putItem(next));
      if (epoch !== lockEpochRef.current) return; // 期间被锁定，丢弃结果
      setVault(v);
      // 首次保存后草稿转为正式条目（对齐手机端保存后 existing!=null）
      setDraftNew((d) => (d && d.id === next.id ? null : d));
      setSelectItemId(next.id);
    },
    [enqueueVaultOp],
  );

  /** 删除某字段的一条历史记录：走串行队列 + 锁定代次，回写顶层 vault（否则切走切回会"复活"且不同步） */
  const deleteFieldHistoryOf = useCallback(
    async (itemId: string, fieldId: string, index: number) => {
      const epoch = lockEpochRef.current;
      const v = await enqueueVaultOp(() => deleteFieldHistory(itemId, fieldId, index));
      if (epoch !== lockEpochRef.current) return; // 期间被锁定，丢弃结果
      setVault(v);
    },
    [enqueueVaultOp],
  );

  /** 列表行内收藏：点击即生效（对齐手机端，不走草稿保存） */
  const toggleFavorite = useCallback(
    async (item: VaultItem) => {
      try {
        const epoch = lockEpochRef.current;
        const v = await enqueueVaultOp(() =>
          putItem({ ...item, favorite: !item.favorite, updatedAt: Date.now() }),
        );
        if (epoch !== lockEpochRef.current) return;
        setVault(v);
      } catch (e) {
        notify(String(e), "error");
      }
    },
    [notify, enqueueVaultOp],
  );

  const duplicateSelected = useCallback(async () => {
    if (!vault || !selectItemId) return;
    const item = vault.items.find((i) => i.id === selectItemId);
    if (!item) return;
    const copy = duplicateItem(item);
    try {
      const epoch = lockEpochRef.current;
      const v = await enqueueVaultOp(() => putItem(copy));
      if (epoch !== lockEpochRef.current) return;
      setVault(v);
      setSelectItemId(copy.id);
      notify("已创建副本", "success");
    } catch (e) {
      notify(String(e), "error");
    }
  }, [vault, selectItemId, notify, enqueueVaultOp]);

  /** 非回收站条目 → 移回收站（后端 delete_item 是永久删除，软删需自己置状态） */
  const trashSelected = useCallback(async () => {
    if (!vault || !selectItemId) return;
    const item = vault.items.find((i) => i.id === selectItemId);
    if (!item) return;
    try {
      const epoch = lockEpochRef.current;
      const v = await enqueueVaultOp(() =>
        putItem({ ...item, status: "TRASHED", deletedAt: Date.now(), updatedAt: Date.now() }),
      );
      if (epoch !== lockEpochRef.current) return;
      setVault(v);
      setSelectItemId(null);
      notify("已移入回收站", "success");
    } catch (e) {
      notify(String(e), "error");
    }
  }, [vault, selectItemId, notify, enqueueVaultOp]);

  const restoreSelected = useCallback(async () => {
    if (!vault || !selectItemId) return;
    const item = vault.items.find((i) => i.id === selectItemId);
    if (!item) return;
    try {
      const epoch = lockEpochRef.current;
      const v = await enqueueVaultOp(() =>
        putItem({ ...item, status: "ACTIVE", deletedAt: null, updatedAt: Date.now() }),
      );
      if (epoch !== lockEpochRef.current) return;
      setVault(v);
      notify("已恢复", "success");
    } catch (e) {
      notify(String(e), "error");
    }
  }, [vault, selectItemId, notify, enqueueVaultOp]);

  const purgeSelected = useCallback(async () => {
    if (!vault || !selectItemId) return;
    try {
      const epoch = lockEpochRef.current;
      const v = await enqueueVaultOp(() => deleteItem(selectItemId));
      if (epoch !== lockEpochRef.current) return;
      setVault(v);
      setSelectItemId(null);
      notify("已彻底删除", "success");
    } catch (e) {
      notify(String(e), "error");
    }
  }, [vault, selectItemId, notify, enqueueVaultOp]);

  const createFromTemplate = useCallback(
    (templateId: string) => {
      if (!vault) return;
      // 只建草稿：不落库、不预填标题、不带备注（v1 项 6，对齐手机端"未保存的新建"）
      const item = newItemFromTemplate(templateId);
      item.title = "";
      item.notes = "";
      // 对齐手机端：在某个标签分类下新建条目时，默认就带上该标签
      if (labelFilter) item.labelIds = [labelFilter];
      setDraftNew(item);
      setSelectItemId(null);
      setSection("ALL");
      setQuery("");
      setDialog(null);
    },
    [vault, labelFilter],
  );

  /** 新建草稿直接丢弃（未落库） */
  const discardDraft = useCallback(() => setDraftNew(null), []);

  // 列表/详情组件是 memo 的，传给它们的回调必须是稳定引用，否则每次渲染都会重建
  const selectItem = useCallback((id: string) => {
    setDraftNew(null);
    setSelectItemId(id);
  }, []);
  const createNewLogin = useCallback(() => createFromTemplate("login"), [createFromTemplate]);
  const toggleFavItem = useCallback((it: VaultItem) => void toggleFavorite(it), [toggleFavorite]);
  const saveAndCreate = useCallback(() => void createFromTemplate("login"), [createFromTemplate]);
  const detailDelete = useCallback(async () => {
    if (draftNew) {
      discardDraft();
      return;
    }
    await trashSelected();
  }, [draftNew, discardDraft, trashSelected]);

  // ------------------------------------------------------------ 过滤 / 选中

  const items = vault?.items ?? [];
  const filtered = useMemo(() => {
    const q = query.trim();
    const arr = items.filter((i) => {
      if (labelFilter) {
        if (i.status === "TRASHED") return false;
        if (!i.labelIds.includes(labelFilter)) return false;
      } else if (section === "TRASH") {
        if (i.status !== "TRASHED") return false;
      } else if (section === "FAVORITES") {
        if (i.status === "TRASHED" || !i.favorite) return false;
      } else if (i.status === "TRASHED") {
        return false;
      }
      return itemMatches(i, q, settings.searchPasswords);
    });
    // 排序（对齐手机端 SortMode：标题自然序 / 最近更新 / 最近创建，时间类默认降序）
    // 规则见 titleOrder.ts：符号 < 数字 < 汉字（拼音） < 英文（字母），
    // 数字按数值比较，"2" 在 "11" 之前；大小写与全半角不参与比较。
    if (sortMode === "TITLE") arr.sort((a, b) => compareTitle(a.title, b.title));
    else if (sortMode === "UPDATED") arr.sort((a, b) => a.updatedAt - b.updatedAt);
    else arr.sort((a, b) => a.createdAt - b.createdAt);
    if (!sortAsc) arr.reverse();
    // 收藏置顶（对齐手机端：收藏条目始终排最前，组内保持所选排序）
    arr.sort((a, b) => (a.favorite === b.favorite ? 0 : a.favorite ? -1 : 1));
    return arr;
  }, [items, section, labelFilter, query, settings.searchPasswords, sortMode, sortAsc]);

  // 选中项不在可见列表时，自动落到第一个（新建草稿不受影响）
  useEffect(() => {
    if (draftNew) return;
    if (filtered.length === 0) {
      if (selectItemId !== null) setSelectItemId(null);
      return;
    }
    if (!filtered.some((i) => i.id === selectItemId)) setSelectItemId(filtered[0].id);
  }, [filtered, selectItemId, draftNew]);

  const selected = useMemo(
    () => draftNew ?? filtered.find((i) => i.id === selectItemId) ?? null,
    [draftNew, filtered, selectItemId],
  );

  const sectionTitle = labelFilter
    ? (vault?.labels.find((l) => l.id === labelFilter)?.name ?? "")
    : SECTION_TITLES[section];

  // ------------------------------------------------------------ 上下文

  const ctx: AppCtx = {
    vault,
    vaults,
    settings,
    notify,
    applySettings,
    setVault,
    refreshVaults,
    refreshFromBackend,
    lockNow,
    gotoSelect,
    selectItemId,
    setSelectItemId,
    searchPasswords: settings.searchPasswords,
    setSearchPasswords,
  };

  // ------------------------------------------------------------ 渲染

  // 更新提示只在解锁后的首页出现（检查本身也挂在这个条件上）
  const updateOverlay = updatePrompt ? (
    <UpdateDialog
      info={updatePrompt}
      onClose={() => {
        // 记住这一版已被「稍后」忽略，缓存有效期内不再重复弹
          setUpdatePrompt(null);
      }}
      onFinished={() => {
        setUpdatePrompt(null);
        notify("安装包已启动，请按向导完成安装", "success");
      }}
    />
  ) : null;

  if (!booted) {
    return (
      <div className="loading-wrap">
        <div className="spinner" />
        <div>正在加载…</div>
      </div>
    );
  }

  // 顶部提示卡片在解锁页也可见（如「已自动锁定」）
  const toastEl = toast ? (
    <div className={`toast ${toast.kind}`} onClick={() => setToast(null)}>
      {toast.msg}
    </div>
  ) : null;

  if (!vault) {
    return (
      <>
        <AuthScreens
          vaults={vaults}
          defaultVaultId={preselectVaultId ?? settings.lastVaultId}
          onUnlock={handleUnlock}
          onCreate={handleCreate}
          onRestoreLocal={handleRestoreLocal}
          webdav={settings.webdav}
          onCloudRestored={refreshFromBackend}
          onSaveWebdav={(cfg) => applySettings({ ...settings, webdav: cfg })}
        />
        {toastEl}
      </>
    );
  }

  const closeDialog = () => setDialog(null);

  return (
    <div className="app-root">
      <TopBar
        onAction={(a) => {
          if (a === "SYNC") {
            void runSync();
            return;
          }
          if (a === "LOCK") {
            // 锁定不需要二次确认：点一下立即锁库并回到解锁页
            lockNow();
            return;
          }
          setDialog(a);
        }}
      />
      <div className="main-row">
          <Sidebar
            vault={vaults.find((v) => v.id === vault.id) ?? { id: vault.id, name: vault.name, fileName: "", createdAt: vault.createdAt, lastOpenedAt: 0, lastSyncedAt: vault.lastSyncedAt }}
            itemCount={vault.items.filter((i) => i.status !== "TRASHED").length}
            labels={vault.labels}
            section={section}
            labelFilter={labelFilter}
            onSection={(s) => {
              setSection(s);
              setLabelFilter(null);
            }}
            onLabelFilter={(id) => {
              setLabelFilter(id);
              if (id) setSection("ALL");
            }}
            onManageLabels={() => setDialog("LABELS")}
          />
          <div className="col-divider" />
          <ItemList
            items={filtered}
            allLabels={vault.labels}
            sectionTitle={sectionTitle}
            query={query}
            onQuery={setQuery}
            sortMode={sortMode}
            sortAsc={sortAsc}
            onChangeSort={changeSort}
            selectedId={selectItemId}
            onSelect={selectItem}
            onNew={createNewLogin}
            onToggleFavorite={toggleFavItem}
            syncText={syncState?.text ?? null}
            searchPasswords={settings.searchPasswords}
          />
          <div className="col-divider" />
          {selected ? (
            <ItemDetail
              item={selected}
              labels={vault.labels}
              onSave={saveItem}
              onDuplicate={duplicateSelected}
              onDelete={detailDelete}
              onRestore={restoreSelected}
              onPurge={purgeSelected}
              onDeleteFieldHistory={deleteFieldHistoryOf}
              notify={notify}
              isNew={!!draftNew}
              onSaveAndCreate={saveAndCreate}
            />
          ) : (
            <div className="detail detail-center">
              <div className="empty-state">
                <div className="empty-state-icon">
                  <Icon name="shield" size={30} />
                </div>
                <div className="empty-state-title">还没有选中条目</div>
                <div className="empty-state-sub">
                  从左侧列表选择一条查看详情，或点击“＋ 新建”创建
                </div>
              </div>
            </div>
          )}
        </div>

      {dialog === "GENERATOR" && <GeneratorDialog notify={ctx.notify} onClose={closeDialog} />}
      {dialog === "SECURITY" && <SecurityDialog ctx={ctx} onClose={closeDialog} />}
      {dialog === "THEME" && <ThemeDialog ctx={ctx} onClose={closeDialog} />}
      {dialog === "SETTINGS" && <SettingsDialog ctx={ctx} onClose={closeDialog} />}
      {dialog === "ABOUT" && <AboutDialog ctx={ctx} onClose={closeDialog} />}
      {dialog === "LABELS" && <LabelManagerDialog ctx={ctx} onClose={closeDialog} />}

      {remoteGone && (
        <Dialog
          title="云端已删除该密码库"
          onClose={() => setRemoteGone(null)}
          width={440}
        >
          <div className="muted small" style={{ lineHeight: 1.8 }}>
            「{remoteGone.name || "当前密码库"}」在云端已被删除（可能是在其它设备删除的）。
            你可以删除本机的这份，或把它重新上传到云端。
          </div>
          {remoteGone.pending && (
            <div className="err-text" style={{ marginTop: 8 }}>
              注意：本地还有未同步的修改，选「删除本地密码库」会一并丢失。
            </div>
          )}
          <div className="row" style={{ justifyContent: "flex-end", gap: 8, marginTop: 16 }}>
            <button
              className="btn"
              onClick={() => {
                snoozeRemoteGone(remoteGone.id);
                setRemoteGone(null);
              }}
            >
              稍后处理
            </button>
            <button
              className="btn danger"
              onClick={() => {
                const id = remoteGone.id;
                const name = remoteGone.name;
                forgetRemoteGone(id);
                setRemoteGone(null);
                void (async () => {
                  try {
                    await deleteVault(id);
                  } catch (e) {
                    flashSync("err", `删除失败：${String(e)}`);
                    return;
                  }
                  // 复核：确认本地真的没有这个库了，再回到解锁界面
                  const left = await listVaults().catch(() => vaults);
                  if (left.some((v) => v.id === id)) {
                    flashSync("err", `删除失败：「${name || "该密码库"}」仍在本地`);
                    return;
                  }
                  try {
                    await refreshFromBackend();
                  } catch {
                    /* 刷新失败也继续收起界面 */
                  }
                  setVaults(left);
                  setVault(null);
                  setSelectItemId(null);
                  setDialog(null);
                  if (settings.lastVaultId === id) {
                    await applySettings({ ...settings, lastVaultId: null }).catch(() => undefined);
                  }
                  flashSync("ok", `已删除本地密码库「${name || "该密码库"}」`);
                })();
              }}
            >
              删除本地密码库
            </button>
            <button
              className="btn primary"
              onClick={() => {
                forgetRemoteGone(remoteGone.id);
                setRemoteGone(null);
                void (async () => {
                  try {
                    const r = await webdavRestoreToCloud(settings.webdav);
                    await refreshFromBackend();
                    flashSync("ok", r.message);
                  } catch (e) {
                    flashSync("err", `恢复到云端失败：${String(e)}`);
                  }
                })();
              }}
            >
              恢复到云端
            </button>
          </div>
        </Dialog>
      )}

      {nameConflict && (
        <NameConflictDialog
          currentName={nameConflict.name}
          message={nameConflict.message}
          busy={renamingConflict}
          onCancel={() => setNameConflict(null)}
          onRename={(name) => void resolveNameConflict(name)}
        />
      )}

      {updateOverlay}

      {toastEl}
    </div>
  );
}
