/**
 * Esc 关闭分发器：按“后注册先处理”的栈顺序关闭最顶层浮层。
 *
 * 桌面端存在多层可关闭浮层：弹窗（Dialog）、弹窗内的下拉（SelectMenu），
 * 以及弹窗嵌套弹窗（关于 → 完整许可）。若各自监听 document 的 keydown，
 * 一次 Esc 会把多层一起关掉。这里统一在捕获阶段分发，只调用栈顶处理器：
 *   - 下拉打开时它最后注册，Esc 先关下拉，弹窗保留；
 *   - 嵌套弹窗时子弹窗最后注册，Esc 先关子弹窗，父弹窗保留；
 *   - 无浮层时不拦截，交给页面内控件（如搜索框 Esc 清空）自行处理。
 */
type Handler = () => void;

const stack: Handler[] = [];
let installed = false;

function onKeyDown(e: KeyboardEvent) {
  if (e.key !== "Escape") return;
  const top = stack[stack.length - 1];
  if (!top) return; // 没有浮层，事件照常冒泡给页面控件
  e.preventDefault();
  e.stopPropagation();
  top();
}

/** 注册一个 Esc 处理器并返回注销函数。后注册者位于栈顶、优先处理。 */
export function pushEsc(handler: Handler): () => void {
  if (!installed) {
    document.addEventListener("keydown", onKeyDown, true);
    installed = true;
  }
  stack.push(handler);
  return () => {
    const i = stack.lastIndexOf(handler);
    if (i >= 0) stack.splice(i, 1);
  };
}
