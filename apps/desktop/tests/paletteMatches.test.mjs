// 命令面板的默认列表、设置/模型/插件全量搜索与调用行文字。
//
// 1. 空查询时展示完整的导航页面、接入模块与常用动作（隐藏当前主题，不塞入模型/插件/调用噪音）；
// 2. 输入关键词时可全量搜到设置子项（如「定价」→ 模型定价）、全部模型（不截断）、插件与调用；
// 3. 调用行的 hint 使用统一的 callStatusLabel，而不是数据库原始英文状态。

import assert from "node:assert/strict";
import test from "node:test";
import { installBrowserDoubles, startModuleLoader } from "./harness.mjs";

installBrowserDoubles();
const loader = await startModuleLoader();
test.after(() => loader.close());

const palette = async ({ developerMode = false } = {}) => {
  const { commandPaletteCommands } = await loader.load("/src/shell/commandPaletteCommands.ts");
  const matches = await loader.load("/src/shell/commandPaletteMatches.ts");
  const calls = [
    { call_id: "call-1", display_name: "第一次调用", model_id: "mock-gpt", conversation_id: "conv-1", created_at_ms: Date.UTC(2026, 7, 27, 8, 0, 0), status: "completed" },
    { call_id: "call-2", display_name: "第二次调用", model_id: "mock-gpt", conversation_id: "conv-2", created_at_ms: Date.UTC(2026, 7, 27, 8, 1, 0), status: "failed" },
  ];
  const models = [
    ...Array.from({ length: 10 }, (_, idx) => ({
      model_hash: `m-${idx}`,
      model_id: `model-${idx}`,
      display_name: `model-${idx}`,
      base_url: "https://api.example.com/v1",
    })),
    { model_hash: "mock-gpt", model_id: "gpt-5.2", display_name: "GPT-5.2", base_url: "https://api.openai.com/v1" },
  ];
  const plugins = [
    {
      id: "grok-auth",
      name: "Grok Auth",
      version: "1.0.0",
      author: null,
      icon: "",
      providers: [{
        id: "grok",
        displayName: "Grok",
        configured: true,
        models: [{ id: "pm-1", modelId: "grok-4", displayName: "Grok 4", enabled: true, icon: null }],
      }],
      resources: [],
    },
  ];
  const visited = [];
  const commands = commandPaletteCommands({
    calls,
    models,
    plugins,
    developerMode,
    locale: "zh-CN",
    theme: "midnight",
    navigate: (path) => visited.push(path),
    close: () => {},
  });
  return { commands, ...matches, calls, visited };
};

test("the empty-query list shows complete core navigation without model, plugin, or call noise", async () => {
  const { commands, emptyQueryMatches } = await palette();

  const rows = emptyQueryMatches(commands);
  const pageIds = rows.filter((command) => command.group === "页面").map((command) => command.id);

  assert.deepEqual(
    pageIds,
    ["page-overview", "page-calls", "page-pricing", "page-harness", "page-models", "page-mcp", "page-skills", "page-plugins", "page-settings", "page-tutorial"],
    "默认列表必须保留全部 10 个一级页面，不能被截断",
  );
  assert.equal(rows.some((command) => command.id === "theme-midnight"), false, "当前已是该主题时不再展示冗余的切换项");
  assert.equal(rows.some((command) => command.id.startsWith("model-")), false, "空搜索时不把底层模型列进默认列表");
  assert.equal(rows.some((command) => command.id.startsWith("plugin-")), false, "空搜索时不列插件");
  assert.equal(rows.some((command) => command.id.startsWith("call-")), false, "空搜索时不列调用记录");

  // 渲染按相邻项合并分组标题：同一个组必须连着出现。
  const seen = [];
  for (const command of rows) {
    if (seen.at(-1) !== command.group) seen.push(command.group);
  }
  assert.equal(new Set(seen).size, seen.length, "同一组的命令不能被别的组隔开");
});

test("search finds pricing subpages and settings items and navigates straight to the target view", async () => {
  const { commands, paletteMatches, visited } = await palette();

  const pricingHits = paletteMatches(commands, "定价");
  assert.equal(pricingHits[0]?.id, "pricing-rules", "搜「定价」必须命中模型定价入口");
  assert.equal(pricingHits[0]?.hint, "计价");
  pricingHits[0].run();
  assert.equal(visited.at(-1), "/pricing?tab=pricing");

  const sourceHits = paletteMatches(commands, "用量同步");
  assert.ok(sourceHits.some((item) => item.id === "pricing-sources"), "搜「用量同步」要命中外部 Agent 用量同步入口");
  sourceHits.find((item) => item.id === "pricing-sources").run();
  assert.equal(visited.at(-1), "/pricing?tab=sources");

  const apiHits = paletteMatches(commands, "外部 API");
  assert.ok(apiHits.some((item) => item.id === "setting-external-api"), "搜「外部 API」要命中对应设置项");
  apiHits.find((item) => item.id === "setting-external-api").run();
  assert.equal(visited.at(-1), "/settings?section=network");

  const multiWord = paletteMatches(commands, "proxy auth");
  assert.ok(multiWord.some((item) => item.id === "setting-proxy"), "支持多词空格匹配设置关键字");
});

test("search indexes all models beyond 8 without duplicating identical display_name hints, plus plugins", async () => {
  const { commands, paletteMatches } = await palette();

  const tailModel = paletteMatches(commands, "gpt-5.2");
  assert.ok(tailModel.some((item) => item.id === "model-mock-gpt"), "第 11 个模型也必须能搜到，不再被 slice(0, 8) 截断");

  const sameName = commands.find((item) => item.id === "model-m-0");
  assert.equal(sameName?.label, "model-0");
  assert.equal(sameName?.hint, "api.example.com", "display_name 与 model_id 相同时不再重复印一遍 model_id");

  const pluginHit = paletteMatches(commands, "Grok Auth");
  assert.ok(pluginHit.some((item) => item.id === "plugin-grok-auth"));

  const pluginModelHit = paletteMatches(commands, "grok-4");
  assert.ok(pluginModelHit.some((item) => item.id === "plugin-model-pm-1"));
});

test("a query still ranks by score and keeps the fuzzy behaviour", async () => {
  const { commands, paletteMatches } = await palette();

  const hit = paletteMatches(commands, "call-1");
  assert.equal(hit[0]?.id, "call-call-1", "按 ID 搜索要命中那一条调用");

  const fuzzy = paletteMatches(commands, "gpt5");
  assert.ok(fuzzy.length > 0, "连续字符命中仍然有效");
});

test("the call row shows the shared status label, not the database value", async () => {
  const { commands, calls } = await palette();
  const { callStatusLabel } = await loader.load("/src/shared/utils/callStatus.ts");

  const completed = commands.find((command) => command.id === `call-${calls[0].call_id}`);
  const failed = commands.find((command) => command.id === `call-${calls[1].call_id}`);

  assert.match(completed.hint, new RegExp(callStatusLabel("completed")));
  assert.doesNotMatch(completed.hint, /completed/, "中文界面上不该出现数据库里的英文状态");
  assert.match(failed.hint, new RegExp(callStatusLabel("failed")));
  assert.doesNotMatch(failed.hint, /· failed$/);
});
