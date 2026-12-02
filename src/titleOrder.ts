/**
 * 标题、标签名的排序规则，与 Android 端 `TitleOrder.kt` 保持同构。
 *
 * 规则：符号 < 数字 < 汉字 < 拉丁字母 < 其它文字。
 *
 * 为什么不直接把整串交给 `localeCompare`：ICU 的 zh 规则会把汉字整体重排到
 * 拉丁字母之前（`[reorder Hani]`），但 JDK 的 `Collator` 没有这一步，同一段代码
 * 在 Node / WebView 与单元测试里会排出一正一反两种结果。把「跨语种顺序」显式
 * 定下来，比较结果就只取决于本文件，不再取决于运行环境的 ICU 数据。
 *
 * 同语种内部仍交给 ICU：汉字按拼音、字母按字母序、大小写不参与比较。
 * 数字单独切段按数值比较（含全角数字），"11" 不会排到 "2" 前面。
 */

/** 段级别：数值越小越靠前。 */
const RANK_SYMBOL = 0;
const RANK_NUMBER = 1;
const RANK_HAN = 2;
const RANK_LATIN = 3;
const RANK_LETTER = 4;

const RE_HAN = /\p{Script=Han}/u;
const RE_LATIN = /\p{Script=Latin}/u;
const RE_LETTER = /\p{L}/u;

/** 只对同语种文本使用；跨语种已由段级别决定，这里让 ICU 专注拼音与字母序。 */
const collator = new Intl.Collator("zh-Hans-CN", { sensitivity: "base" });

/** 全角数字也算数字（中文输入法下常见），与 Android 端同一套判定。 */
function digitValue(ch: string): number {
  const cp = ch.codePointAt(0)!;
  if (cp >= 0x30 && cp <= 0x39) return cp - 0x30;
  if (cp >= 0xff10 && cp <= 0xff19) return cp - 0xff10;
  return -1;
}

/** 文本段的级别由首字符决定；空段按符号处理。 */
function rankOfText(s: string): number {
  for (const ch of s) {
    if (RE_HAN.test(ch)) return RANK_HAN;
    if (RE_LATIN.test(ch)) return RANK_LATIN;
    if (RE_LETTER.test(ch)) return RANK_LETTER;
    return RANK_SYMBOL;
  }
  return RANK_SYMBOL;
}

/** 两段纯数字按数值比较：去掉前导零后先比位数，再逐位比。 */
function compareNumber(a: string, ai: number, aj: number, b: string, bi: number, bj: number): number {
  let i = ai;
  let j = bi;
  while (i < aj && digitValue(a[i]) === 0) i++;
  while (j < bj && digitValue(b[j]) === 0) j++;
  if (aj - i !== bj - j) return aj - i - (bj - j);
  for (; i < aj; i++, j++) {
    const d = digitValue(a[i]) - digitValue(b[j]);
    if (d !== 0) return d;
  }
  return 0;
}

/** 标题比较：自然序 + 显式语种分组。 */
export function compareTitle(a: string, b: string): number {
  let i = 0;
  let j = 0;
  while (i < a.length && j < b.length) {
    const aDigit = digitValue(a[i]) >= 0;
    const bDigit = digitValue(b[j]) >= 0;

    if (aDigit && bDigit) {
      const startA = i;
      const startB = j;
      while (i < a.length && digitValue(a[i]) >= 0) i++;
      while (j < b.length && digitValue(b[j]) >= 0) j++;
      const byNumber = compareNumber(a, startA, i, b, startB, j);
      if (byNumber !== 0) return byNumber;
      continue;
    }

    // 一段数字、一段文本：数字级别固定为 1，文本按其首字符定级别。
    if (aDigit || bDigit) {
      const rankA = aDigit ? RANK_NUMBER : rankOfText(a.slice(i));
      const rankB = bDigit ? RANK_NUMBER : rankOfText(b.slice(j));
      return rankA - rankB;
    }

    const startA = i;
    const startB = j;
    while (i < a.length && digitValue(a[i]) < 0) i++;
    while (j < b.length && digitValue(b[j]) < 0) j++;
    const textA = a.slice(startA, i);
    const textB = b.slice(startB, j);
    const rankA = rankOfText(textA);
    const rankB = rankOfText(textB);
    if (rankA !== rankB) return rankA - rankB;
    const byText = collator.compare(textA, textB);
    if (byText !== 0) return byText;
  }

  // 有一边先用完：短的在前（"abc" < "abc1"）。
  if (i < a.length) return 1;
  if (j < b.length) return -1;
  // 主序完全相同（"01" 与 "1"、"ABC" 与 "abc"）：用原始串定序，保证排序稳定。
  return a < b ? -1 : a > b ? 1 : 0;
}

/** 标签排序：先按手动排序位，同一位再按名字。与 Android 端 `labelComparator()` 同构。 */
export function sortLabels<T extends { sortOrder: number; name: string }>(labels: readonly T[]): T[] {
  return [...labels].sort((a, b) => a.sortOrder - b.sortOrder || compareTitle(a.name, b.name));
}
