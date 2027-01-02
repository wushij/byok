import assert from "node:assert/strict";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import test from "node:test";
import {
  checkWhatsNewDirectory,
  renderReleaseNotes,
  validateWhatsNewEntry,
} from "./check-whats-new.mjs";

const validEntry = (overrides = {}) => ({
  version: "2.0.10",
  status: "approved",
  items: [
    {
      type: "improve",
      "zh-CN": "每小时检查一次更新，切回窗口也会按需补查",
      "en-US": "Check for updates hourly and on window focus",
      "ru-RU": "Проверка обновлений раз в час и при фокусе окна",
    },
    {
      type: "fix",
      "zh-CN": "修复含空格路径下开机自启失效的问题",
      "en-US": "Fix Windows autostart with spaces in install path",
      "ru-RU": "Исправлен автозапуск с пробелами в пути",
    },
  ],
  ...overrides,
});

test("合法的 approved 条目通过发版门禁并正确渲染分组 Markdown", () => {
  const entry = validEntry();
  assert.deepEqual(validateWhatsNewEntry(entry, "2.0.10", { requireApproved: true }), []);
  const rendered = renderReleaseNotes(entry);
  assert.match(rendered, /### 优化\n- 每小时检查一次更新/);
  assert.match(rendered, /### 修复\n- 修复含空格路径下开机自启失效的问题/);
  assert.match(rendered, /---\n从下方资源中下载 BYOK Windows 安装包/);
});

test("draft 条目在 CI 普通检查下允许，但在发版门禁下会被拦截", () => {
  const draft = validEntry({ status: "draft" });
  assert.deepEqual(validateWhatsNewEntry(draft, "2.0.10", { requireApproved: false }), []);
  const errors = validateWhatsNewEntry(draft, "2.0.10", { requireApproved: true });
  assert.equal(errors.length, 1);
  assert.match(errors[0], /approved/);
});

test("缺少三语字段、非法类型、版本不一致均报错", () => {
  const broken = validEntry({
    version: "2.0.9",
    status: "pending",
    items: [{ type: "chore", "zh-CN": "测试", "en-US": "", "ru-RU": "тест" }],
  });
  const errors = validateWhatsNewEntry(broken, "2.0.10", { requireApproved: true });
  assert.ok(errors.some((e) => e.includes("version")));
  assert.ok(errors.some((e) => e.includes("status")));
  assert.ok(errors.some((e) => e.includes("type")));
  assert.ok(errors.some((e) => e.includes("en-US")));
});

test("空 items 维护版本允许通过并渲染维护说明", () => {
  const entry = validEntry({ items: [] });
  assert.deepEqual(validateWhatsNewEntry(entry, "2.0.10", { requireApproved: true }), []);
  assert.match(renderReleaseNotes(entry), /维护更新/);
});

test("目录检查会拦截缺失的目标版本 JSON、路径穿越并校验全部历史文件", () => {
  const tmp = fs.mkdtempSync(path.join(os.tmpdir(), "byok-whats-new-"));
  try {
    const traversal = checkWhatsNewDirectory({ dir: tmp, version: "../../secret", validateAll: false });
    assert.equal(traversal.ok, false);
    assert.match(traversal.errors.join("\n"), /非法版本号/);

    const multiline = validateWhatsNewEntry(
      validEntry({
        items: [{ type: "fix", "zh-CN": "第一行\n第二行", "en-US": "ok", "ru-RU": "ok" }],
      }),
      "2.0.10",
      { requireApproved: true },
    );
    assert.ok(multiline.some((e) => e.includes("换行")));

    fs.writeFileSync(path.join(tmp, "2.0.9.json"), JSON.stringify(validEntry({ version: "2.0.9" })));
    const missing = checkWhatsNewDirectory({ dir: tmp, version: "2.0.10", validateAll: true });
    assert.equal(missing.ok, false);
    assert.match(missing.errors.join("\n"), /2\.0\.10/);

    fs.writeFileSync(path.join(tmp, "2.0.10.json"), JSON.stringify(validEntry({ status: "draft" })));
    const ciPass = checkWhatsNewDirectory({ dir: tmp, version: "2.0.10", requireApproved: false, validateAll: true });
    assert.equal(ciPass.ok, true);
    const releaseFail = checkWhatsNewDirectory({ dir: tmp, version: "2.0.10", requireApproved: true, validateAll: true });
    assert.equal(releaseFail.ok, false);
  } finally {
    fs.rmSync(tmp, { recursive: true, force: true });
  }
});
