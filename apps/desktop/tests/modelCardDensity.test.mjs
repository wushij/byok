// Behavior tests for the model library card grid (features/models).
//
// The contract: each grid card reserves a compact, fixed-height status strip so
// triggering a test updates in place instead of stretching adjacent cards in the row.
//
// Harness note: same as modelEditorLayout.test.mjs — compile one SCSS module before
// the browser doubles so sass's Dart runtime never sees the minimal `document` stub.

import assert from "node:assert/strict";
import test from "node:test";
import { createElement as h } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { MemoryRouter } from "react-router-dom";
import { installBrowserDoubles, startModuleLoader } from "./harness.mjs";

const loader = await startModuleLoader();
await loader.load("/src/shared/ui/Controls.module.scss");
installBrowserDoubles();
// The shared doubles carry a minimal document; sortablejs probes the DOM while it
// loads (feature detection only), so give it one throwaway element to probe plus
// listener no-ops. Nothing here is exercised at render time — Sortable.create only
// runs from useEffect, which server rendering never reaches.
const probe = { style: {}, dataset: {}, appendChild() {}, removeChild() {}, setAttribute() {}, addEventListener() {}, removeEventListener() {} };
globalThis.document.createElement = () => probe;
globalThis.document.addEventListener = () => {};
globalThis.document.removeEventListener = () => {};
test.after(() => loader.close());

function model(overrides = {}) {
  return {
    model_hash: "hash-1",
    sort_order: 1,
    display_name: "主力模型",
    group_name: null,
    type: "openai",
    base_url: "https://api.example.com",
    use_full_url: false,
    api_key_configured: true,
    tooltip_data: "",
    model_id: "gpt-5",
    reasoning_effort: null,
    openai_endpoint: "/v1/responses",
    openai_extra_params_enabled: false,
    openai_extra_params: {},
    custom_headers_enabled: false,
    custom_headers: {},
    anthropic_extra_params_enabled: false,
    anthropic_extra_params: {},
    context_window_tokens: null,
    max_completion_tokens: null,
    anthropic_max_tokens: null,
    anthropic_thinking_effort: null,
    thinking_budget_tokens: null,
    created_at_ms: 0,
    updated_at_ms: 0,
    ...overrides,
  };
}

/** Render the flat grid or list with the given options. */
async function renderCards(testResults = new Map(), extraProps = {}) {
  const [{ CursorModelCards }, { TooltipProvider }] = await Promise.all([
    loader.load("/src/features/models/CursorModelCards.tsx"),
    loader.load("/src/shared/ui/Tooltip.tsx"),
  ]);
  const noop = () => {};
  return renderToStaticMarkup(h(TooltipProvider, null, h(CursorModelCards, {
    models: [model()],
    pluginModels: [],
    grouping: "flat",
    disabled: false,
    allowReorder: true,
    testingModelHashes: new Set(),
    testResults,
    onTest: noop,
    onEdit: noop,
    onDuplicate: noop,
    onDelete: noop,
    onTestPluginModel: noop,
    onPluginSettings: noop,
    onReorder: noop,
    onGroupSettings: noop,
    ...extraProps,
  })));
}

test("an untested model card keeps a compact ready strip without jumping row height", async () => {
  const markup = await renderCards();
  assert.match(markup, /主力模型/, "the card itself must render");
  assert.match(markup, /gpt-5/, "the model id stays on the card");
  assert.match(markup, /就绪 · 可一键连通性探测/, "ready strip stays visible to keep card heights aligned");
  assert.doesNotMatch(markup, /未测试/, "should use the compact ready prompt rather than legacy 未测试");
});

test("a finished test puts the measured speed back on the card", async () => {
  const markup = await renderCards(new Map([["hash-1", {
    status: "success",
    result: { duration_ms: 1200, first_valid_response_ms: 300, output_tokens: 40, tokens_per_second: 12.5, tokens_estimated: false, output: "ok" },
  }]]));
  assert.match(markup, /12\.5 tokens\/s/, "the test result must be visible on the card");
  assert.doesNotMatch(markup, /未测试/);
});

