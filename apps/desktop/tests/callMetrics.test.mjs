import assert from "node:assert/strict";
import test from "node:test";
import { createElement as h } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { installBrowserDoubles, startModuleLoader } from "./harness.mjs";

const loader = await startModuleLoader();
await loader.load("/src/shared/ui/Controls.module.scss");
installBrowserDoubles();
globalThis.getComputedStyle ??= () => ({ getPropertyValue: () => "" });
test.after(() => loader.close());

const {
  callCacheHitSummary,
  callInputTokens,
  callsCacheHitSummary,
  formatCallCost,
  formatTokenSpeed,
  isSlowFirstToken,
  isStreamingCall,
  outputGenerationMs,
  outputTokensPerSec,
} = await loader.load("/src/features/calls/callMetrics.ts");
const { estimateCallCost } = await loader.load("/src/features/home/metrics/peakOffPeakPricing.ts");
const { CallTable } = await loader.load("/src/features/calls/CallTable.tsx");
const { TooltipProvider } = await loader.load("/src/shared/ui/Tooltip.tsx");

function baseCall(overrides = {}) {
  return {
    client_source: "codex",
    call_kind: "provider_llm",
    route: "local_byok",
    call_id: "call-1",
    run_id: "run-1",
    conversation_id: "conv-1",
    provider_call_index: 1,
    model_hash: "h-ds",
    provider_type: "openai",
    provider_url: "https://api.deepseek.com/v1",
    request_type: "openai-chat",
    request_url: "https://api.deepseek.com/v1/chat/completions",
    model_id: "deepseek-chat",
    display_name: "DeepSeek Chat",
    reasoning_effort: "high",
    fast: false,
    status: "completed",
    finish_reason: "stop",
    created_at_ms: Date.UTC(2026, 9, 12, 2, 0),
    ttfb_ms: 848,
    ttfr_ms: 1_000,
    ttft_ms: 1_100,
    duration_ms: 6_000,
    input_tokens: 85_749,
    context_input_tokens: 85_749,
    output_tokens: 740,
    total_tokens: 86_489,
    cache_read_tokens: 83_749,
    cache_write_tokens: 0,
    reasoning_tokens: null,
    message_count: 8,
    tool_count: 2,
    stream_event_count: 32,
    http_status: 200,
    error_kind: null,
    error_message: null,
    detailed: false,
    purpose: "chat",
    ...overrides,
  };
}

test("output speed subtracts first-token latency and rejects failed or corrupted timings", () => {
  const call = baseCall();
  assert.equal(outputGenerationMs(call), 5_000);
  assert.equal(formatTokenSpeed(outputTokensPerSec(call)), "148");

  assert.equal(formatTokenSpeed(38.64), "38.6");
  assert.equal(formatTokenSpeed(99.96), "100");

  assert.equal(outputTokensPerSec(baseCall({ status: "failed" })), null);
  assert.equal(outputTokensPerSec(baseCall({ duration_ms: 1_000, ttfr_ms: 1_000 })), null);
  assert.equal(outputTokensPerSec(baseCall({ output_tokens: 0 })), null);
  // 极短生成窗口（1ms）与明显超标的瞬时速度（> 1000 t/s）应剔除统计，正常高速（703 t/s）予以保留
  assert.equal(outputTokensPerSec(baseCall({ ttfr_ms: null, ttfb_ms: 10_201, duration_ms: 10_202, output_tokens: 1_009 })), null);
  assert.equal(outputTokensPerSec(baseCall({ ttfr_ms: null, ttfb_ms: 7_179, duration_ms: 7_323, output_tokens: 219 })), null);
  assert.equal(outputTokensPerSec(baseCall({ ttfr_ms: null, ttfb_ms: 12_400, duration_ms: 13_400, output_tokens: 1_119 })), null);
  assert.equal(formatTokenSpeed(outputTokensPerSec(baseCall({ ttfr_ms: null, ttfb_ms: 7_806, duration_ms: 8_196, output_tokens: 274 }))), "703");
});

