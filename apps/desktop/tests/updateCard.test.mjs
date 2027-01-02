// 关于与更新卡：版本行的状态分支。
//
// 卡片通过 effect 拉数据，静态渲染只能看到「读取中…」，所以把「该显示什么」
// 拆成纯函数钉住：原生壳的运行时版本、预览环境里的 unknown、以及真正的读取失败
// 是三种不同状态，混成一个词会让用户以为版本信息坏了。

import assert from "node:assert/strict";
import test from "node:test";
import { installBrowserDoubles, startModuleLoader } from "./harness.mjs";

const loader = await startModuleLoader();
// 和其余渲染测试一样，先编译一个 SCSS 再装最小 DOM 替身：sass 的 Node 实现在
// 替身生效后加载会崩。
await loader.load("/src/features/settings/SettingsPage.module.scss");
installBrowserDoubles();
test.after(() => loader.close());

const card = await loader.load("/src/features/settings/UpdateCard.tsx");
const startupCheck = await loader.load("/src/features/settings/startupUpdateCheck.ts");
const updateFailure = await loader.load("/src/features/settings/updateFailure.ts");
const whatsNew = await loader.load("/src/features/settings/whatsNew.ts");

test("原生壳读到运行时版本就原样显示", () => {
  assert.equal(card.versionLabel("1.9.0", true, null), "1.9.0");
});

test("预览环境把 unknown 说成开发预览，而不是读取失败", () => {
  assert.equal(card.versionLabel("unknown", false, null), "开发预览");
});

test("原生壳报 unknown 时不掩盖异常", () => {
  assert.equal(card.versionLabel("unknown", true, null), "unknown");
});

test("没读到值时区分读取中与读取失败", () => {
  assert.equal(card.versionLabel(null, true, null), "读取中…");
  assert.equal(card.versionLabel(null, false, "fetch failed"), "读取失败");
});

test("静默更新检查会提取元数据并立即释放原生资源句柄", async () => {
  startupCheck.resetAvailableUpdateStateForTests();
  let closed = false;
  const found = await startupCheck.runSilentUpdateCheck(async () => ({
    version: "2.0.8",
    currentVersion: "2.0.7",
    body: "  新增启动更新提示  ",
    close: async () => {
      closed = true;
    },
  }));
  assert.deepEqual(found, {
    version: "2.0.8",
    currentVersion: "2.0.7",
    notes: "新增启动更新提示",
  });
  assert.equal(closed, true, "检查后必须立刻释放原生 Update 句柄");
  startupCheck.resetAvailableUpdateStateForTests();
});

test("静默更新检查遇到网络或清单错误时静默返回 null", async () => {
  startupCheck.resetAvailableUpdateStateForTests();
  const found = await startupCheck.runSilentUpdateCheck(async () => {
    throw new Error("Could not fetch a valid release JSON from the remote.");
  });
  assert.equal(found, null);
  startupCheck.resetAvailableUpdateStateForTests();
});

test("远端缺少有效更新清单时会归类为 manifest 并给出中文提示", () => {
  const failure = updateFailure.classifyUpdateFailure(
    new Error("Could not fetch a valid release JSON from the remote."),
  );
  assert.equal(failure.kind, "manifest");
  assert.match(updateFailure.describeUpdateFailure(failure), /latest\.json/);
});

