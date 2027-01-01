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
