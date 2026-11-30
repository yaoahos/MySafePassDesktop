import assert from "node:assert/strict";
import test from "node:test";

import { releaseNotes } from "../src/utils.ts";

/** 更新弹窗对 GitHub Release 正文的解析：标题要丢掉，8 条变更一条不少。 */
const body = `**2026/11/29 · 1.0.0**
- 变更：云端清单改用条件写，两个设备同时同步不再互相覆盖
- 变更：密码库文件名只由内容密钥决定，改名后仍同步同一个云端文件
- 变更：请勿让多个客户端同时开启自动同步并连接同一 WebDAV 目录，避免互相同步同一批文件产生覆盖或冲突
- 优化：条目编辑页去掉字段区顶部的「字段」标题
- 优化：「＋添加字段」按钮移到字段列表下方，与手机端位置一致
- 优化：新建登录条目时网址字段排在账号上方
- 优化：搜索框有内容时按 Esc 即可清空
- 修复：同步被占用或异常时界面一直停留「正在同步…」的问题
`;

test("releaseNotes 过滤版本标题，保留全部 8 条变更", () => {
  const notes = releaseNotes(body);
  assert.equal(notes.length, 8);
  assert.equal(notes.some((line) => line.includes("2026/11/29")), false);
  assert.equal(notes.some((line) => line.startsWith("*")), false);
  assert.equal(
    notes[1],
    "变更：密码库文件名只由内容密钥决定，改名后仍同步同一个云端文件"
  );
  assert.equal(
    notes[7],
    "修复：同步被占用或异常时界面一直停留「正在同步…」的问题"
  );
});

/** 检测弹窗不再截条数、也不截单行，内容超出由滚动区承载。 */
test("releaseNotes 不限制条数与单行长度", () => {
  const longLine = `优化：${"这是一段很长的更新说明".repeat(12)}`;
  const many = Array.from({ length: 12 }, (_, i) => `- 变更：第 ${i + 1} 条`).join("\n");
  const notes = releaseNotes(`${many}\n- ${longLine}`);

  assert.equal(notes.length, 13);
  assert.equal(notes[12], longLine);
  assert.equal(longLine.length > 90, true);
});
