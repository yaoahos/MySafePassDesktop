import type { Field, FieldType, VaultItem } from "./types";

// ---------------------------------------------------------------- 基础工具

export function newId(): string {
  const c: Crypto | undefined = typeof crypto !== "undefined" ? crypto : undefined;
  if (c && typeof c.randomUUID === "function") return c.randomUUID();
  return "xxxxxxxx-xxxx-4xxx-yxxx-xxxxxxxxxxxx".replace(/[xy]/g, (ch) => {
    const r = (Math.random() * 16) | 0;
    const v = ch === "x" ? r : (r & 0x3) | 0x8;
    return v.toString(16);
  });
}

/** ARGB int32 → #RRGGBB（取后 6 位） */
export function labelColorCss(color: number): string {
  const hex = (color >>> 0).toString(16).padStart(8, "FF");
  return `#${hex.slice(-6)}`;
}

export function formatTime(ms: number): string {
  if (!ms) return "—";
  const d = new Date(ms);
  const p = (n: number) => String(n).padStart(2, "0");
  return `${d.getFullYear()}-${p(d.getMonth() + 1)}-${p(d.getDate())} ${p(d.getHours())}:${p(d.getMinutes())}`;
}

/** 导出文件名时间戳（对齐手机端 yyMMdd-HHmmss） */
export function exportStamp(d = new Date()): string {
  const p = (n: number) => String(n).padStart(2, "0");
  return `${p(d.getFullYear() % 100)}${p(d.getMonth() + 1)}${p(d.getDate())}-${p(d.getHours())}${p(d.getMinutes())}${p(d.getSeconds())}`;
}

export function formatSize(bytes: number): string {
  if (bytes >= 1024 * 1024) return `${(bytes / 1024 / 1024).toFixed(1)} MB`;
  if (bytes >= 1024) return `${(bytes / 1024).toFixed(1)} KB`;
  return `${bytes} B`;
}

/** 对齐手机端 ClipboardHelper.copySensitive：复制敏感内容后 30 秒自动清空（仅当剪贴板仍是该内容时） */
let clearTimer: ReturnType<typeof setTimeout> | null = null;
let clearToken = 0;

function scheduleClear(text: string): void {
  const token = ++clearToken;
  if (clearTimer) clearTimeout(clearTimer);
  clearTimer = setTimeout(() => {
    if (token !== clearToken) return; // 期间又复制了新内容，交由新定时器处理
    clearTimer = null;
    void (async () => {
      // 必须先确认剪贴板仍是本应用复制的内容才清空。读失败时无法确认归属，
      // 放弃清空，避免误删用户在其他应用里刚复制的内容。
      try {
        const cur = await navigator.clipboard.readText();
        if (cur !== text) return; // 用户已在别处复制了别的内容，不动它
      } catch {
        return;
      }
      try {
        await navigator.clipboard.writeText("");
      } catch {
        /* 清空失败忽略 */
      }
    })();
  }, 30_000);
}

/** 复制文本到剪贴板。sensitive=true 时 30 秒后尝试自动清空（仅敏感内容）。 */
export async function copyText(text: string, sensitive = false): Promise<void> {
  if (!text) return;
  let ok = false;
  try {
    await navigator.clipboard.writeText(text);
    ok = true;
  } catch {
    // 回退到 execCommand
    const ta = document.createElement("textarea");
    ta.value = text;
    ta.style.position = "fixed";
    ta.style.opacity = "0";
    document.body.appendChild(ta);
    ta.select();
    try {
      ok = document.execCommand("copy");
    } finally {
      ta.remove();
    }
  }
  if (ok && sensitive) scheduleClear(text);
}

export function arrayBufferToBase64(buf: ArrayBuffer): string {
  const bytes = new Uint8Array(buf);
  let binary = "";
  const chunk = 0x8000;
  for (let i = 0; i < bytes.length; i += chunk) {
    binary += String.fromCharCode(...bytes.subarray(i, i + chunk));
  }
  return btoa(binary);
}

// ---------------------------------------------------------------- 模板

export interface TemplateFieldDef {
  label: string;
  type: FieldType;
  sensitive?: boolean;
}

