import assert from "node:assert/strict";
import test from "node:test";
import { API_ROOT, FakeBackend, installBrowserDoubles, startModuleLoader } from "./harness.mjs";

installBrowserDoubles();
const loader = await startModuleLoader();
test.after(() => loader.close());
const { buildPricingCatalog, resolvePricingRule } = await loader.load("/src/features/settings/pricingModels.ts");
const {
  sumHourlyCost,
  fetchHourlyUsage,
  hasPeakOffPeakPricing,
  pricingPeriodAt,
  estimateCallCost,
  validateAndNormalizePeakSchedule,
  isCrossMidnightWindow,
  formatPeakWindowLabel,
} = await loader.load("/src/features/home/metrics/peakOffPeakPricing.ts");
const monday = Date.UTC(2026, 9, 12, 2);
const saturday = Date.UTC(2026, 9, 17, 2);
const price = (input, output = 0, read = 0) => ({ input_per_million: input, output_per_million: output, cache_read_per_million: read });
const rule = (mode, peak, offPeak = peak) => ({ mode, cny: { fixed: peak, peak, off_peak: offPeak }, usd: { fixed: price(100), peak: price(100), off_peak: price(50) } });
const deepseek = rule("peak_off_peak", price(2, 8, 0.04), price(1, 4, 0.02));
const gpt = rule("fixed", price(10, 40, 1));
const usage = (hash, id, input = 1_000_000, output = 0, read = 0, write = 0) => ({ model_hash: hash, model_id: id, display_name: id, llm_calls: 1, input_tokens: input, output_tokens: output, cache_read_tokens: read, cache_write_tokens: write });
function bucket(at, models) {
  const totals = models.reduce((sum, item) => ({ input_tokens: sum.input_tokens + item.input_tokens, output_tokens: sum.output_tokens + item.output_tokens, cache_read_tokens: sum.cache_read_tokens + item.cache_read_tokens, cache_write_tokens: sum.cache_write_tokens + item.cache_write_tokens }), { input_tokens: 0, output_tokens: 0, cache_read_tokens: 0, cache_write_tokens: 0 });
  return { bucket_start_ms: at, ...totals, models };
}
// The obsolete global fields are a deliberate trap: they reproduce the current
// DeepSeek-for-everything bug. The new estimator must consume only models.
const prices = (models) => ({ ...deepseek.cny, models });

test("DeepSeek and GPT use their own input, output and cache prices before summing", () => {
  const result = sumHourlyCost([bucket(monday, [usage("ds-hash", "deepseek", 1_000_000, 500_000, 1_000_000), usage("gpt-hash", "gpt", 1_000_000, 500_000, 500_000)])], prices({ deepseek, gpt }), "CNY");
  assert.equal(result.input, 12);
  assert.equal(result.output, 24);
  assert.equal(result.cacheRead, 0.54);
  assert.ok(Math.abs(result.total - 36.54) < 1e-10);
  assert.equal(result.models.length, 2);
});

test("same model name across different providers shares one price rule and merges rows", () => {
  const result = sumHourlyCost(
    [bucket(monday, [
      { ...usage("hash-wushij", "deepseek-v4.1-flash", 1_000_000, 0, 0), display_name: "百炼" },
      { ...usage("hash-xywb", "deepseek-v4.1-flash", 2_000_000, 0, 0), display_name: "deepseek-v4.1-flash" },
    ])],
    prices({ "deepseek-v4.1-flash": rule("fixed", price(2)) }),
    "CNY",
  );
  assert.equal(result.total, 6);
  assert.equal(result.models.length, 1);
  assert.equal(result.models[0].label, "deepseek-v4.1-flash");
  assert.equal(result.models[0].calls, 2);
  assert.equal(result.models[0].tokens, 3_000_000);
});

test("a fixed GPT price never inherits DeepSeek weekend discounts", () => {
  const series = [monday, saturday].map(at => bucket(at, [usage("ds", "deepseek"), usage("gpt-hash", "gpt")]));
  assert.equal(sumHourlyCost(series, prices({ deepseek, gpt }), "CNY").input, 23);
});