test("更新检查策略为 1 小时定时复查且前台补查按 15 分钟节流", async () => {
  assert.equal(startupCheck.RECHECK_INTERVAL_MS, 60 * 60 * 1_000);
  assert.equal(startupCheck.FOREGROUND_THROTTLE_MS, 15 * 60 * 1_000);

  startupCheck.resetAvailableUpdateStateForTests();
  let calls = 0;
  const checker = async () => {
    calls += 1;
    return null;
  };

  // 启动首检完成前（lastCheckAt === 0）不抢跑前台补查。
  assert.equal(startupCheck.recheckIfStale(1_000_000, checker), null);
  assert.equal(calls, 0);

  const base = 1_000_000;
  await startupCheck.runSilentUpdateCheck(checker, base);
  assert.equal(calls, 1);

  // 未满 15 分钟切回前台应节流跳过。
  assert.equal(startupCheck.recheckIfStale(base + startupCheck.FOREGROUND_THROTTLE_MS - 1, checker), null);
  assert.equal(calls, 1);

  // 满 15 分钟切回前台应触发一次补查，并更新时间戳。
  const next = base + startupCheck.FOREGROUND_THROTTLE_MS;
  await startupCheck.recheckIfStale(next, checker);
  assert.equal(calls, 2);

  assert.equal(startupCheck.recheckIfStale(next + 1_000, checker), null);
  assert.equal(calls, 2);

  // 失败检查仅触发短退避（1 分钟），不阻塞 15 分钟。
  startupCheck.resetAvailableUpdateStateForTests();
  let failCalls = 0;
  const failing = async () => {
    failCalls += 1;
    throw new Error("offline");
  };
  await startupCheck.runSilentUpdateCheck(failing, base);
  assert.equal(failCalls, 1);
  assert.equal(startupCheck.recheckIfStale(base + startupCheck.FAILURE_RETRY_COOLDOWN_MS - 1, failing), null);
  assert.equal(failCalls, 1);
  await startupCheck.recheckIfStale(base + startupCheck.FAILURE_RETRY_COOLDOWN_MS, checker);
  assert.equal(calls, 3);

  startupCheck.resetAvailableUpdateStateForTests();
});

test("更新日志版本号排序、预览过滤与 Markdown 解析行为正确", () => {
  assert.ok(whatsNew.compareVersions("2.0.10", "2.0.9") > 0);
  assert.ok(whatsNew.compareVersions("2.0.9", "2.0.9-beta.1") > 0);
  assert.ok(whatsNew.compareVersions("2.0.9-beta.2", "2.0.9-beta.1") > 0);

  const sample = [
    { version: "2.0.10", status: "draft", items: [{ type: "new", "zh-CN": "新功能", "en-US": "New", "ru-RU": "Новое" }] },
    { version: "2.0.9", status: "approved", items: [] },
    { version: "2.0.8", status: "approved", items: [{ type: "fix", "zh-CN": "修复问题", "en-US": "Fix", "ru-RU": "Фикс" }] },
  ];
  assert.deepEqual(whatsNew.entriesUpTo(sample, null), []);
  assert.deepEqual(whatsNew.entriesUpTo(sample, "2.0.9").map((e) => e.version), ["2.0.8"]);
  assert.deepEqual(whatsNew.entriesUpTo(sample, "unknown").map((e) => e.version), ["2.0.10", "2.0.8"]);

  const parsed = whatsNew.parseReleaseNotes("### 新增\n- 支持近期更新\n\n### 修复\n- 修复自启引号\n\n---\n下载说明");
  assert.deepEqual(parsed, {
    kind: "items",
    items: [
      { type: "new", text: "支持近期更新" },
      { type: "fix", text: "修复自启引号" },
    ],
  });
  assert.deepEqual(
    whatsNew.parseReleaseNotes("### 维护更新\n- 构建与依赖维护\n\n***\n下载说明"),
    { kind: "items", items: [{ type: "improve", text: "构建与依赖维护" }] },
  );
  assert.deepEqual(
    whatsNew.parseReleaseNotes("### 优化\n- [修复] 行内标签优先"),
    { kind: "items", items: [{ type: "fix", text: "行内标签优先" }] },
  );
  assert.deepEqual(
    whatsNew.parseReleaseNotes("### 新增\n- 已知\n\n### 未知小节\n- 不能丢"),
    { kind: "raw", text: "### 新增\n- 已知\n\n### 未知小节\n- 不能丢" },
  );
  assert.deepEqual(whatsNew.parseReleaseNotes("旧版纯文本说明"), { kind: "raw", text: "旧版纯文本说明" });
  assert.equal(whatsNew.releaseTagUrl("2.0.9"), "https://github.com/wushij/byok/releases/tag/byok-v2.0.9");
});