export interface TemplateDef {
  id: string;
  name: string;
  emoji: string;
  fields: TemplateFieldDef[];
}

export const TEMPLATES: TemplateDef[] = [
  {
    id: "login",
    name: "登录账号",
    emoji: "🔑",
    fields: [
      { label: "网址", type: "URL" },
      { label: "账号", type: "TEXT" },
      { label: "密码", type: "PASSWORD" },
    ],
  },
  {
    id: "bank_card",
    name: "银行卡",
    emoji: "💳",
    fields: [
      { label: "卡号", type: "TEXT", sensitive: true },
      { label: "持卡人", type: "TEXT" },
      { label: "有效期", type: "TEXT" },
      { label: "CVV", type: "PASSWORD" },
      { label: "银行", type: "TEXT" },
    ],
  },
  {
    id: "email",
    name: "邮箱",
    emoji: "📧",
    fields: [
      { label: "邮箱", type: "EMAIL" },
      { label: "密码", type: "PASSWORD" },
      { label: "服务器", type: "TEXT" },
    ],
  },
  {
    id: "wifi",
    name: "无线网络",
    emoji: "📶",
    fields: [
      { label: "网络名称", type: "TEXT" },
      { label: "密码", type: "PASSWORD" },
      { label: "加密方式", type: "TEXT" },
    ],
  },
  {
    id: "identity",
    name: "身份证件",
    emoji: "🪪",
    fields: [
      { label: "姓名", type: "TEXT" },
      { label: "证件号", type: "TEXT", sensitive: true },
      { label: "有效期", type: "TEXT" },
      { label: "签发机关", type: "TEXT" },
    ],
  },
  { id: "note", name: "笔记", emoji: "📝", fields: [] },
  { id: "custom", name: "自定义", emoji: "📎", fields: [] },
];

export function templateById(id: string): TemplateDef {
  return TEMPLATES.find((t) => t.id === id) ?? TEMPLATES[0];
}

export function makeField(label: string, type: FieldType, sensitive = false): Field {
  return { id: newId(), label, value: "", type, sensitive };
}

export function newItemFromTemplate(templateId: string): VaultItem {
  const tpl = templateById(templateId);
  const now = Date.now();
  return {
    id: newId(),
    templateId: tpl.id,
    title: "",
    fields: tpl.fields.map((f) => makeField(f.label, f.type, f.sensitive ?? false)),
    notes: "",
    notesLabel: "备注",
    notesType: "MULTILINE",
    notesPosition: -1,
    url: "",
    labelIds: [],
    favorite: false,
    status: "ACTIVE",
    createdAt: now,
    updatedAt: now,
    deletedAt: null,
    // 默认图标 = 标题首字符 + 按 id/title 取色（对齐手机端 ItemIcon 的 fallback）
    iconKey: "",
    iconData: "",
  };
}

// ---------------------------------------------------------------- 条目展示

/** 副标题：账号类字段 → url → 备注首行（对齐 Rust subtitle()） */
export function itemSubtitle(item: VaultItem): string {
  const nonEmpty = item.fields.filter((f) => f.value.trim() !== "");
  const exact = (labels: string[]): string | undefined =>
    nonEmpty.find((f) => labels.some((l) => f.label.toLowerCase() === l.toLowerCase()))?.value;
  const sub =
    exact(["账号", "帐号", "账户", "用户名", "登录名", "登录账号", "邮箱", "电子邮件", "email", "e-mail"]) ??
    nonEmpty.find((f) =>
      /账号|帐号|账户|用户名|登录名|邮箱|邮件|email|登录|卡号|证件号/i.test(f.label),
    )?.value;
  if (sub) return sub;
  if (item.url.trim()) return item.url;
  return item.notes.split(/\r?\n/)[0] ?? "";
}

export type ItemIcon =
  | { kind: "img"; src: string }
  | { kind: "char"; char: string; color?: string }
  | { kind: "emoji"; emoji: string };