test("cache hit summary distinguishes OpenAI inclusive inputs vs Anthropic separate inputs and avoids 50% cap", () => {
  // OpenAI Chat / DeepSeek 真实入库：`input_tokens` 已包含 `cache_read_tokens`（可真实算到 99%/100%，不会封顶在 50%）
  const openaiFullHit = callCacheHitSummary(baseCall({
    request_type: "openai-chat",
    provider_type: "openai-chat",
    input_tokens: 83_000,
    context_input_tokens: 83_000,
    cache_read_tokens: 83_000,
    cache_write_tokens: 0,
  }));
  assert.deepEqual(openaiFullHit, { hit: true, percent: 100, readTokens: 83_000, totalInputTokens: 83_000 });
  assert.deepEqual(
    callInputTokens(baseCall({ request_type: "openai-chat", input_tokens: 83_000, context_input_tokens: null, cache_read_tokens: 82_000, cache_write_tokens: 0 })),
    { freshInputTokens: 1_000, cacheReadTokens: 82_000, cacheWriteTokens: 0, totalInputTokens: 83_000 },
  );

  // Anthropic 口径：`input_tokens` 仅是非缓存输入，完整输入在 `context_input_tokens` 或相加得出
  const anthropicHit = callCacheHitSummary(baseCall({
    request_type: "anthropic",
    provider_type: "anthropic",
    input_tokens: 2_000,
    context_input_tokens: null,
    cache_read_tokens: 6_000,
    cache_write_tokens: 0,
  }));
  assert.deepEqual(anthropicHit, { hit: true, percent: 75, readTokens: 6_000, totalInputTokens: 8_000 });

  const miss = callCacheHitSummary(baseCall({ input_tokens: 4_000, context_input_tokens: 4_000, cache_read_tokens: 0, cache_write_tokens: 0 }));
  assert.deepEqual(miss, { hit: false, percent: 0, readTokens: 0, totalInputTokens: 4_000 });

  assert.equal(callCacheHitSummary(baseCall({ cache_read_tokens: null })), null);
});

test("streaming detection and slow first-token warning threshold behave consistently", () => {
  assert.equal(isStreamingCall(baseCall({ stream_event_count: 2 })), true);
  assert.equal(isStreamingCall(baseCall({ stream_event_count: 1 })), false);
  assert.equal(isSlowFirstToken(2_999), false);
  assert.equal(isSlowFirstToken(3_000), true);
});

test("single call cost matches peak/off-peak pricing rules by model_id", () => {
  const price = (input, output, read) => ({
    input_per_million: input,
    output_per_million: output,
    cache_read_per_million: read,
  });
  const pricing = {
    models: {
      "deepseek-chat": {
        mode: "peak_off_peak",
        cny: {
          fixed: price(2, 8, 0.2),
          peak: price(2, 8, 0.2),
          off_peak: price(1, 4, 0.1),
        },
        usd: null,
      },
    },
  };
  // 周一 UTC 02:00 属于高峰时段：2000/1e6*2 + 740/1e6*8 + 83749/1e6*0.2 = 0.004 + 0.00592 + 0.0167498 = 0.0266698
  const est = estimateCallCost(baseCall(), pricing, "CNY");
  assert.ok(est !== null);
  assert.equal(est.period, "peak");
  assert.ok(Math.abs(est.cost - 0.0266698) < 1e-10);
  assert.equal(formatCallCost(est.cost, "CNY"), "¥0.0267");

  // 美元侧未独立配价时，按参考汇率 1 USD = 6.7 CNY 自动折算
  const usd = estimateCallCost(baseCall(), pricing, "USD");
  assert.ok(usd !== null);
  assert.equal(usd.period, "peak");
  assert.ok(Math.abs(usd.cost - est.cost / 6.7) < 1e-10);

  // 全缓存命中（OpenAI prompt_tokens == cached_tokens == 83_000）：未缓存输入费必须为 0，不能双倍收取
  const fullCachedCost = estimateCallCost(
    baseCall({ request_type: "openai-chat", input_tokens: 83_000, context_input_tokens: 83_000, cache_read_tokens: 83_000, output_tokens: 1_000 }),
    pricing,
    "CNY",
  );
  assert.ok(fullCachedCost !== null);
  assert.equal(fullCachedCost.input, 0);
  assert.ok(Math.abs(fullCachedCost.cacheRead - 0.0166) < 1e-10);
  assert.ok(Math.abs(fullCachedCost.output - 0.008) < 1e-10);
  assert.ok(Math.abs(fullCachedCost.cost - 0.0246) < 1e-10);
});

