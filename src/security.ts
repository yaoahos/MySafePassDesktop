/**
 * 主密码策略（前端即时校验）。
 *
 * 与后端 `src-tauri/src/sp/policy.rs`、Android `core/security/PasswordPolicy.kt` 三处语义必须完全一致，
 * 共享同一组测试用例（tests/passwordPolicy.test.ts 与 Rust/Kotlin 的用例表逐条对应）。
 *
 * 字符集只允许 ASCII 可打印字符（0x21–0x7E），且不含空格。原因不是编码——两端都按 UTF-8
 * 派生，汉字本身能跨端互读；问题在输入侧：同一把中文主密码在不同输入法、不同设备上可能产生
 * 肉眼相同但码点不同的字节序列（兼容汉字 U+F900–FAFF、全角 `Ａ` 与半角 `A`、IVS 变体选择符），
 * 一旦如此，库能建、却再也打不开。限制字符集从根上消除这一类不可恢复的故障。
 *
 * 空格单独禁掉的理由是「看不见」：末尾空格界面上不可见，复制粘贴时被带入或被裁掉都无从察觉；
 * 安卓密码键盘多数没有空格键，同一把含空格的密码在手机上根本敲不出来。
 *
 * 解锁、导入、云端恢复只校验非空，不走新建/改密时的本策略。
 */

export const MIN_LENGTH = 8;
/** 达到这个长度就豁免类别要求。 */
export const EXEMPT_LENGTH = 12;
export const MIN_CATEGORIES = 3;

/**
 * 界面上常驻的规则说明，共三行：长度与字符集、短密码的复杂度、全长度适用的禁止项。
 * 第三行写明「任意长度」是为了和第二行的「不足 12 位」形成对照——两者不是重复：
 * 第二行 12 位以上豁免，第三行不豁免。与 Rust、Kotlin 两侧逐字一致。
 */
export const RULE_HINTS = [
  "至少 8 位，只用英文字母、数字和符号",
  "不足 12 位需含数字、大写、小写、符号中的 3 类",
  "任意长度均不可为纯数字、常见弱口令或重复片段",
] as const;

/** 与 Rust `strength::COMMON_PASSWORDS` 逐条一致。 */
const COMMON_PASSWORDS = [
  "123456", "123456789", "qwerty", "password", "111111", "12345678", "abc123",
  "1234567", "password1", "12345", "1234567890", "iloveyou", "000000", "123123",
  "admin", "letmein", "welcome", "monkey", "dragon", "sunshine", "princess",
  "football", "baseball", "master", "shadow", "superman", "qazwsx", "666666",
  "888888", "woaini", "5201314", "a123456", "123qwe", "zxcvbnm", "asdfgh",
  "qwertyuiop", "1qaz2wsx", "passw0rd", "p@ssw0rd", "root", "guest", "test",
];

/** 与产品相关、用户最容易顺手写成主密码的词。 */
const PRODUCT_WEAK = [
  "mysafepass", "safepassword", "spvpassword", "changeme", "secret", "default",
];

/** `!` 到 `~` 的 ASCII 可打印区间，**不含空格**。汉字、全角字符、emoji 都不在其中。 */
export function isAsciiPrintable(password: string): boolean {
  for (const ch of password) {
    const cp = ch.codePointAt(0) ?? 0;
    if (cp < 0x21 || cp > 0x7e) return false;
  }
  return true;
}

/** 数字 / 小写 / 大写 / 其它（符号）。字符集已排除空格，这里的「其它」只剩符号。 */
export function categories(password: string): number {
  let lower = false;
  let upper = false;
  let digit = false;
  let other = false;
  for (const ch of password) {
    if (ch >= "a" && ch <= "z") lower = true;
    else if (ch >= "A" && ch <= "Z") upper = true;
    else if (ch >= "0" && ch <= "9") digit = true;
    else other = true;
  }
  return [lower, upper, digit, other].filter(Boolean).length;
}

/** 小写 + leet 还原 + 去掉非字母数字，让 `P@ssw0rd` 与 `password` 落到同一个形状。 */
function normalize(password: string): string {
  let out = "";
  for (const raw of password.toLowerCase()) {
    let ch = raw;
    switch (raw) {
      case "0": ch = "o"; break;
      case "1": ch = "i"; break;
      case "3": ch = "e"; break;
      case "4": ch = "a"; break;
      case "5": ch = "s"; break;
      case "7": ch = "t"; break;
      case "@": ch = "a"; break;
      case "$": ch = "s"; break;
      case "!": ch = "i"; break;
      default: break;
    }
    if ((ch >= "a" && ch <= "z") || (ch >= "0" && ch <= "9")) out += ch;
  }
  return out;
}

const NORMALIZED_WEAK = new Set(
  [...COMMON_PASSWORDS, ...PRODUCT_WEAK].map(normalize).filter((s) => s.length > 0)
);

export function isCommon(password: string): boolean {
  const shape = normalize(password);
  return shape.length > 0 && NORMALIZED_WEAK.has(shape);
}

/** 整个口令由更短的片段重复构成，如 `abcabcabc`、`Aa1!Aa1!`。 */
export function isRepeatedPattern(password: string): boolean {
  const points = Array.from(password);
  const len = points.length;
  if (len < 2) return false;
  for (let period = 1; period <= Math.floor(len / 2); period++) {
    if (len % period !== 0) continue;
    let same = true;
    for (let i = period; i < len; i++) {
      if (points[i] !== points[i % period]) {
        same = false;
        break;
      }
    }
    if (same) return true;
  }
  return false;
}

/**
 * 校验新设的主密码，返回可直接展示的错误消息；`null` 表示通过。
 *
 * 只用于「创建/修改主密码」。解锁、导入、从云端恢复输入的是既有密码，不能套用这条策略
 * ——否则用中文主密码建的库会打不开。
 */
export function validateMasterPassword(password: string): string | null {
  // 空格单独先判，给出比「只允许字母数字符号」更直接的提示。
  if (password.includes(" ")) {
    return "主密码不能包含空格";
  }
  if (!isAsciiPrintable(password)) {
    return "主密码只能包含英文字母、数字和符号";
  }
  if (password.length < MIN_LENGTH) {
    return `主密码至少 ${MIN_LENGTH} 位`;
  }
  if (password.length > 0 && /^[0-9]+$/.test(password)) {
    return "主密码不能只用数字";
  }
  if (isCommon(password)) {
    return "主密码过于简单";
  }
  if (isRepeatedPattern(password)) {
    return "主密码不能由重复片段构成";
  }
  if (password.length < EXEMPT_LENGTH && categories(password) < MIN_CATEGORIES) {
    // 走到这里说明长度不足 12，豁免条件不成立，提示里不再复述豁免规则。
    return "主密码需含数字、大写、小写、符号中的 3 类";
  }
  return null;
}
