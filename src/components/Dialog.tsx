import { useEffect, useRef, type ReactNode } from "react";
import { pushEsc } from "../escDismiss";

/** 弹窗外壳：点外部不关闭；关闭走右上角 X 或 Esc（经全局栈，只关最顶层浮层）。 */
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

  // Esc 关闭：注册到全局栈，只关最顶层浮层（嵌套弹窗/下拉不会被一次 Esc 全关）。
  // onClose 每次渲染可能变化，用 ref 指向最新的处理函数，注册 effect 只跑一次。
  const closeRef = useRef(onClose);
  closeRef.current = onClose;
  useEffect(() => pushEsc(() => closeRef.current()), []);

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