test("unpriced models are excluded from cost totals and marked as unpriced", () => {
  const result = sumHourlyCost([bucket(monday, [usage("ds", "deepseek"), usage("gpt-hash", "gpt")])], prices({ deepseek }), "CNY");
  assert.equal(result.total, 2);
  const deepseekRow = result.models.find(row => row.label === "deepseek");
  const gptRow = result.models.find(row => row.label === "gpt");
  assert.equal(deepseekRow.cost, 2);
  assert.equal(deepseekRow.priced, true);
  assert.equal(gptRow.cost, undefined);
  assert.equal(gptRow.priced, false);
});

test("when no models are priced in the active currency, totals stay zero and models stay unpriced", () => {
  const cny = sumHourlyCost([bucket(monday, [usage("unknown-hash", "unpriced-model")])], prices({}), "CNY");
  const usd = sumHourlyCost([bucket(monday, [usage("unknown-hash", "unpriced-model")])], prices({}), "USD");
  assert.equal(cny.total, 0);
  assert.equal(cny.models[0].priced, false);
  assert.equal(cny.models[0].cost, undefined);
  assert.equal(usd.total, 0);
  assert.equal(usd.models[0].priced, false);
  assert.equal(usd.models[0].cost, undefined);
});

test("an explicitly zero-priced model is priced, unlike a missing rule", () => {
  const result = sumHourlyCost([bucket(monday, [usage("free", "free-model")])], prices({ "free-model": rule("fixed", price(0)) }), "CNY");
  assert.equal(result.total, 0);
  assert.equal(result.models[0].cost, 0);
  assert.equal(result.models[0].priced, true);
});

test("historical calls without model_hash still price accurately by model name", () => {
  const result = sumHourlyCost([bucket(monday, [usage(null, "deepseek")])], prices({ deepseek }), "CNY");
  assert.equal(result.total, 2);
  assert.equal(result.models[0].priced, true);
});

test("legacy hash-based pricing rules remain compatible when model name has no rule yet", () => {
  const result = sumHourlyCost([bucket(monday, [usage("legacy-hash-1", "deepseek-v4-pro")])], prices({ "legacy-hash-1": deepseek }), "CNY");
  assert.equal(result.total, 2);
  assert.equal(result.models[0].priced, true);
});

test("currency selects each model's independent book, never adds CNY to USD", () => {
  const result = sumHourlyCost([bucket(monday, [usage("ds", "deepseek"), usage("gpt-hash", "gpt")])], prices({ deepseek, gpt }), "USD");
  assert.equal(result.total, 200);
});

test("model totals and hourly trend sum to the same unrounded estimate", () => {
  const series = [monday, monday + 3_600_000].map(at => bucket(at, [usage("gpt-hash", "gpt", 400)]));
  const result = sumHourlyCost(series, prices({ gpt }), "CNY");
  assert.equal(result.total, 0.008);
  assert.equal(result.models.reduce((sum, row) => sum + (row.cost ?? 0), 0), result.total);
  assert.equal(result.hours.reduce((sum, row) => sum + row.cost, 0), result.total);
});

test("a model priced only in another currency stays unpriced in the active currency", () => {
  const result = sumHourlyCost([bucket(monday, [usage("gpt-hash", "gpt")])], prices({ gpt: { ...gpt, usd: null } }), "USD");
  assert.equal(result.total, 0);
  assert.equal(result.models[0].cost, undefined);
  assert.equal(result.models[0].priced, false);
});

