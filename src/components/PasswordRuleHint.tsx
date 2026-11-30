import { RULE_HINTS } from "../security";

/**
 * 主密码规则说明，常驻在输入框下方。
 *
 * 三行：长度与字符集、复杂度、禁止项。每行一个完整判断，用户扫一眼就知道要满足什么。
 * 只在「创建 / 修改主密码」处出现，解锁与导入界面不显示。
 * 文案来自 security.ts，与 Rust、Kotlin 两侧逐字一致。
 */
export function PasswordRuleHint() {
  return (
    <ul className="pw-rule-hint">
      {RULE_HINTS.map((rule) => (
        <li key={rule}>{rule}</li>
      ))}
    </ul>
  );
}