test("CallTable renders dedicated effort column, model_id without display_name, metrics, and cost without credits", () => {
  const markup = renderToStaticMarkup(h(
    TooltipProvider,
    null,
    h(CallTable, {
      calls: [
        baseCall({ call_id: "c1", ttfb_ms: 3_250, model_id: "deepseek-chat", display_name: "显示名称不应出现在模型列" }),
        baseCall({ call_id: "c2", status: "failed", reasoning_effort: null, output_tokens: 0, total_tokens: 0, input_tokens: 0, cache_read_tokens: null, stream_event_count: 0 }),
      ],
      onDetails: () => {},
    }),
  ));

  assert.match(markup, /思考强度/);
  assert.match(markup, /deepseek-chat/);
  assert.doesNotMatch(markup, /显示名称不应出现在模型列/);
  assert.match(markup, /effortBadge[^>]*>high</);
  assert.match(markup, /首字/);
  assert.match(markup, /总耗时/);
  assert.match(markup, /速度/);
  assert.match(markup, /费用/);
  assert.match(markup, /未定价/);
  assert.match(markup, /148.*t\/s/);
  assert.match(markup, /86,489/);
  assert.match(markup, /流/);
  assert.match(markup, /缓存 98%/);
  assert.match(markup, /slowNumber/);
  assert.doesNotMatch(markup, /积分/);
});

test("callsCacheHitSummary aggregates weighted hit rate across mixed calls while ignoring unreported nulls", () => {
  const mixed = callsCacheHitSummary([
    // 80,000 中命中 76,000（OpenAI 口径）
    baseCall({ request_type: "openai-chat", input_tokens: 80_000, context_input_tokens: 80_000, cache_read_tokens: 76_000 }),
    // Anthropic 分离口径：非缓存 10,000 + 缓存命中 10,000 = 20,000
    baseCall({ request_type: "anthropic", provider_type: "anthropic", input_tokens: 10_000, context_input_tokens: 20_000, cache_read_tokens: 10_000 }),
    // 未上报缓存的调用应被跳过，不稀释整体加权结果
    baseCall({ input_tokens: 50_000, context_input_tokens: 50_000, cache_read_tokens: null }),
  ]);
  assert.equal(mixed.readTokens, 86_000);
  assert.equal(mixed.totalInputTokens, 100_000);
  assert.ok(Math.abs((mixed.rate ?? 0) - 0.86) < 1e-10);

  const unreportedOnly = callsCacheHitSummary([
    baseCall({ input_tokens: 5_000, context_input_tokens: 5_000, cache_read_tokens: null }),
  ]);
  assert.deepEqual(unreportedOnly, { rate: null, readTokens: 0, totalInputTokens: 0 });
});

test("session_log entries preserve normalized fresh input without subtracting cache twice", () => {
  const sessionCall = baseCall({
    request_type: "session_log",
    provider_type: "session_log",
    context_input_tokens: null,
    input_tokens: 182,
    cache_read_tokens: 9_984,
    cache_write_tokens: 0,
    output_tokens: 294,
    input_token_semantics: 0,
  });
  const breakdown = callInputTokens(sessionCall);
  assert.equal(breakdown.freshInputTokens, 182);
  assert.equal(breakdown.cacheReadTokens, 9_984);
  assert.equal(breakdown.totalInputTokens, 10_166);
});