test("model pricing catalog deduplicates identical model names across providers and resolves legacy hashes", () => {
  const models = [
    { model_hash: "h1", model_id: "deepseek-v4.1-flash", display_name: "deepseek-v4.1-flash", base_url: "https://api.wushij.com/v1", type: "openai" },
    { model_hash: "h2", model_id: "deepseek-v4.1-flash", display_name: "百炼闪速", base_url: "https://api.xywb.cloud/v1", type: "openai" },
    { model_hash: "h3", model_id: "gemini-4-neon", display_name: "gemini-4-neon", base_url: "http://127.0.0.1:8000/v1", type: "openai" },
  ];
  const plugins = [
    {
      id: "dev.example",
      name: "Demo Plugin",
      providers: [{
        configured: true,
        displayName: "Demo",
        models: [
          { id: "plugin:dev.example/p/gemini-4-neon", modelId: "gemini-4-neon", displayName: "Gemini 4 Neon", enabled: true, icon: null },
          { id: "plugin:dev.example/p/claude-sonnet", modelId: "claude-sonnet", displayName: "Claude Sonnet", enabled: true, icon: null },
        ],
      }],
    },
  ];
  const stored = {
    h1: deepseek,
    "removed-model": gpt,
    "091f23f88fe2dd77": gpt,
  };
  const catalog = buildPricingCatalog(models, plugins, stored, "zh-CN");
  assert.deepEqual(
    catalog.options.map(option => option.value),
    ["deepseek-v4.1-flash", "gemini-4-neon", "claude-sonnet", "removed-model"],
  );
  assert.equal(catalog.options.some(option => option.group === "已保存的历史模型"), false);
  assert.equal(catalog.items.some(item => item.name === "091f23f88fe2dd77"), false);
  const resolved = resolvePricingRule("deepseek-v4.1-flash", catalog, stored);
  assert.equal(resolved.rule, deepseek);
  assert.equal(resolved.inheritedLegacyKey, "h1");
  assert.deepEqual(resolved.providers, ["api.wushij.com", "api.xywb.cloud"]);
  assert.deepEqual(resolved.legacyKeys, ["h1", "h2"]);

  const v4ProPreset = catalog.items.find(item => item.name === "deepseek-v4-pro");
  assert.equal(v4ProPreset?.presetRule?.mode, "peak_off_peak");
  assert.equal(v4ProPreset?.presetRule?.cny?.peak.input_per_million, 9);
  assert.equal(v4ProPreset?.presetRule?.cny?.off_peak.input_per_million, 4.5);
  assert.equal(catalog.items.some(item => item.name === "glm-5.4"), true);
  assert.equal(catalog.items.some(item => item.name === "kimi-k3.1-pro"), true);
  assert.equal(catalog.items.some(item => item.name === "mimo-v2.6-pro"), true);
  assert.equal(catalog.items.some(item => item.name === "qwen4-max"), true);

  const gpt63Astra = catalog.items.find(item => item.name === "gpt-6.3-astra");
  const gpt62Astra = catalog.items.find(item => item.name === "gpt-6.2-astra");
  const gpt62Sol = catalog.items.find(item => item.name === "gpt-6.2-sol");
  const gpt61Terra = catalog.items.find(item => item.name === "gpt-6.1-terra");
  const gpt61Sol = catalog.items.find(item => item.name === "gpt-6.1-sol");
  const gpt6Astra = catalog.items.find(item => item.name === "gpt-6-astra");
  const gpt6Sol = catalog.items.find(item => item.name === "gpt-6-sol");
  const gpt6Luna = catalog.items.find(item => item.name === "gpt-6-luna");
  assert.deepEqual(gpt63Astra?.presetRule?.cny?.fixed, { input_per_million: 56, output_per_million: 280, cache_read_per_million: 2.8 });
  assert.deepEqual(gpt63Astra?.presetRule?.usd?.fixed, { input_per_million: 8, output_per_million: 40, cache_read_per_million: 0.4 });
  assert.deepEqual(gpt62Astra?.presetRule?.cny?.fixed, { input_per_million: 56, output_per_million: 280, cache_read_per_million: 2.8 });
  assert.deepEqual(gpt62Sol?.presetRule?.cny?.fixed, { input_per_million: 14, output_per_million: 70, cache_read_per_million: 0.7 });
  assert.deepEqual(gpt61Terra?.presetRule?.cny?.fixed, { input_per_million: 7, output_per_million: 35, cache_read_per_million: 0.35 });
  assert.deepEqual(gpt61Terra?.presetRule?.usd?.fixed, { input_per_million: 1, output_per_million: 5, cache_read_per_million: 0.05 });
  assert.deepEqual(gpt61Sol?.presetRule?.cny?.fixed, { input_per_million: 14, output_per_million: 70, cache_read_per_million: 0.7 });
  assert.deepEqual(gpt6Astra?.presetRule?.cny?.fixed, { input_per_million: 70, output_per_million: 350, cache_read_per_million: 7 });
  assert.deepEqual(gpt6Astra?.presetRule?.usd?.fixed, { input_per_million: 10, output_per_million: 50, cache_read_per_million: 1 });
  assert.deepEqual(gpt6Sol?.presetRule?.cny?.fixed, { input_per_million: 14, output_per_million: 70, cache_read_per_million: 1.4 });
  assert.deepEqual(gpt6Sol?.presetRule?.usd?.fixed, { input_per_million: 2, output_per_million: 10, cache_read_per_million: 0.2 });
  assert.deepEqual(gpt6Luna?.presetRule?.cny?.fixed, { input_per_million: 0.7, output_per_million: 3.5, cache_read_per_million: 0.07 });
  assert.deepEqual(gpt6Luna?.presetRule?.usd?.fixed, { input_per_million: 0.1, output_per_million: 0.5, cache_read_per_million: 0.01 });

  const gemini4h = catalog.items.find(item => item.name === "gemini-4-hydrogen");
  const gemini4n = catalog.items.find(item => item.name === "gemini-4-neon");
  const gemini4c = catalog.items.find(item => item.name === "gemini-4-carbon");
  const qwen38 = catalog.items.find(item => item.name === "qwen3.8-omni-flash");
  assert.deepEqual(gemini4h?.presetRule?.cny?.fixed, { input_per_million: 10, output_per_million: 50, cache_read_per_million: 0.5 });
  assert.deepEqual(gemini4n?.presetRule?.cny?.fixed, { input_per_million: 20, output_per_million: 100, cache_read_per_million: 1 });
  assert.deepEqual(gemini4c?.presetRule?.cny?.fixed, { input_per_million: 26, output_per_million: 133, cache_read_per_million: 1.33 });
  assert.deepEqual(qwen38?.presetRule?.cny?.fixed, { input_per_million: 0.8, output_per_million: 2.7, cache_read_per_million: 0.1 });

  // 列表应当按供应商聚类排列：DeepSeek 排最前，其所有模型紧邻；随后是 Gemini 等，OpenAI 位于 MiniMax 与 MiMo 之间。
  const names = catalog.items.map(item => item.name);
  assert.equal(names.includes("global:deepseek-v4.1-flash-sg"), false);
  assert.equal(names.includes("global:deepseek-v4.1-flash"), false);
  const lastDeepseekIdx = Math.max(
    names.indexOf("deepseek-v4.1-flash"),
    names.indexOf("deepseek-v4-pro"),
  );
  const firstGeminiIdx = names.indexOf("gemini-4-neon");
  assert.equal(lastDeepseekIdx < firstGeminiIdx, true);
  assert.equal(names.indexOf("minimax-m3.1-flash") < names.indexOf("gpt-6.3-astra"), true);
  assert.equal(names.indexOf("gpt-6-luna") < names.indexOf("mimo-v2.6-pro"), true);
});