/**
 * 首字符兜底色板（与移动端 `Component.kt` 的 fallbackPalette **必须逐项一致、顺序也一致**）：
 * 17 个**互不相邻的色相**（红→橙→琥珀→黄→黄绿→绿→翠→青绿→青→天蓝→蓝→靛→紫罗兰→紫→品红→玫红），
 * 全部取 700 档、白字对比度 4.5~6.5:1，看图标上的白字够清楚。
 * 之前只有 8 色且蓝/靛/紫挨得很近，条目一多就分不清；这里每种颜色色相隔得足够远。
 * 取色只依赖标题（Java String.hashCode + 扰动 + floorMod），id 各端不同不能参与，否则同一库在不同设备上颜色不同。
 */
const FALLBACK_COLORS = [
  "#B91C1C", // 红
  "#C2410C", // 橙
  "#B45309", // 琥珀
  "#A16207", // 黄
  "#4D7C0F", // 黄绿
  "#15803D", // 绿
  "#047857", // 翠绿
  "#0F766E", // 青绿
  "#0E7490", // 青
  "#0369A1", // 天蓝
  "#1D4ED8", // 蓝
  "#4338CA", // 靛
  "#6D28D9", // 紫罗兰
  "#7E22CE", // 紫
  "#A21CAF", // 品红
  "#BE185D", // 玫红
  "#BE123C", // 玫瑰
];

/**
 * 判断裸 base64 图标的真实格式。
 *
 * 存储里可能是 PNG 也可能是 WebP（图标编码按体积择优，见 iconCodec.ts），
 * 而 data URL 的 MIME 一旦写错，浏览器会直接不渲染。所以按 base64 前缀嗅探魔数：
 * PNG 文件头 `89 50 4E 47` → base64 以 `iVBOR` 开头；
 * WebP 是 RIFF 容器（`52 49 46 46`）→ 以 `UklGR` 开头。
 */
function iconMime(b64: string): string {
  if (b64.startsWith("UklGR")) return "image/webp";
  return "image/png";
}

export function itemIcon(item: VaultItem): ItemIcon {
  if (item.iconKey === "custom" && item.iconData) {
    const src = item.iconData.startsWith("data:")
      ? item.iconData
      : `data:${iconMime(item.iconData)};base64,${item.iconData}`;
    return { kind: "img", src };
  }
  if (item.iconKey && item.iconKey !== "custom") {
    const sym = ICON_SYMBOLS[item.iconKey.toLowerCase()];
    if (sym) return { kind: "emoji", emoji: sym };
    return { kind: "char", char: item.iconKey.charAt(0).toUpperCase() };
  }
  // 无图标键：标题首字符 + 按标题取色（对齐手机端 `fallbackColor`）
  // 关键：**只用 title**、Java String.hashCode（int32 溢出）语义、Math.floorMod 取余，
  // 这样同一个标题在任何设备上都得到同一个颜色（id 各端不同，不能参与计算）。
  // 取色前做一次 32 位扰动（murmur3 finalizer 的简化版）：hashCode 的低位偏差明显，
  // 直接 % 26 会让颜色扎堆；扰动后分布接近均匀（1000 个随机标题 χ² 从 33 降到 12）。
  // 换色板/换扰动公式必须两端同时改，否则同一库在手机和电脑上颜色会不同。
  const title = item.title ?? "";
  let h = 0;
  for (let i = 0; i < title.length; i++) h = (h * 31 + title.charCodeAt(i)) | 0;
  h = (h ^ (h >>> 16)) | 0;
  h = Math.imul(h, 0x45d9f3b) | 0;
  h = (h ^ (h >>> 16)) | 0;
  const len = FALLBACK_COLORS.length;
  const color = FALLBACK_COLORS[((h % len) + len) % len];
  const ch = (item.title.trim().charAt(0) || "?").toUpperCase();
  return { kind: "char", char: ch, color };
}

/** 首字符图标的行内样式（底色 + 白字），对齐手机端 ItemIcon fallback */
export function iconBg(ic: ItemIcon): { background: string; color: string } | undefined {
  return ic.kind === "char" && ic.color ? { background: ic.color, color: "#fff" } : undefined;
}

/** iconKey 符号 → 图标（对齐移动端 ItemIcon 的符号映射） */
const ICON_SYMBOLS: Record<string, string> = {
  web_site: "🌐",
  website: "🌐",
  web: "🌐",
  url: "🌐",
  key: "🔑",
  password: "🔑",
  email: "✉️",
  mail: "✉️",
  note: "📝",
  notes: "📝",
  card: "💳",
  wifi: "📶",
  id: "🪪",
};

