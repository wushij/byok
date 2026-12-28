// 接入模块导航的行为测试。
//
// 顶栏只留一个「接入」入口：客户端数量只影响接入页里的切换项，不再让顶栏变长。
// 这里锁定三件事——清单是唯一来源、聚合状态的算法、切换项真的按清单渲染。

import assert from "node:assert/strict";
import test from "node:test";
import { createElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { MemoryRouter } from "react-router-dom";
import { installBrowserDoubles, startModuleLoader } from "./harness.mjs";

const loader = await startModuleLoader();
await loader.load("/src/shared/ui/Controls.module.scss");
installBrowserDoubles();
test.after(() => loader.close());

const idle = { cursorHarness: null, codexStatus: null, claudeStatus: null, claudeTakeover: null };
const state = (overrides) => ({ ...idle, ...overrides });

test("every client module is declared once, with its own path and status", async () => {
  const { harnessClients, harnessClientAt } = await loader.load("/src/features/harness/harnessClients.ts");

  assert.deepEqual(harnessClients.map((client) => client.id), ["cursor", "codex", "claude"]);
  assert.deepEqual(harnessClients.map((client) => client.path), ["/harness/cursor", "/harness/codex", "/harness/claude"]);
  for (const client of harnessClients) {
    assert.ok(client.label.length > 0, `${client.id} needs a label`);
    assert.ok(client.icon, `${client.id} needs an icon`);
    assert.equal(client.entry(idle).active, false, `${client.id} is not active before the first read`);
  }
  // 没读到状态就不算「在用本机网关」，也不能说成关着。
  assert.equal(harnessClients[0].entry(idle).status, null, "Cursor reports nothing before the first read");
  assert.equal(harnessClients[1].entry(idle).status.state, "checking", "Codex reports that it is still reading");
  assert.equal(harnessClients[2].entry(idle).status.state, "checking", "Claude reports that it is still reading");

  assert.equal(harnessClientAt("/harness/cursor")?.id, "cursor", "an exact client path resolves");
  assert.equal(harnessClientAt("/harness/codex/sessions")?.id, "codex", "a child path resolves to its client");
  assert.equal(harnessClientAt("/models"), null, "a page outside the module resolves to nothing");
});

test("the top entry keeps a neutral tone while only some clients are in use", async () => {
  const { harnessEntryStatus } = await loader.load("/src/features/harness/harnessClients.ts");

  const none = harnessEntryStatus(idle);
  assert.equal(none.state, "none-active");
  assert.equal(none.tone, "idle");

  const cursorOnly = harnessEntryStatus(state({
    cursorHarness: { mode: "local", settings_applied: true },
  }));
  assert.equal(cursorOnly.state, "1-active");
  assert.equal(cursorOnly.tone, "idle");
  assert.match(cursorOnly.label, /1\/3/);

  // Codex 网关已启动但尚未写入客户端配置：客户端自己可以提醒，但"没全接"不该把总入口染黄。
  const pending = harnessEntryStatus(state({
    cursorHarness: { mode: "local", settings_applied: true },
    codexStatus: { enabled: true, listening: true, port: 43120, configured: false, config_conflict: false, restorable: false, conflicts: [], conflict_kind: "none", route_owned: false, managed_conflicts: [], managed_error: null, managed_scope: "local_system_only", chatgpt_signed_in: false, home: "x", calls: 0, last_error: null },
  }));
  assert.equal(pending.tone, "idle");

  // 2/3 在用，第 3 个只是没启用，整体保持中性。
  const partial = harnessEntryStatus(state({
    cursorHarness: { mode: "local", settings_applied: true },
    codexStatus: { enabled: true, listening: true, port: 43120, configured: true, config_conflict: false, restorable: true, conflicts: [], conflict_kind: "none", route_owned: true, managed_conflicts: [], managed_error: null, managed_scope: "local_system_only", chatgpt_signed_in: true, home: "x", calls: 0, last_error: null },
  }));
  assert.equal(partial.label, "2/3 已接入");
  assert.equal(partial.tone, "idle");

  // 真正的配置冲突仍然要红：这不是"还没全接"，而是需要处理的问题。
  const conflict = harnessEntryStatus(state({
    codexStatus: { enabled: true, listening: true, port: 43120, configured: false, config_conflict: true, restorable: false, conflicts: [], conflict_kind: "foreign_provider", route_owned: false, managed_conflicts: [], managed_error: null, managed_scope: "local_system_only", chatgpt_signed_in: true, home: "x", calls: 0, last_error: null },
  }));
  assert.equal(conflict.tone, "bad");
  assert.equal(conflict.label, "未接入", "a conflict is not counted as an active client");
});

test("the page-level switch renders one entry per declared client with its own status", async () => {
  const { HarnessTabs } = await loader.load("/src/features/harness/HarnessTabs.tsx");
  const { TooltipProvider } = await loader.load("/src/shared/ui/Tooltip.tsx");

  const markup = renderToStaticMarkup(createElement(
    TooltipProvider,
    null,
    createElement(
      MemoryRouter,
      { initialEntries: ["/harness/codex"] },
      createElement(HarnessTabs, {
        state: state({
          cursorHarness: { mode: "local", settings_applied: true },
          codexStatus: { enabled: true, listening: true, port: 43120, configured: true, config_conflict: false, restorable: true, conflicts: [], conflict_kind: "none", route_owned: true, managed_conflicts: [], managed_error: null, managed_scope: "local_system_only", chatgpt_signed_in: true, home: "x", calls: 0, last_error: null },
        }),
      }),
    ),
  ));

  for (const [path, label] of [["/harness/cursor", "Grok Build"], ["/harness/codex", "Codex"], ["/harness/claude", "Claude"]]) {
    assert.match(markup, new RegExp(`href="${path}"`), `${path} is reachable from the switch`);
    assert.match(markup, new RegExp(`>${label}<`), `${label} keeps its own label`);
  }
  assert.match(markup, /已接管/, "Cursor reports its own takeover state");
  assert.match(markup, /Codex[\s\S]*已接管/, "Codex reports its verified takeover state");
  assert.match(markup, /aria-current="page"[^>]*>[\s\S]*Codex/, "the current client is the marked one");
});

test("server errors are shown as readable text, never as the raw service sentence", async () => {
  const { clientErrorText } = await loader.load("/src/features/harness/harnessErrorText.ts");

  assert.match(clientErrorText(new Error("configuration error: restore the applied Codex configuration before changing gateway settings")), /先撤销接管/);
  assert.match(clientErrorText(new Error("configuration error: Codex configuration restored, but the pending receipt could not be removed: Access is denied")), /待提交收据.*清理/);
  assert.match(clientErrorText(new Error("configuration error: Codex configuration restored, but the restore receipt could not be removed: Access is denied")), /最终收据.*清理/);
  assert.match(clientErrorText(new Error("configuration error: configure the actual context window for GPT")), /上下文窗口/);
  assert.match(clientErrorText(new Error("configuration error: configure a context window between 4096 and 10000000 tokens for gpt-6-luna")), /上下文窗口/);
  assert.match(clientErrorText(new Error("configuration error: quit Codex before applying the local route, then reopen it")), /退出 Codex.*应用接管/);
  assert.match(clientErrorText(new Error("configuration error: quit Codex before restoring its configuration, then reopen it")), /退出 Codex.*撤销接管/);
  assert.match(clientErrorText(new Error("configuration error: quit Claude Desktop before applying the gateway profile")), /退出 Claude Desktop.*应用接管/);
  assert.match(clientErrorText(new Error("configuration error: enable the Claude gateway before applying the takeover")), /先启用 Claude 网关/);

  // 认不出的原因保留原句（去掉前缀），否则排查时什么都看不到。
  assert.equal(clientErrorText(new Error("configuration error: something new happened")), "something new happened");
  assert.equal(clientErrorText(new Error("io error: 拒绝访问")), "拒绝访问");
  // 非 Error 的值同样处理：设置状态里的 message 是纯字符串。
  assert.match(clientErrorText("enable the Codex gateway before applying configuration"), /先启用 Codex 网关/);
  assert.equal(clientErrorText(null), "操作失败");
  // 任何已知原因都不该再带出服务端前缀。
  for (const raw of [
    "configuration error: select a default Codex model",
    "configuration error: Claude has active requests; wait before changing its configuration",
    "configuration error: Codex has active requests; wait before changing its configuration",
  ]) {
    assert.doesNotMatch(clientErrorText(new Error(raw)), /error: /);
  }
});