test("没有有效生成耗时的成功测试显示空速度", async () => {
  const results = new Map([["hash-1", {
    status: "success",
    result: { duration_ms: 1200, first_valid_response_ms: 1200, output_tokens: 40, tokens_per_second: null, tokens_estimated: false, output: "ok" },
  }]]);
  const markup = await renderCards(results);
  assert.match(markup, /输出速度：—/);
  assert.doesNotMatch(markup, /0\.0 tokens\/s|测试失败/);

  const { CursorModelTestResult } = await loader.load("/src/features/models/CursorModelTestResult.tsx");
  const { TooltipProvider } = await loader.load("/src/shared/ui/Tooltip.tsx");
  const compact = renderToStaticMarkup(h(TooltipProvider, null, h(CursorModelTestResult, {
    compact: true,
    state: results.get("hash-1"),
  })));
  assert.match(compact, /class="[^"]*success[^"]*">—/);
  assert.doesNotMatch(compact, /tokens\/s|测试失败/);
});

test("model cards and grouped rows render inferred vendor icons without protocol badge noise", async () => {
  const models = [
    model({ model_hash: "h-ds", display_name: "deepseek-v4.1-flash", model_id: "deepseek-v4.1-flash", base_url: "https://api.wushij.com/v1" }),
    model({ model_hash: "h-gm", display_name: "gemini-4-neon", model_id: "gemini-4-neon", base_url: "https://api.wushij.com/v1" }),
    model({ model_hash: "h-gk", display_name: "grok-4.7", model_id: "grok-4.7", base_url: "https://api.x.ai/v1" }),
  ];

  const gridMarkup = await renderCards(new Map(), { models, grouping: "flat" });
  assert.match(gridMarkup, /modelBrandBadge/, "grid card should render vendor icon badge");
  assert.match(gridMarkup, /data-tile="true"/, "grok tile badge should mark data-tile");
  assert.match(gridMarkup, /(DeepSeek|deepseek\.svg)/, "deepseek model should resolve deepseek svg icon");
  assert.match(gridMarkup, /(Gemini|gemini\.svg)/, "gemini model should resolve gemini svg icon");
  assert.match(gridMarkup, /(Grok|grok\.svg)/, "grok model should resolve grok svg icon");
  assert.match(gridMarkup, /sourceChip[^>]*>api\.wushij\.com/, "provider host should sit inside meta bar sourceChip");
  assert.doesNotMatch(gridMarkup, /OpenAI · (Chat|Responses|URL)/, "protocol pill should not clutter the card");

  const listMarkup = await renderCards(new Map(), { models, grouping: "provider", searchActive: true });
  assert.match(listMarkup, /modelRowBrandBadge/, "grouped list row should render vendor icon badge");
  assert.match(listMarkup, /(DeepSeek|deepseek\.svg)/, "grouped list row should render deepseek svg icon");
  assert.match(listMarkup, /(Gemini|gemini\.svg)/, "grouped list row should render gemini svg icon");
  assert.match(listMarkup, /(Grok|grok\.svg)/, "grouped list row should render grok svg icon");
});

test("model library does not flash empty state before initial models finish loading", async () => {
  const [
    { ModelLibraryPage },
    { MessageProvider },
    { TooltipProvider },
  ] = await Promise.all([
    loader.load("/src/features/models/ModelLibraryPage.tsx"),
    loader.load("/src/shared/ui/MessageProvider.tsx"),
    loader.load("/src/shared/ui/Tooltip.tsx"),
  ]);
  const markup = renderToStaticMarkup(h(MemoryRouter, null, h(TooltipProvider, null, h(MessageProvider), h(ModelLibraryPage))));
  assert.match(markup, /正在加载…/, "loading indicator should appear while modelsLoaded is false");
  assert.doesNotMatch(markup, /模型库还是空的/, "empty state must not flash before modelsLoaded becomes true");
});
