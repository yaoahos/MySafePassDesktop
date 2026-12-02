import { memo, useEffect, useMemo, useRef, useState } from "react";
import type { Field, FieldType, Label, VaultItem } from "../types";
import { generateTotp, parseTotp, totpRemainingSeconds } from "../totp";
import { openUrl } from "@tauri-apps/plugin-opener";
import { Dialog } from "./Dialog";
import { Icon } from "./icons";
import { SelectMenu } from "./SelectMenu";
import { LabelGlyph } from "./LabelGlyph";
import { GeneratorDialog } from "../dialogs/GeneratorDialog";
import { PasswordHistoryDialog } from "../dialogs/PasswordHistoryDialog";
import { nativeDialog, pickAnyFile, saveExport } from "../api";
import { normalizeIconFile } from "../iconCodec";
import { QrScanDialog } from "./QrScanDialog";
import { sortLabels } from "../titleOrder";
import {
  MASK,
  copyText,
  formatSize,
  formatTime,
  iconBg,
  isMaskedField,
  itemIcon,
  itemSubtitle,
  labelColorCss,
  newId,
} from "../utils";

// 与手机端一致：不提供「多行文本」（备注承担长文本），动态验证码排最后。
// MULTILINE 仍是合法类型，已有条目的多行字段照常显示与编辑。
const FIELD_TYPES: FieldType[] = ["TEXT", "PASSWORD", "SECRET", "URL", "EMAIL", "PHONE", "FILE", "TOTP"];

/** 对齐手机端 ItemEditScreen.kt typeLabel */
function typeLabel(t: FieldType): string {
  switch (t) {
    case "TEXT":
      return "文本";
    case "PASSWORD":
      return "密码";
    case "SECRET":
      return "秘密";
    case "TOTP":
      return "动态验证码";
    case "URL":
      return "网址";
    case "EMAIL":
      return "邮箱";
    case "PHONE":
      return "电话";
    case "MULTILINE":
      return "多行文本";
    case "FILE":
      return "文件";
  }
}

/** FILE 字段展示：文件名 · 大小（内容为 base64） */
function fieldValueText(f: Field): string {
  if (f.type !== "FILE") return f.value;
  if (!f.fileName && !f.value) return "（文件，暂未选择）";
  const size = f.value ? Math.floor((f.value.length * 3) / 4) : 0;
  return `${f.fileName || "文件"}${size ? ` · ${formatSize(size)}` : ""}`;
}

/** TOTP 实时 6 位码 + 剩余秒数；密钥无效时给出提示。 */
function TotpCode({ value }: { value: string }) {
  // 滴答只在 TOTP 组件内部：没有 TOTP 字段的条目不会因秒级 tick 重渲染整个详情页。
  const [now, setNow] = useState(() => Date.now());
  useEffect(() => {
    const id = setInterval(() => setNow(Date.now()), 1000);
    return () => clearInterval(id);
  }, []);
  const params = useMemo(() => parseTotp(value), [value]);
  const counter = params ? Math.floor(now / 1000 / params.period) : 0;
  const [code, setCode] = useState<string | null>(null);
  useEffect(() => {
    let alive = true;
    if (!params) {
      setCode(null);
      return;
    }
    void generateTotp(params, counter).then((c) => {
      if (alive) setCode(c);
    });
    return () => {
      alive = false;
    };
  }, [params, counter]);
  if (!params) return <span className="totp-bad">密钥无效</span>;
  const remain = totpRemainingSeconds(now, params.period);
  const raw = code ?? "••••••";
  const pretty = raw.length >= 6 ? `${raw.slice(0, 3)} ${raw.slice(3)}` : raw;
  return (
    <span className="totp-code">
      {pretty}
      <span className="totp-remain">{remain}s</span>
    </span>
  );
}

/** 复制 TOTP 当前动态码（不是密钥本身）。 */
async function copyTotpCode(value: string): Promise<"ok" | "bad-key" | "fail"> {
  try {
    const params = parseTotp(value);
    if (!params) return "bad-key";
    const code = await generateTotp(params, Math.floor(Date.now() / 1000 / params.period));
    if (!code) return "bad-key";
    await copyText(code, true);
    return "ok";
  } catch {
    return "fail";
  }
}