/** 掩码：与 Demo 一致的固定 12 个圆点 */
export const MASK = "••••••••••••";

export function isMaskedField(type: FieldType, sensitive: boolean): boolean {
  return sensitive || type === "PASSWORD" || type === "SECRET" || type === "TOTP";
}

/** 搜索：title / 字段值 / 备注，大小写不敏感 */
export function itemMatches(item: VaultItem, query: string, searchPasswords: boolean): boolean {
  const q = query.trim().toLowerCase();
  if (!q) return true;
  if (item.title.toLowerCase().includes(q)) return true;
  if (item.notes.toLowerCase().includes(q)) return true;
  if (item.url.toLowerCase().includes(q)) return true;
  return item.fields.some((f) => {
    // FILE 字段 value 是 base64，搜它既无意义又会让任意短关键词误命中；
    // 对齐手机端 AppUiState.kt，只按可见的文件名匹配。
    if (f.type === "FILE") return (f.fileName ?? "").toLowerCase().includes(q);
    if (!searchPasswords && isMaskedField(f.type, f.sensitive)) return false;
    return (
      f.value.toLowerCase().includes(q) || f.label.toLowerCase().includes(q)
    );
  });
}

/** 复制副本（对齐 Rust copy_as_duplicate） */
export function duplicateItem(item: VaultItem): VaultItem {
  const now = Date.now();
  return {
    ...item,
    id: newId(),
    title: `${item.title.trim() === "" ? "未命名" : item.title} 副本`,
    favorite: false,
    status: "ACTIVE",
    deletedAt: null,
    createdAt: now,
    updatedAt: now,
    fields: item.fields.map((f) => ({ ...f, id: newId() })),
  };
}

/** 发布说明里不属于「更新内容」的杂项（安装包信息、签名、系统要求等） */
const NOTES_NOISE = [
  "包名",
  "versionCode",
  "versionName",
  "版本号",
  "系统要求",
  "适用系统",
  "适用版本",
  "安装说明",
  "安装包",
  "下载地址",
  "文件大小",
  "SHA",
  "MD5",
  "签名",
  "校验值",
  "更新于",
];

/**
 * 变更条目的行首动词（CHANGELOG 约定）。
 *
 * 这类行一定是更新内容，不能再按关键词过滤：否则「修复：…安装包下载地址无效…」
 * 这种既有动词又含「安装包」的行会被当成发布信息丢掉，App 里看起来像日志没更新。
 */
const CHANGE_VERBS = ["新增", "优化", "变更", "修复", "改进", "调整"];

const isChangeLine = (line: string) => CHANGE_VERBS.some((verb) => line.startsWith(verb));

const DATE_LINE = /^\d{4}[/-]\d{1,2}[/-]\d{1,2}$/;
const HEADING_LINE = /^\d{4}[/-]\d{1,2}[/-]\d{1,2}\s*[·\-—]?\s*v?\d+(?:\.\d+)*$/;

/**
 * 把 GitHub Release 正文解析成更新弹窗里的变更条目：丢掉标题、日期与发布信息。
 * 条数和单行长度都不再限制，内容超出时由弹窗的滚动区承载。
 */
export function releaseNotes(raw: string, limit = Number.POSITIVE_INFINITY): string[] {
  return (raw || "")
    .split(/\r?\n/)
    .map((line) =>
      line
        .trim()
        .replace(/\*\*|`/g, "")
        .replace(/^[-*+•]\s*/, "")
        .trim()
    )
    .filter((line) => line !== "")
    .filter((line) => isChangeLine(line) || !NOTES_NOISE.some((noise) => line.includes(noise)))
    .filter(
      (line) =>
        !line.startsWith("#") &&
        !line.startsWith(">") &&
        !line.startsWith("|") &&
        !line.startsWith("![") &&
        !line.startsWith("---") &&
        !DATE_LINE.test(line) &&
        !HEADING_LINE.test(line)
    )
    .slice(0, limit);
}