test("sub-hour cost bins preserve minute trends instead of spreading an hourly total", async () => {
  const { bucketStats } = await loader.load("/src/features/home/overview/overviewStats.ts");
  const series = [bucket(monday + 60_000, [usage("gpt", "gpt", 100_000)]), bucket(monday + 120_000, [usage("ds", "deepseek", 1_000_000)])];
  const result = sumHourlyCost(series, prices({ ds: deepseek, gpt }), "CNY");
  const stats = bucketStats(series, new Map(result.hours.map(item => [item.bucket_start_ms, item.cost])));
  assert.deepEqual(stats.map(item => item.cost), [1, 2]);
  assert.equal(stats.reduce((sum, item) => sum + item.cost, 0), result.total);
});

test("a range beyond the pricing lookback limit fails explicitly instead of dropping old usage", async () => {
  const backend = new FakeBackend().route("GET", `${API_ROOT}/overview`, () => ({ body: { token_usage_series: [] } }));
  backend.install();
  await assert.rejects(fetchHourlyUsage({ startMs: monday - 661 * 86_400_000, endMs: monday }, []), /660/);
  assert.equal(backend.requests.length, 0);
});

const chinaTimeMs = (year, monthIndex, day, hour, minute = 0) =>
  Date.UTC(year, monthIndex, day, hour, minute) - 8 * 3_600_000;