function ItemDetailInner({
  item,
  labels,
  onSave,
  onDuplicate,
  onDelete,
  onRestore,
  onPurge,
  onDeleteFieldHistory,
  notify,
  isNew,
  onSaveAndCreate,
}: {
  item: VaultItem;
  labels: Label[];
  /** 保存编辑（putItem） */
  onSave: (next: VaultItem) => Promise<void>;
  onDuplicate: () => Promise<void>;
  /** 移回收站（status=TRASHED） */
  onDelete: () => Promise<void>;
  onRestore: () => Promise<void>;
  /** 彻底删除（后端 purge） */
  onPurge: () => Promise<void>;
  /** 删除某字段的一条历史记录（走 App 串行队列并回写顶层 vault） */
  onDeleteFieldHistory: (itemId: string, fieldId: string, index: number) => Promise<void>;
  notify: (msg: string, kind?: "info" | "success" | "error" | "warning") => void;
  /** 当前条目是否"刚从模板新建未保存"（对齐手机端 existing==null） */
  isNew: boolean;
  /** 「保存并新建」：保存当前后开新 LOGIN 条目 */
  onSaveAndCreate: () => void;
}) {
  const [draft, setDraft] = useState<VaultItem>(item);
  const [shown, setShown] = useState<Record<string, boolean>>({});
  const [dirty, setDirty] = useState(false);
  /** 离开前确认：dirty 时「编辑」「返回」先弹确认，避免静默丢改动。 */
  const [pendingLeave, setPendingLeave] = useState<null | { run: () => void }>(null);
  const requestLeave = (action: () => void) => {
    if (dirty) setPendingLeave({ run: action });
    else action();
  };
  /** 字段添加/编辑弹窗（对齐手机端 FieldDialog；notes=备注元数据编辑） */
  const [fieldDlg, setFieldDlg] = useState<null | { mode: "add" } | { mode: "edit"; id: string } | { mode: "notes" }>(null);
  const [fLabel, setFLabel] = useState("");
  const [fType, setFType] = useState<FieldType>("TEXT");
  /** 字段行内生成密码的目标字段（对齐手机端 generatorTarget） */
  const [genFieldId, setGenFieldId] = useState<string | null>(null);
  /** 密码/秘密字段的历史记录弹窗 */
  const [histFieldId, setHistFieldId] = useState<string | null>(null);
  /** 动态验证码字段「识别二维码」弹窗的目标字段 */
  const [qrFieldId, setQrFieldId] = useState<string | null>(null);
  /** 预览态 / 编辑态（对齐手机端 ItemViewScreen ↔ ItemEditScreen；新建条目直接进编辑态） */
  const [editing, setEditing] = useState(false);
  /** 删除二次确认（v1 项 6：删除要确认提示） */
  const [confirmDel, setConfirmDel] = useState(false);
  /** 新建草稿的「删除」等于放弃创建：未落库，同样先确认一次 */
  const [confirmDiscard, setConfirmDiscard] = useState(false);
  /** 回收站「彻底删除」：不可恢复，必须确认 */
  const [confirmPurge, setConfirmPurge] = useState(false);
  /** 删字段 / 删备注 / 清文件：草稿态改动，保存后才生效，同样先确认一次 */
  const [confirmRemove, setConfirmRemove] = useState<
    | null
    | { kind: "field"; id: string; label: string }
    | { kind: "notes" }
    | { kind: "file"; id: string }
  >(null);

  // 仅在切换条目（id 变）或新建态变化时重置草稿。不能依赖整个 item：
  // 顶层 vault 回写（如删除历史、同步刷新）会产生同 id 的新引用，若依赖 item
  // 就会重置草稿、关闭历史弹窗、丢掉未保存编辑。
  useEffect(() => {
    setDraft(item);
    setShown({});
    setDirty(false);
    setEditing(isNew);
    // 切换条目 / 新建时清掉上一次的弹窗状态，避免"点新建却弹出回收站确认"
    setConfirmDel(false);
    setConfirmDiscard(false);
    setConfirmPurge(false);
    setConfirmRemove(null);
    setFieldDlg(null);
    setGenFieldId(null);
    setHistFieldId(null);
    setQrFieldId(null);
    // eslint-disable-next-line react-hooks/exhaustive-deps -- 只按条目身份重置，见上
  }, [item.id, isNew]);

  // 同一条目内容被外部更新（同步拉取、删除历史回写等）：无未保存编辑时同步草稿，
  // 有编辑时保留用户输入不覆盖。dirty/editing 在此为最新渲染值，故不入依赖。
  useEffect(() => {
    if (!dirty && !editing) setDraft(item);
    // eslint-disable-next-line react-hooks/exhaustive-deps -- 仅随 item 变化触发
  }, [item]);

  const patch = (p: Partial<VaultItem>) => {
    setDraft((d) => ({ ...d, ...p }));
    setDirty(true);
  };

  const patchField = (fieldId: string, p: Partial<VaultItem["fields"][number]>) => {
    setDraft((d) => ({
      ...d,
      fields: d.fields.map((f) => (f.id === fieldId ? { ...f, ...p } : f)),
    }));
    setDirty(true);
  };

  const save = async (): Promise<boolean> => {
    // 对齐手机端 validateItem（ItemEditScreen.kt:142）
    if (!draft.title.trim()) {
      notify("请填写标题后再进行操作", "error");
      return false;
    }
    try {
      await onSave({ ...draft, updatedAt: Date.now() });
      setDirty(false);
      setEditing(false);
      notify("已保存", "success");
      return true;
    } catch (e) {
      notify(String(e), "error");
      return false;
    }
  };

  /** 对齐手机端「保存并新建」（ItemEditScreen.kt:431-446）：先保存当前，成功后开新 LOGIN 条目 */
  const saveAndCreate = async () => {
    if (await save()) onSaveAndCreate();
  };

  const iconRef = useRef<HTMLInputElement>(null);

  /** 对齐手机端 IconCodec：4:3 内居中裁切、超出等比留白、目标 192px、超 48KB 降 128 */
  const pickIcon = async (f: File) => {
    try {
      const iconData = await normalizeIconFile(f);
      patch({ iconKey: "custom", iconData });
      notify("已更新图标", "success");
    } catch (e) {
      notify(e instanceof Error ? e.message : "无法读取图片", "error");
    }
  };

  /** 文件字段：选择/替换文件（50KB 上限，对齐手机端 readSmallFile） */
  const pickFieldFile = async (fieldId: string) => {
    try {
      const f = await pickAnyFile(false);
      if (!f) return;
      if (f.size > 50 * 1024) {
        notify(`文件 ${formatSize(f.size)} 超过 50KB，无法存入字段`, "error");
        return;
      }
      const cur = draft.fields.find((x) => x.id === fieldId);
      if (cur && cur.value === f.base64 && (cur.fileName ?? "") === f.name) {
        // 重复选中同一个文件时不做替换：内容一致却改 updatedAt 会白白触发一次同步
        notify("当前已是该文件，未做替换", "info");
        return;
      }
      patchField(fieldId, { value: f.base64, fileName: f.name });
    } catch (e) {
      notify(String(e), "error");
    }
  };

  /** 文件字段：导出到本地（对齐手机端详情页导出） */
  const exportFieldFile = async (f: Field) => {
    if (!f.value) return;
    try {
      const saved = await saveExport(f.fileName?.trim() || "文件", f.value);
      if (saved) notify(`已导出到 ${saved}`, "success");
    } catch (e) {
      notify(`导出失败：${String(e)}`, "error");
    }
  };

  const icon = itemIcon(draft);
  const sub = itemSubtitle(draft);
  const trashed = draft.status === "TRASHED";
  /** 对齐手机端 ItemViewScreen.kt:105 的四级 url fallback */
  const resolvedUrl = (() => {
    if (draft.url.trim()) return draft.url.trim();
    const urlField = draft.fields.find((f) => f.type === "URL");
    if (urlField && urlField.value.trim()) return urlField.value.trim();
    const byLabel = draft.fields.find((f) =>
      ["网址", "地址", "URL", "Website", "网站"].includes(f.label),
    );
    if (byLabel && byLabel.value.trim()) return byLabel.value.trim();
    const byScheme = draft.fields.find((f) => /^https?:\/\//i.test(f.value.trim()));
    return byScheme ? byScheme.value.trim() : "";
  })();
  /** 对齐手机端 withScheme（ItemViewScreen.kt:627）：trim、无 "://" 补 http://；协议不在 opener:default 白名单则由插件拒绝 */
  const openExternal = () => {
    if (!resolvedUrl) {
      notify("没有可打开的网址", "error");
      return;
    }
    const target = resolvedUrl.includes("://") ? resolvedUrl : `http://${resolvedUrl}`;
    void openUrl(target).catch(() => notify("无法打开网址", "error"));
  };
  /** 对齐手机端 ItemEditScreen.kt:276-280 备注插入位（<0 → 尾部，越界钳到 [0,size]） */
  const notesIndex =
    draft.notesPosition < 0 ? draft.fields.length : Math.min(Math.max(draft.notesPosition, 0), draft.fields.length);
  const hasNotes = draft.notes.trim().length > 0;
  /** 渲染序列：字段按位插入备注（cursor 语义镜像 Kotlin repeat 循环，见 ItemEditScreen.kt:283-327） */
  const rowSeq = (() => {
    const seq: Array<number | "notes"> = [];
    let cursor = 0;
    for (let p = 0; p <= draft.fields.length; p++) {
      if (p === notesIndex) {
        if (hasNotes) seq.push("notes");
      } else {
        seq.push(cursor++);
      }
    }
    return seq;
  })();
  /** 字段相邻交换（对齐手机端 EditorFieldBox onMoveUp/onMoveDown） */
  const swapField = (index: number, delta: number) => {
    const to = index + delta;
    if (to < 0 || to >= draft.fields.length) return;
    const next = [...draft.fields];
    const tmp = next[index];
    next[index] = next[to];
    next[to] = tmp;
    patch({ fields: next });
  };
  const openNotesMeta = () => {
    setFLabel(draft.notesLabel || "备注");
    setFType(draft.notesType);
    setFieldDlg({ mode: "notes" });
  };

  /** 预览态（对齐手机端 ItemViewScreen：首卡 + 字段行 + 备注 + 时间） */
  /** 删除确认弹窗（预览态与编辑态共用，避免只在编辑态渲染导致点删除无反应） */
  const deleteConfirm = confirmDel ? (
    <Dialog title="移入回收站" onClose={() => setConfirmDel(false)} width={380}>
      <div style={{ lineHeight: 1.8 }}>
        将“{draft.title || "未命名"}”移入回收站，可稍后在回收站恢复。
      </div>
      <div className="row" style={{ justifyContent: "flex-end", gap: 8, marginTop: 16 }}>
        <button className="btn" onClick={() => setConfirmDel(false)}>
          取消
        </button>
        <button
          className="btn danger"
          onClick={() => {
            setConfirmDel(false);
            void onDelete().catch((e) => notify(String(e), "error"));
          }}
        >
          移入回收站
        </button>
      </div>
    </Dialog>
  ) : null;

  /** 新建草稿点「删除」：等同放弃创建，先确认 */
  const discardConfirm = confirmDiscard ? (
    <Dialog title="放弃新建" onClose={() => setConfirmDiscard(false)} width={380}>
      <div style={{ lineHeight: 1.8 }}>这条条目尚未保存，放弃后已填写的内容不会保留。</div>
      <div className="row" style={{ justifyContent: "flex-end", gap: 8, marginTop: 16 }}>
        <button className="btn" onClick={() => setConfirmDiscard(false)}>
          取消
        </button>
        <button
          className="btn danger"
          onClick={() => {
            setConfirmDiscard(false);
            void onDelete().catch((e) => notify(String(e), "error"));
          }}
        >
          放弃
        </button>
      </div>
    </Dialog>
  ) : null;

  /** 彻底删除确认（回收站内，不可恢复） */
  const purgeConfirm = confirmPurge ? (
    <Dialog title="彻底删除" onClose={() => setConfirmPurge(false)} width={380}>
      <div style={{ lineHeight: 1.8 }}>
        “{draft.title || "未命名"}”将被永久删除，无法恢复。
      </div>
      <div className="row" style={{ justifyContent: "flex-end", gap: 8, marginTop: 16 }}>
        <button className="btn" onClick={() => setConfirmPurge(false)}>
          取消
        </button>
        <button
          className="btn danger"
          onClick={() => {
            setConfirmPurge(false);
            void onPurge().catch((e) => notify(String(e), "error"));
          }}
        >
          永久删除
        </button>
      </div>
    </Dialog>
  ) : null;

  /** 删字段 / 删备注 / 清文件确认 */
  const removeConfirm = confirmRemove ? (
    <Dialog
      title={
        confirmRemove.kind === "notes" ? "删除备注" : confirmRemove.kind === "file" ? "清除文件" : "删除字段"
      }
      onClose={() => setConfirmRemove(null)}
      width={380}
    >
      <div style={{ lineHeight: 1.8 }}>
        {confirmRemove.kind === "notes"
          ? "备注内容会被清空，保存后生效。"
          : confirmRemove.kind === "file"
            ? "将移除此字段上的附件，保存后生效。"
            : `将移除字段「${confirmRemove.label || "未命名"}」，保存后生效。`}
      </div>
      <div className="row" style={{ justifyContent: "flex-end", gap: 8, marginTop: 16 }}>
        <button className="btn" onClick={() => setConfirmRemove(null)}>
          取消
        </button>
        <button
          className="btn danger"
          onClick={() => {
            if (confirmRemove.kind === "notes") {
              patch({ notes: "", notesLabel: "备注", notesType: "MULTILINE", notesPosition: -1 });
            } else if (confirmRemove.kind === "file") {
              patchField(confirmRemove.id, { value: "", fileName: undefined });
            } else {
              const gone = draft.fields.findIndex((x) => x.id === confirmRemove.id);
              if (gone >= 0) {
                patch({
                  fields: draft.fields.filter((x) => x.id !== confirmRemove.id),
                  // 对齐手机端 onFieldDelete：备注位在被删字段之后则前移
                  notesPosition: draft.notesPosition > gone ? draft.notesPosition - 1 : draft.notesPosition,
                });
              }
            }
            setConfirmRemove(null);
          }}
        >
          {confirmRemove.kind === "file" ? "清除" : "删除"}
        </button>
      </div>
    </Dialog>
  ) : null;

  /** 历史记录弹窗（预览态与编辑态共用） */
  const historyDialog =
    histFieldId &&
    (() => {
      const field = draft.fields.find((f) => f.id === histFieldId);
      if (!field) return null;
      return (
        <PasswordHistoryDialog
          field={field}
          notify={notify}
          onClose={() => setHistFieldId(null)}
          onDelete={async (index) => {
            try {
              // 走 App 串行队列并回写顶层 vault，避免切走再切回历史"复活"、且能触发自动同步
              await onDeleteFieldHistory(draft.id, field.id, index);
              // 本地草稿同步删除，保持弹窗打开时立即反映（顶层 vault 已更新，此处仅同步视图）
              setDraft((d) => ({
                ...d,
                fields: d.fields.map((x) =>
                  x.id === field.id
                    ? { ...x, history: (x.history ?? []).filter((_, i) => i !== index) }
                    : x,
                ),
              }));
              notify("已删除这条历史记录", "success");
            } catch (e) {
              notify(String(e), "error");
            }
          }}
        />
      );
    })();

  if (!editing && !trashed) {
    const user =
      draft.fields
        .find((f) =>
          ["用户名", "账号", "帐号", "账户", "登录名", "邮箱", "电子邮件", "Email", "e-mail"].includes(f.label),
        )
        ?.value.trim() || "";
    const pass = draft.fields.find((f) => isMaskedField(f.type, f.sensitive))?.value ?? "";
    const labelObjs = labels.filter((l) => draft.labelIds.includes(l.id));
    return (
      <div className="detail">
        <div className="preview-hero">
          <div className={`preview-icon${icon.kind === "img" ? " has-img" : ""}`} style={iconBg(icon)}>
            {icon.kind === "img" ? <img src={icon.src} alt="" /> : icon.kind === "char" ? icon.char : icon.emoji}
          </div>
          <div className="preview-title">{draft.title || "未命名"}</div>
          {resolvedUrl && (
            <button className="preview-url" onClick={openExternal} title={resolvedUrl}>
              <span className="preview-url-text">{resolvedUrl}</span>
              <span className="preview-open">
                <Icon name="external" size={15} />
              </span>
            </button>
          )}
          {user && <div className="preview-user">{user}</div>}
          {pass && (
            <div className="preview-pass">
              <span className="preview-pass-mask">
                {shown["hero"] ? pass : pass ? "•".repeat(Math.min(Math.max(pass.length, 8), 16)) : ""}
                {/* 与移动端预览页一致：大图标旁边只留显隐键，复制走下方「详情」行（整行可复制） */}
                <button
                  className="icon-btn"
                  title={shown["hero"] ? "隐藏" : "显示"}
                  onClick={() => setShown((s) => ({ ...s, hero: !s.hero }))}
                >
                  <Icon name={shown["hero"] ? "eye-off" : "eye"} size={15} />
                </button>
              </span>
            </div>
          )}
          {labelObjs.length > 0 && (
            <div className="preview-labels">
              {labelObjs.map((l) => (
                <span
                  className="preview-label"
                  key={l.id}
                  style={{
                    color: labelColorCss(l.color),
                    borderColor: `${labelColorCss(l.color)}55`,
                    background: `${labelColorCss(l.color)}14`,
                  }}
                >
                  <LabelGlyph color={labelColorCss(l.color)} size={10} />
                  {l.name}
                </span>
              ))}
            </div>
          )}
        </div>

        {(draft.fields.length > 0 || draft.notes.trim()) && (
          <div className="card">
            <div className="card-title">详情</div>
            {draft.fields.map((f) => {
              const masked = isMaskedField(f.type, f.sensitive) && !shown[f.id];
              const eyeable = f.type === "PASSWORD" || f.type === "SECRET";
              return (
                <div className="preview-field" key={f.id}>
                  <div className="preview-field-label">{f.label}</div>
                  <div className="preview-field-value">
                    {f.type === "FILE" ? (
                      fieldValueText(f)
                    ) : f.type === "TOTP" ? (
                      // 对齐手机端：动态验证码常显实时 6 位码，不遮挡、不提供查看密钥
                      <TotpCode value={f.value} />
                    ) : f.value ? (
                      masked ? MASK : f.value
                    ) : (
                      ""
                    )}
                  </div>
                  <div className="preview-field-actions">
                    {f.type === "URL" && f.value.trim() && (
                      <button
                        className="icon-btn"
                        title="打开链接"
                        onClick={() => {
                          const t = f.value.trim();
                          const target = t.includes("://") ? t : `http://${t}`;
                          void openUrl(target).catch(() => notify("无法打开网址", "error"));
                        }}
                      >
                        <Icon name="external" size={15} />
                      </button>
                    )}
                    {(f.history?.length ?? 0) > 0 && (
                      <button
                        className="icon-btn"
                        title={`历史记录（${f.history?.length}）`}
                        onClick={() => setHistFieldId(f.id)}
                      >
                        <Icon name="history" size={15} />
                      </button>
                    )}
                    {eyeable && (
                      <button
                        className="icon-btn"
                        title={shown[f.id] ? "隐藏" : "显示"}
                        onClick={() => setShown((s) => ({ ...s, [f.id]: !s[f.id] }))}
                      >
                        <Icon name={shown[f.id] ? "eye-off" : "eye"} size={15} />
                      </button>
                    )}
                    {f.type === "FILE" && f.value ? (
                      <button
                        className="icon-btn"
                        title="导出到本地"
                        onClick={() => void exportFieldFile(f)}
                      >
                        <Icon name="download" size={16} />
                      </button>
                    ) : (
                      <button
                        className="icon-btn"
                        title="复制"
                        onClick={() => {
                          if (f.type === "TOTP") {
                            void copyTotpCode(f.value).then((r) => {
                              if (r === "ok") notify(`已复制“${f.label}”动态码`, "success");
                              else if (r === "bad-key") notify("密钥无效，无法生成动态码", "error");
                              else notify("复制失败", "error");
                            });
                            return;
                          }
                          void copyText(f.value, isMaskedField(f.type, f.sensitive)).then(
                            () => notify(`已复制“${f.label}”，30 秒后自动清空`, "success"),
                            () => notify("复制失败", "error"),
                          );
                        }}
                      >
                        <Icon name="copy" size={15} />
                      </button>
                    )}
                  </div>
                </div>
              );
            })}
            {draft.notes.trim() && (
              <div className="preview-notes">
                <div className="preview-field-label">{draft.notesLabel || "备注"}</div>
                <div className="preview-notes-text">{draft.notes}</div>
              </div>
            )}
            <div className="preview-meta">
              修改于 {formatTime(draft.updatedAt)} · 创建于 {formatTime(draft.createdAt)}
            </div>
          </div>
        )}

        <div className="detail-actions">
          {dirty && (
            <button className="btn primary" onClick={() => void save()}>
              保存
            </button>
          )}
          <button
            className="btn primary"
            onClick={() => requestLeave(() => {
              setDraft(item);
              setEditing(true);
            })}
          >
            编辑
          </button>
          {!isNew && (
            <button className="btn copy" onClick={() => void onDuplicate()}>
              制作副本
            </button>
          )}
          <button
            className="btn danger"
            onClick={() => {
              if (isNew) {
                setConfirmDiscard(true);
                return;
              }
              setConfirmDel(true);
            }}
          >
            删除
          </button>
        </div>
        {deleteConfirm}
        {discardConfirm}
        {historyDialog}
        <div className="spacer-16" />
      </div>
    );
  }

  return (
    <div className="detail">
      <div className="detail-header">
        <span
          className={`detail-icon${icon.kind === "emoji" ? " emoji" : ""}${icon.kind === "img" ? " has-img" : ""}`}
          title={trashed ? undefined : "更换图标"}
          style={
            trashed ? iconBg(icon) : { cursor: "pointer", ...(iconBg(icon) ?? {}) }
          }
          onClick={() => {
            if (!trashed) {
              // 系统文件对话框会让窗口失焦：先打标记，避免被「立即锁定」误伤。
              nativeDialog.busy = true;
              iconRef.current?.click();
            }
          }}
        >
          {icon.kind === "img" ? <img src={icon.src} alt="" /> : icon.kind === "char" ? icon.char : icon.emoji}
        </span>
        <input
          ref={iconRef}
          type="file"
          accept="image/*"
          style={{ display: "none" }}
          onChange={(e) => {
            const f = e.target.files?.[0];
            if (f) void pickIcon(f);
            e.target.value = "";
          }}
        />
        <div className="grow">
          <input
            className="input"
            style={{ fontWeight: 700, fontSize: 19 }}
            value={draft.title}
            placeholder={isNew ? "" : "未命名"}
            disabled={trashed}
            onChange={(e) => patch({ title: e.target.value })}
          />
          <div className="detail-sub">
            {sub ? `${sub} · ` : ""}
            更新于 {formatTime(draft.updatedAt)}
            {draft.status === "ARCHIVED" ? " · 已归档" : trashed ? " · 回收站" : ""}
          </div>
        </div>
        <button className="icon-btn" title={draft.favorite ? "取消收藏" : "收藏"} onClick={() => patch({ favorite: !draft.favorite })}>
          <span className="star" style={{ fontSize: 17, color: draft.favorite ? "var(--primary)" : "var(--text-3)" }}>
            {draft.favorite ? <Icon name="star-filled" size={17} /> : <Icon name="star" size={17} />}
          </span>
        </button>
      </div>

      <div className="card">
        {draft.fields.length === 0 && !hasNotes && (
          <div className="muted small">还没有字段，点击下方「＋添加字段」添加</div>
        )}
        {rowSeq.map((row) => {
          if (row === "notes") {
            return (
              <div className="field-row" key="notes-inline">
                <div className="field-label" title={draft.notesLabel}>
                  {draft.notesLabel || "备注"}
                </div>
                <textarea
                  className="input field-value"
                  rows={2}
                  value={draft.notes}
                  disabled={trashed}
                  onChange={(e) => patch({ notes: e.target.value })}
                />
                {!trashed && (
                  <>
                    <button
                      className="icon-btn"
                      title="上移"
                      disabled={notesIndex <= 0}
                      onClick={() => patch({ notesPosition: notesIndex - 1 })}
                    >
                      <Icon name="arrow-up" size={15} />
                    </button>
                    <button
                      className="icon-btn"
                      title="下移"
                      disabled={notesIndex >= draft.fields.length}
                      onClick={() => patch({ notesPosition: notesIndex + 1 })}
                    >
                      <Icon name="arrow-down" size={15} />
                    </button>
                    <button className="icon-btn" title="编辑字段" onClick={openNotesMeta}>
                      <Icon name="edit" size={15} />
                    </button>
                    <button
                      className="icon-btn"
                      title="删除备注"
                      onClick={() => setConfirmRemove({ kind: "notes" })}
                    >
                      <Icon name="trash" size={15} />
                    </button>
                  </>
                )}
              </div>
            );
          }
          const f = draft.fields[row];
          const masked = isMaskedField(f.type, f.sensitive) && !shown[f.id];
          return (
            <div className="field-row" key={f.id}>
              <div className="field-label" title={f.label}>
                {f.label}
              </div>
              {trashed ? (
                <div className="field-value">{f.type === "FILE" ? fieldValueText(f) : f.value ? (masked ? MASK : f.value) : ""}</div>
              ) : f.type === "PASSWORD" || f.type === "SECRET" ? (
                <>
                  <div className="input-wrap grow">
                    <input
                      className="input with-eye"
                      type={masked ? "password" : "text"}
                      value={f.value}
                      onChange={(e) => patchField(f.id, { value: e.target.value })}
                    />
                    <button
                      className="icon-btn in-frame"
                      title={shown[f.id] ? "隐藏" : "显示"}
                      onClick={() => setShown((s) => ({ ...s, [f.id]: !s[f.id] }))}
                    >
                      <Icon name={shown[f.id] ? "eye-off" : "eye"} size={16} />
                    </button>
                  </div>
                  <button className="icon-btn" title="生成密码" onClick={() => setGenFieldId(f.id)}>
                    <Icon name="dice" size={15} />
                  </button>
                </>
              ) : f.type === "TOTP" ? (
                <>
                  <input
                    className="input field-value"
                    value={f.value}
                    autoComplete="off"
                    spellCheck={false}
                    onChange={(e) => patchField(f.id, { value: e.target.value })}
                  />
                  {/* 对齐手机端：动态验证码不放查看/生成按钮，取密钥走「识别二维码」 */}
                  <button
                    className="icon-btn"
                    title="识别二维码"
                    onClick={() => setQrFieldId(f.id)}
                  >
                    <Icon name="qr" size={15} />
                  </button>
                </>
              ) : f.type === "FILE" ? (
                <div
                  className="file-box"
                  title="单个文件，不超过 50KB"
                  onClick={() => void pickFieldFile(f.id)}
                >
                  <Icon name="folder" size={16} />
                  <div className="file-box-main">
                    <div className="file-box-title">
                      {f.fileName || "选择文件"}
                    </div>
                    <div className="file-box-sub">
                      {f.value
                        ? `${formatSize(Math.floor((f.value.length * 3) / 4))} · 点按更换`
                        : "单个文件，不超过 50KB"}
                    </div>
                  </div>
                  {f.value && (
                    <button
                      className="icon-btn"
                      title="清除文件"
                      onClick={(e) => {
                        e.stopPropagation();
                        setConfirmRemove({ kind: "file", id: f.id });
                      }}
                    >
                      <Icon name="close" size={15} />
                    </button>
                  )}
                </div>
              ) : (
                <input
                  className="input field-value"
                  value={f.value}
                  onChange={(e) => patchField(f.id, { value: e.target.value })}
                />
              )}
              {f.type !== "FILE" && f.type !== "TOTP" && (
                <button
                  className="icon-btn"
                  title="复制"
                  onClick={() => {
                    void copyText(f.value, isMaskedField(f.type, f.sensitive)).then(
                      () => notify(`已复制“${f.label}”，30 秒后自动清空`, "success"),
                      () => notify("复制失败", "error"),
                    );
                  }}
                >
                  <Icon name="copy" size={15} />
                </button>
              )}
              {!trashed && (
                <>
                  <button
                    className="icon-btn"
                    title="上移"
                    disabled={row === 0}
                    onClick={() => swapField(row, -1)}
                  >
                    ↑
                  </button>
                  <button
                    className="icon-btn"
                    title="下移"
                    disabled={row === draft.fields.length - 1}
                    onClick={() => swapField(row, 1)}
                  >
                    ↓
                  </button>
                  <button
                    className="icon-btn"
                    title="编辑字段"
                    onClick={() => {
                      setFLabel(f.label);
                      setFType(f.type);
                      setFieldDlg({ mode: "edit", id: f.id });
                    }}
                  >
                    <Icon name="edit" size={15} />
                  </button>
                  <button
                    className="icon-btn"
                    title="删除字段"
                    onClick={() => setConfirmRemove({ kind: "field", id: f.id, label: f.label })}
                  >
                    <Icon name="trash" size={15} />
                  </button>
                </>
              )}
            </div>
          );
        })}
        {!trashed && (
          <div className="row" style={{ marginTop: 8 }}>
            <button
              className="btn sm"
              onClick={() => {
                setFLabel("");
                setFType("TEXT");
                setFieldDlg({ mode: "add" });
              }}
            >
              ＋添加字段
            </button>
          </div>
        )}
      </div>

      <div className="card">
        <div className="card-title">标签</div>
        <div className="row" style={{ flexWrap: "wrap", gap: 8 }}>
          {labels.length === 0 && <span className="muted small">暂无标签，可在“标签管理”中创建</span>}
          {sortLabels(labels).map((l) => {
            const on = draft.labelIds.includes(l.id);
            const color = labelColorCss(l.color);
            return (
              <button
                key={l.id}
                disabled={trashed}
                className="tag-chip"
                style={{
                  cursor: trashed ? "default" : "pointer",
                  border: `1px solid ${on ? color : "var(--border)"}`,
                  background: on ? `${color}22` : "var(--surface)",
                  color: on ? color : "var(--text-2)",
                }}
                onClick={() => {
                  if (trashed) return;
                  patch({
                    labelIds: on ? draft.labelIds.filter((id) => id !== l.id) : [...draft.labelIds, l.id],
                  });
                }}
              >
                <LabelGlyph color={color} size={12} />
                {l.name}
              </button>
            );
          })}
        </div>
      </div>

      <div className="detail-actions">
        {!trashed && (
          <>
            <button className="btn primary" disabled={!dirty} onClick={() => void save()}>
              保存
            </button>
            <button
              className="btn"
              onClick={() => requestLeave(() => {
                setDraft(item);
                setEditing(false);
              })}
            >
              返回
            </button>
            {!isNew && (
              <button className="btn" onClick={() => void onDuplicate()}>
                制作副本
              </button>
            )}
            <button
              className="btn"
              onClick={() => {
                if (isNew) {
                  void onDelete();
                  return;
                }
                setConfirmDel(true);
              }}
            >
              删除
            </button>
            {isNew && (
              <button className="btn" onClick={() => void saveAndCreate()}>
                保存并新建
              </button>
            )}
          </>
        )}
        {trashed && (
          <>
            <button className="btn primary" onClick={() => onRestore().catch((e) => notify(String(e), "error"))}>
              恢复
            </button>
            <button className="btn danger" onClick={() => setConfirmPurge(true)}>
              彻底删除
            </button>
          </>
        )}
      </div>
      {discardConfirm}
      {pendingLeave && (
        <Dialog title="放弃未保存的修改？" onClose={() => setPendingLeave(null)} width={380}>
          <div className="muted">当前条目有改动尚未保存，离开后这些改动会丢失。</div>
          <div className="detail-actions" style={{ marginTop: 16 }}>
            <button
              className="btn primary"
              onClick={() => {
                const action = pendingLeave.run;
                setPendingLeave(null);
                action();
              }}
            >
              放弃改动
            </button>
            <button className="btn" onClick={() => { setPendingLeave(null); void save(); }}>
              保存并离开
            </button>
            <button className="btn" onClick={() => setPendingLeave(null)}>取消</button>
          </div>
        </Dialog>
      )}
      {fieldDlg && (
        <Dialog
          title={fieldDlg.mode === "add" ? "添加字段" : "编辑字段"}
          onClose={() => setFieldDlg(null)}
          width={360}
        >
          <div className="muted small">字段名</div>
          <input
            className="input"
            autoFocus
            value={fLabel}
            placeholder="留空则按类型自动命名"
            onChange={(e) => setFLabel(e.target.value)}
          />
          <div className="muted small" style={{ marginTop: 10 }}>
            类型
          </div>
          <SelectMenu
            block
            value={fType}
            title="字段类型"
            options={FIELD_TYPES.map((t) => ({ value: t, label: typeLabel(t) }))}
            onChange={(v) => setFType(v as FieldType)}
          />
          {fType === "FILE" && (
            <div className="muted small" style={{ marginTop: 8 }}>
              文件内容会加密存进密码库，单个文件不超过 50KB。
            </div>
          )}
          <div className="row" style={{ justifyContent: "flex-end", gap: 8, marginTop: 14 }}>
            <button className="btn" onClick={() => setFieldDlg(null)}>
              取消
            </button>
            <button
              className="btn primary"
              onClick={() => {
                // 对齐手机端：字段名留空时用类型名兜底（密码、网址、动态验证码…）
                const label = fLabel.trim() || typeLabel(fType);
                const sensitive = fType === "PASSWORD" || fType === "SECRET" || fType === "TOTP";
                if (fieldDlg.mode === "add") {
                  patch({
                    fields: [...draft.fields, { id: newId(), label, value: "", type: fType, sensitive }],
                  });
                } else if (fieldDlg.mode === "notes") {
                  patch({ notesLabel: label, notesType: fType });
                } else {
                  patchField(fieldDlg.id, { label, type: fType, sensitive });
                }
                setFieldDlg(null);
              }}
            >
              {fieldDlg.mode === "add" ? "添加" : "保存"}
            </button>
          </div>
        </Dialog>
      )}
      {genFieldId && (
        <GeneratorDialog
          notify={notify}
          onClose={() => setGenFieldId(null)}
          onUse={(pw) => patchField(genFieldId, { value: pw })}
        />
      )}
      {qrFieldId && (
        <QrScanDialog
          onDecoded={(text) => {
            patchField(qrFieldId, { value: text });
            setQrFieldId(null);
            notify("已填入动态验证码密钥", "success");
          }}
          onClose={() => setQrFieldId(null)}
        />
      )}
      {historyDialog}
      {deleteConfirm}
      {purgeConfirm}
      {removeConfirm}
      <div className="spacer-16" />
    </div>
  );
}

/** 详情只依赖选中条目与回调；Toast、同步提示等无关状态变化时不必重渲染 */
export const ItemDetail = memo(ItemDetailInner);
