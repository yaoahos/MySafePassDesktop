import { useCallback, useEffect, useRef, useState } from "react";
import { Icon } from "./icons";

/**
 * 自绘下拉选择器。
 *
 * 不用原生 <select>：它的展开层由 Windows / WebView2 直接绘制，固定灰底、
 * 无法用 CSS 覆盖，在浅色和深色主题下都很突兀。这里用按钮 + 浮层重实现，
 * 外观跟随主题变量。
 *
 * 浮层用 fixed 定位并按视口坐标摆放：设置页与字段对话框的内容区都是
 * overflow:auto，absolute 浮层会被裁掉；空间不足时自动向上展开。
 */
export type SelectOption = { value: string; label: string };

type Anchor = { left: number; width: number; top: number; up: boolean };

type Props = {
  value: string;
  options: SelectOption[];
  onChange: (value: string) => void;
  /** 悬停提示 */
  title?: string;
  /** 无障碍名称，默认取 title */
  ariaLabel?: string;
  /** 追加到触发按钮上的类（例如排序控件的尺寸类） */
  triggerClassName?: string;
  /** 占满父容器宽度；默认按内容宽度收缩 */
  block?: boolean;
};

const MENU_GAP = 6;
const MENU_MAX_HEIGHT = 268;
const ITEM_HEIGHT = 34;

export function SelectMenu({
  value,
  options,
  onChange,
  title,
  ariaLabel,
  triggerClassName,
  block,
}: Props) {
  const [anchor, setAnchor] = useState<Anchor | null>(null);
  const boxRef = useRef<HTMLDivElement>(null);
  const menuRef = useRef<HTMLDivElement>(null);
  const open = anchor !== null;

  const close = useCallback(() => setAnchor(null), []);

  const openMenu = () => {
    const el = boxRef.current;
    if (!el) return;
    const r = el.getBoundingClientRect();
    const wanted = Math.min(MENU_MAX_HEIGHT, options.length * ITEM_HEIGHT + 12);
    const below = window.innerHeight - r.bottom - MENU_GAP;
    const above = r.top - MENU_GAP;
    const up = below < wanted && above > below;
    // 靠窗口右缘时把浮层拉回来，避免横向溢出。
    const left = Math.max(8, Math.min(r.left, window.innerWidth - r.width - 8));
    setAnchor({ left, width: r.width, top: up ? r.top - MENU_GAP : r.bottom + MENU_GAP, up });
  };

  useEffect(() => {
    if (!open) return;
    const onDown = (e: MouseEvent) => {
      const t = e.target as Node;
      if (!boxRef.current?.contains(t) && !menuRef.current?.contains(t)) close();
    };
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") close();
    };
    // fixed 浮层不会跟随容器滚动，滚动或缩放时直接收起，避免错位。
    document.addEventListener("mousedown", onDown);
    document.addEventListener("keydown", onKey);
    window.addEventListener("scroll", close, true);
    window.addEventListener("resize", close);
    return () => {
      document.removeEventListener("mousedown", onDown);
      document.removeEventListener("keydown", onKey);
      window.removeEventListener("scroll", close, true);
      window.removeEventListener("resize", close);
    };
  }, [open, close]);

  const current = options.find((o) => o.value === value)?.label ?? "";

  return (
    <div className={`select-menu${block ? " block" : ""}`} ref={boxRef}>
      <button
        type="button"
        className={`input select-trigger${triggerClassName ? ` ${triggerClassName}` : ""}`}
        title={title}
        aria-haspopup="listbox"
        aria-expanded={open}
        aria-label={ariaLabel ?? title}
        onClick={() => (open ? close() : openMenu())}
      >
        <span className="select-trigger-text">{current}</span>
        <Icon name="arrow-down" size={12} />
      </button>
      {anchor && (
        <div
          className="select-options"
          role="listbox"
          aria-label={ariaLabel ?? title}
          ref={menuRef}
          style={
            anchor.up
              ? {
                  left: anchor.left,
                  minWidth: anchor.width,
                  bottom: window.innerHeight - anchor.top,
                }
              : { left: anchor.left, minWidth: anchor.width, top: anchor.top }
          }
        >
          {options.map((o) => (
            <button
              key={o.value}
              type="button"
              role="option"
              aria-selected={o.value === value}
              className={`select-option${o.value === value ? " active" : ""}`}
              onClick={() => {
                onChange(o.value);
                close();
              }}
            >
              <span>{o.label}</span>
              {o.value === value && <Icon name="check" size={14} />}
            </button>
          ))}
        </div>
      )}
    </div>
  );
}