test("default peak schedule evaluates strictly in China UTC+8 working hours", () => {
  assert.equal(pricingPeriodAt(chinaTimeMs(2026, 9, 12, 8, 59)), "off_peak");
  assert.equal(pricingPeriodAt(chinaTimeMs(2026, 9, 12, 9, 0)), "peak");
  assert.equal(pricingPeriodAt(chinaTimeMs(2026, 9, 12, 11, 59)), "peak");
  assert.equal(pricingPeriodAt(chinaTimeMs(2026, 9, 12, 12, 0)), "off_peak");
  assert.equal(pricingPeriodAt(chinaTimeMs(2026, 9, 12, 13, 59)), "off_peak");
  assert.equal(pricingPeriodAt(chinaTimeMs(2026, 9, 12, 14, 0)), "peak");
  assert.equal(pricingPeriodAt(chinaTimeMs(2026, 9, 12, 17, 59)), "peak");
  assert.equal(pricingPeriodAt(chinaTimeMs(2026, 9, 12, 18, 0)), "off_peak");
  assert.equal(pricingPeriodAt(chinaTimeMs(2026, 9, 17, 10, 0)), "off_peak");
});

test("custom schedule supports overnight UTC+8 windows and propagates into call & hourly estimates", () => {
  const schedule = {
    weekdays: [1, 2, 3, 4, 5],
    peak_windows: [{ start: "22:00", end: "02:00" }],
  };
  assert.equal(pricingPeriodAt(chinaTimeMs(2026, 9, 16, 22, 30), schedule), "peak"); // 周五 22:30 UTC+8
  assert.equal(pricingPeriodAt(chinaTimeMs(2026, 9, 17, 1, 30), schedule), "peak"); // 周六 01:30 UTC+8（沿用周五跨夜）
  assert.equal(pricingPeriodAt(chinaTimeMs(2026, 9, 17, 2, 0), schedule), "off_peak"); // 周六 02:00 UTC+8 结束
  assert.equal(pricingPeriodAt(chinaTimeMs(2026, 9, 17, 22, 30), schedule), "off_peak"); // 周六 22:30 UTC+8（周六未生效）
  assert.equal(pricingPeriodAt(chinaTimeMs(2026, 9, 18, 1, 30), schedule), "off_peak"); // 周日 01:30 UTC+8（周六未触发）

  const customRule = { ...deepseek, schedule };
  const satMidnightCall = estimateCallCost(
    {
      model_id: "deepseek",
      model_hash: "ds-hash",
      created_at_ms: chinaTimeMs(2026, 9, 17, 1, 30),
      input_tokens: 1_000_000,
      output_tokens: 0,
      cache_read_tokens: 0,
    },
    prices({ deepseek: customRule }),
    "CNY",
  );
  assert.equal(satMidnightCall?.period, "peak");
  assert.equal(satMidnightCall?.cost, 2);

  const hourly = sumHourlyCost(
    [bucket(chinaTimeMs(2026, 9, 17, 1, 0), [usage("ds-hash", "deepseek", 1_000_000)])],
    prices({ deepseek: customRule }),
    "CNY",
  );
  assert.equal(hourly.total, 2);
});

