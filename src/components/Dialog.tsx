import { useEffect, useRef, type ReactNode } from "react";

/** 弹窗外壳：不能点外部关闭、不能 Esc 关闭；关闭统一走右上角 X（无底部关闭按钮，v1 项 0）。 */
export function Dialog({
  title,
  onClose,
  onBack,
  children,
  width,
  className,
}: {
  title: string;
  onClose: () => void;
  /** 多级视图（如标签管理的列表 → 编辑）用：标题左侧显示返回箭头 */
  onBack?: () => void;
  children: ReactNode;
  width?: number;
  className?: string;
}) {
  const ref = useRef<HTMLDivElement>(null);

  // 捕获阶段吞掉 Esc —— 弹窗只能通过右上角 X 自己关闭
  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") {
        e.stopPropagation();
        e.preventDefault();
      }
    };
    document.addEventListener("keydown", onKey, true);
    return () => document.removeEventListener("keydown", onKey, true);
  }, []);

  // 把键盘焦点保持在弹窗内（点击外部后 Tab 不会跑到背景页面）
  useEffect(() => {
    ref.current?.focus();
  }, []);

  return (
    <div className="dialog-overlay">
      <div
        className={`dialog-panel${className ? ` ${className}` : ""}`}
        style={width ? { width } : undefined}
        tabIndex={-1}
        ref={ref}
      >
        <div className="dialog-header">
          {onBack && (
            <button className="dialog-back" onClick={onBack} title="返回" aria-label="返回">
              ←
            </button>
          )}
          <div className="dialog-title">{title}</div>
          <button className="dialog-x" onClick={onClose} title="关闭" aria-label="关闭">
            ✕
          </button>
        </div>
        <div className="dialog-body">{children}</div>
      </div>
    </div>
  );
}
