import assert from "node:assert/strict";
import test from "node:test";

import { compareTitle, sortLabels } from "../src/titleOrder.ts";

const sorted = (titles: string[]) => [...titles].sort(compareTitle);

test("数字按数值排序，不按字典序", () => {
  assert.deepEqual(sorted(["11", "12", "13", "2", "3", "1"]), ["1", "2", "3", "11", "12", "13"]);
});

test("带编号的标题按编号大小排", () => {
  assert.deepEqual(sorted(["条目10", "条目2", "条目20", "条目1"]), [
    "条目1",
    "条目2",
    "条目10",
    "条目20",
  ]);
});

test("中文按拼音，汉字整体排在英文之前", () => {
  assert.deepEqual(sorted(["张", "李", "王"]), ["李", "王", "张"]);
  assert.deepEqual(sorted(["apple", "张", "Zebra"]), ["张", "apple", "Zebra"]);
});

test("符号与数字排在汉字之前", () => {
  assert.deepEqual(sorted(["支付宝", "2024 账单", "#标签", "微信"]), [
    "#标签",
    "2024 账单",
    "微信",
    "支付宝",
  ]);
});

test("大小写不参与主序", () => {
  const list = sorted(["abd", "ABC", "abc"]);
  assert.equal(list.at(-1), "abd");
  assert.deepEqual(new Set(list.slice(0, 2)), new Set(["ABC", "abc"]));
});

test("全角数字同样按数值排序", () => {
  assert.deepEqual(sorted(["１１", "２", "３", "1"]), ["1", "２", "３", "１１"]);
});

test("前导零按数值相等处理", () => {
  const list = sorted(["1", "01", "2"]);
  assert.equal(list.at(-1), "2");
  assert.deepEqual(new Set(list.slice(0, 2)), new Set(["1", "01"]));
});

test("完整优先级：符号 < 数字 < 汉字 < 英文 < 其它文字", () => {
  assert.deepEqual(sorted(["Zebra", "阿", "2024", "#tag", "Привет"]), [
    "#tag",
    "2024",
    "阿",
    "Zebra",
    "Привет",
  ]);
});

test("前缀相同时短的在前", () => {
  assert.equal(compareTitle("abc", "abc1") < 0, true);
  assert.equal(compareTitle("条目", "条目 2") < 0, true);
});

test("标签先按排序位，再按名字", () => {
  const labels = [
    { sortOrder: 0, name: "条目11" },
    { sortOrder: 0, name: "条目2" },
    { sortOrder: -1, name: "置顶" },
  ];
  assert.deepEqual(
    sortLabels(labels).map((l) => l.name),
    ["置顶", "条目2", "条目11"]
  );
});