test("validateAndNormalizePeakSchedule normalizes valid China windows and rejects invalid input", () => {
  const normalized = validateAndNormalizePeakSchedule(
    {
      weekdays: [5, 1, 5, 3],
      peak_windows: [{ start: "8:30", end: "24:00" }],
    },
    true,
  );
  assert.deepEqual(normalized, {
    weekdays: [1, 3, 5],
    peak_windows: [{ start: "08:30", end: "24:00" }],
  });

  assert.throws(
    () => validateAndNormalizePeakSchedule({ weekdays: [], peak_windows: [{ start: "09:00", end: "18:00" }] }, true),
  );
  assert.throws(
    () => validateAndNormalizePeakSchedule({ weekdays: [1], peak_windows: [{ start: "09:00", end: "09:00" }] }, true),
  );
  assert.throws(
    () => validateAndNormalizePeakSchedule({ weekdays: [1], peak_windows: [{ start: "24:00", end: "24:00" }] }, true),
  );
});

test("hourly buckets split peak and off-peak costs by China UTC+8 minutes across half-hour boundaries", () => {
  const schedule = {
    weekdays: [1, 2, 3, 4, 5, 6, 7],
    peak_windows: [{ start: "08:30", end: "00:30" }],
  };
  assert.equal(isCrossMidnightWindow(schedule.peak_windows[0]), true);
  assert.equal(formatPeakWindowLabel(schedule.peak_windows[0]), "08:30–次日 00:30");

  // 08:00–09:00 UTC+8 有 30 分钟低谷 + 30 分钟高峰，1M input 高峰价 2、低谷价 1 => 均分后应为 1.5
  const customRule = { ...deepseek, schedule };
  const split = sumHourlyCost(
    [bucket(chinaTimeMs(2026, 9, 12, 8, 0), [usage("ds-hash", "deepseek", 1_000_000)])],
    prices({ deepseek: customRule }),
    "CNY",
    { bucketMs: 3_600_000 },
  );
  assert.ok(Math.abs(split.total - 1.5) < 1e-10);
});

test("hasPeakOffPeakPricing detects whether any model uses time-of-day pricing", () => {
  assert.equal(hasPeakOffPeakPricing({ models: {} }), false);
  assert.equal(hasPeakOffPeakPricing({ models: { gpt } }), false);
  assert.equal(hasPeakOffPeakPricing({ models: { gpt, deepseek } }), true);
});

test("buildPricingCatalog includes recently observed unconfigured models such as Codex official models", () => {
  const catalog = buildPricingCatalog(
    [],
    [],
    {},
    "zh-CN",
    ["gpt-5.5", "gpt-6-luna", "grok-4.7", "unknown", "091f23f88fe2dd77", "deepseek-v4-pro"],
  );
  const gpt55 = catalog.items.find((item) => item.name === "gpt-5.5");
  assert.ok(gpt55, "observed official model without preset should be listed in pricing catalog");
  assert.equal(gpt55.vendorGroup, "openai");
  assert.deepEqual(gpt55.sources, ["observed"]);
  const grok47 = catalog.items.find((item) => item.name === "grok-4.7");
  assert.ok(grok47, "observed grok model should be listed in pricing catalog");
  assert.equal(grok47.vendorGroup, "grok");
  assert.equal(grok47.iconTile, true);
  assert.match(String(grok47.iconSrc ?? ""), /grok\.svg|data:image\/svg\+xml/);
  const luna = catalog.items.find((item) => item.name === "gpt-6-luna");
  assert.ok(luna, "observed preset model should remain listed with both sources");
  assert.equal(luna.vendorGroup, "openai");
  assert.deepEqual(luna.sources, ["observed", "preset"]);
  assert.equal(catalog.items.some((item) => item.name === "unknown"), false);
  assert.equal(catalog.items.some((item) => item.name === "091f23f88fe2dd77"), false);
});
