import assert from "node:assert/strict";
import test from "node:test";
import { installBrowserDoubles, startModuleLoader } from "./harness.mjs";

const loader = await startModuleLoader();
installBrowserDoubles();
test.after(() => loader.close());

const {
  createExternalUsageSyncCoordinator,
  hasExternalUsageChanges,
} = await loader.load("/src/shared/utils/externalUsageSync.ts");

function makeReport(overrides = {}) {
  return {
    started_at_ms: 1_000,
    finished_at_ms: 1_100,
    scanned_files: 1,
    inserted: 0,
    dedup_skipped: 0,
    shadowed: 0,
    errors: [],
    ...overrides,
  };
}

test("hasExternalUsageChanges only triggers page reload when rows or shadowing changed", () => {
  assert.equal(hasExternalUsageChanges(makeReport()), false);
  assert.equal(hasExternalUsageChanges(makeReport({ dedup_skipped: 5 })), false);
  assert.equal(hasExternalUsageChanges(makeReport({ inserted: 1 })), true);
  assert.equal(hasExternalUsageChanges(makeReport({ shadowed: 1 })), true);
});

test("coordinator deduplicates concurrent runs, enforces cooldown, and dispatches checked vs updated", async () => {
  let now = 10_000;
  let calls = 0;
  let updated = 0;
  let checked = 0;
  let resolveRun;

  const coordinator = createExternalUsageSyncCoordinator({
    nowFn: () => now,
    cooldownMs: 3_000,
    slowThresholdMs: 3_000,
    backoffMs: 30_000,
    syncFn: () => {
      calls += 1;
      return new Promise((resolve) => {
        resolveRun = resolve;
      });
    },
    onUpdated: () => { updated += 1; },
    onChecked: () => { checked += 1; },
  });

  // 并发调用应复用同一个在途 Promise
  const p1 = coordinator.run({ silent: true });
  const p2 = coordinator.run({ silent: true });
  assert.equal(calls, 1);
  resolveRun(makeReport({ inserted: 0 }));
  await Promise.all([p1, p2]);
  assert.equal(updated, 0);
  assert.equal(checked, 1);

  // 冷却窗口内静默触发被跳过，手动 force 仍可执行
  now = 11_000;
  assert.equal(await coordinator.run({ silent: true }), null);
  assert.equal(calls, 1);

  const p3 = coordinator.run({ silent: false, force: true });
  resolveRun(makeReport({ inserted: 2 }));
  await p3;
  assert.equal(calls, 2);
  assert.equal(updated, 1);
  assert.equal(checked, 1);
});

test("coordinator applies backoff on slow scans or errors and suppresses toast errors in silent mode", async () => {
  let now = 100_000;
  let calls = 0;
  let warns = 0;
  let failNext = true;

  const coordinator = createExternalUsageSyncCoordinator({
    nowFn: () => now,
    cooldownMs: 3_000,
    slowThresholdMs: 3_000,
    backoffMs: 30_000,
    syncFn: async () => {
      calls += 1;
      if (failNext) throw new Error("disk busy");
      now += 3_500;
      return makeReport({ inserted: 0 });
    },
    onWarn: () => { warns += 1; },
  });

  // 静默出错不抛异常，并进入 30s 退避
  assert.equal(await coordinator.run({ silent: true }), null);
  assert.equal(calls, 1);
  assert.equal(warns, 1);

  now += 10_000;
  assert.equal(await coordinator.run({ silent: true }), null);
  assert.equal(calls, 1);

  // 退避结束后恢复执行；若本轮耗时 >= 3s 再次进入退避
  now += 25_000;
  failNext = false;
  await coordinator.run({ silent: true });
  assert.equal(calls, 2);

  now += 10_000;
  assert.equal(await coordinator.run({ silent: true }), null);
  assert.equal(calls, 2);

  now += 25_000;
  await coordinator.run({ silent: true });
  assert.equal(calls, 3);
});

test("coordinator honors per-call cooldownMs override so 2s polling is not swallowed by default 3s cooldown", async () => {
  let now = 50_000;
  let calls = 0;

  const coordinator = createExternalUsageSyncCoordinator({
    nowFn: () => now,
    cooldownMs: 3_000,
    slowThresholdMs: 3_000,
    backoffMs: 30_000,
    syncFn: async () => {
      calls += 1;
      return makeReport({ inserted: 0 });
    },
  });

  await coordinator.run({ silent: true, cooldownMs: 1_600 });
  assert.equal(calls, 1);

  now += 1_000;
  assert.equal(await coordinator.run({ silent: true, cooldownMs: 1_600 }), null);
  assert.equal(calls, 1);

  now += 1_000; // 累计经过 2,000ms
  await coordinator.run({ silent: true, cooldownMs: 1_600 });
  assert.equal(calls, 2);
});
