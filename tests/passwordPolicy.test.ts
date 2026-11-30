import assert from "node:assert/strict";
import test from "node:test";

import {
  categories,
  isAsciiPrintable,
  isCommon,
  isRepeatedPattern,
  validateMasterPassword,
} from "../src/security.ts";

/**
 * 与 Rust `sp/policy.rs`、Kotlin `core/security/PasswordPolicy.kt` 逐条对齐的用例表。
 * 三处实现只要有一处偏离，这套用例就会失败。
 */
const ACCEPT = [
  "Abc123!@", // 8 位 4 类
  "Tr0ub4dor&3", // 11 位 4 类
  "thequickbrownfoxjumpsoverthelazydog", // 35 位，仅 1 类但达到豁免线
  "aB3!xY7@", // 8 位 4 类
  "TheQuickBrownFox2026", // 20 位，3 类
];

const REJECT: Array<[string, string]> = [
  ["Abc123!", "至少 8 位"],
  ["12345678", "不能只用数字"],
  ["123456789012", "不能只用数字"],
  ["password", "过于简单"],
  ["P@ssw0rd", "过于简单"],
  ["aaaaaaaa", "重复片段"],
  ["abcabcabc", "重复片段"],
  ["abcdefgh", "3 类"],
  ["abcdefg1", "3 类"],
  ["我的密码", "英文字母"],
  ["我的密码库主密码", "英文字母"],
  ["密码Abc123", "英文字母"],
  // 含空格一律拒绝：末尾空格看不见，安卓密码键盘也打不出来
  ["correct horse battery staple", "不能包含空格"],
  ["Abc 123!@", "不能包含空格"],
  ["Abc123!@ ", "不能包含空格"],
];

test("通过用例：全部应无错误", () => {
  for (const pw of ACCEPT) {
    assert.equal(validateMasterPassword(pw), null, `应通过却被拒绝：${pw}`);
  }
});

test("拒绝用例：错误消息要指向具体原因", () => {
  for (const [pw, needle] of REJECT) {
    const err = validateMasterPassword(pw);
    assert.ok(err, `应拒绝却通过：${pw}`);
    assert.ok(err.includes(needle), `${pw} 的错误消息不含「${needle}」：${err}`);
  }
});

/**
 * 汉字、全角字母、兼容汉字、emoji 都必须被字符集挡下：它们与半角/统一汉字视觉相同、
 * 字节不同，是「库能建却打不开」的根源。
 */
test("非 ASCII 的同形字符一律拒绝", () => {
  const bad = [
    "Ａbc123!@", // 全角 A
    "Abc123!@\uFF21", // 末尾全角 A
    "Abc123!@😀",
    "Abc123!@\u3000", // 全角空格
    "Abc123!@é",
  ];
  for (const pw of bad) {
    assert.equal(isAsciiPrintable(pw), false, `应被判为非 ASCII：${pw}`);
    assert.ok(validateMasterPassword(pw), `应被拒绝：${pw}`);
  }
});

/** 半角空格不在允许区间：末尾空格肉眼不可见，安卓密码键盘也没有空格键。 */
test("半角空格一律拒绝", () => {
  for (const pw of ["Abc 123!@", "Abc123!@ ", " Abc123!@", "correct horse battery staple"]) {
    assert.equal(isAsciiPrintable(pw), false, `应被判为字符集外：${pw}`);
    assert.equal(validateMasterPassword(pw), "主密码不能包含空格");
  }
  // Tab、换行同样不在区间内，走的是字符集那条提示
  assert.ok(validateMasterPassword("Abc123!@\t"));
});

test("长度按字符数直接计算，不再有汉字折算", () => {
  assert.ok(validateMasterPassword("aB3!xY7")); // 7 位
  assert.equal(validateMasterPassword("aB3!xY7@"), null); // 8 位
});

test("字符类别按 ASCII 划分", () => {
  assert.equal(categories("abc"), 1);
  assert.equal(categories("aB1"), 3);
  assert.equal(categories("aB1!"), 4);
});

test("leet 变体归一化后命中弱口令表", () => {
  assert.ok(isCommon("p@ssw0rd"));
  assert.ok(isCommon("PASSWORD"));
  assert.ok(isCommon("MySafePass"));
  assert.ok(!isCommon("Tr0ub4dor&3"));
});

test("周期重复片段判定", () => {
  assert.ok(isRepeatedPattern("abcabcabc"));
  assert.ok(isRepeatedPattern("Aa1!Aa1!"));
  assert.ok(!isRepeatedPattern("Aa1!xY7@"));
});
