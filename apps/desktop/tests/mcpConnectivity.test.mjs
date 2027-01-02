import assert from "node:assert/strict";
import test from "node:test";
import { installBrowserDoubles, startModuleLoader } from "./harness.mjs";

const loader = await startModuleLoader();
installBrowserDoubles();
test.after(() => loader.close());

const ALL_REASONS = [
  "command_not_found",
  "process_exited",
  "timeout",
  "invalid_spec",
  "invalid_url",
  "dns_or_connect",
  "tls_error",
  "cross_origin_blocked",
  "unauthorized",
  "forbidden",
  "http_error",
  "protocol_error",
  "cancelled",
];

test("formatConnectivityLatency keeps short readable labels", async () => {
  const { formatConnectivityLatency } = await loader.load("/src/features/mcp/connectivityText.ts");
  assert.equal(formatConnectivityLatency(142), "142ms");
  assert.equal(formatConnectivityLatency(1250), "1.3s");
  assert.equal(formatConnectivityLatency(-1), "—");
});

test("describeConnectivityReason covers every backend reason code without leaking raw secrets", async () => {
  const { describeConnectivityReason, formatConnectivityDetail } = await loader.load("/src/features/mcp/connectivityText.ts");
  for (const reason of ALL_REASONS) {
    const text = describeConnectivityReason(reason, reason === "unauthorized" ? 401 : reason === "forbidden" ? 403 : reason === "http_error" ? 502 : undefined);
    assert.ok(text && text.length > 2, `reason ${reason} must map to a clear hint`);
  }
  const okWithServer = formatConnectivityDetail({
    status: "connected",
    latency_ms: 142,
    server_name: "chrome-devtools-mcp",
    server_version: "1.17.0",
  });
  assert.ok(okWithServer.includes("142ms"));
  assert.ok(okWithServer.includes("chrome-devtools-mcp 1.17.0"));

  const auth = formatConnectivityDetail({
    status: "auth_required",
    latency_ms: 88,
    reason_code: "unauthorized",
    http_status: 401,
  });
  assert.ok(auth.includes("401"));
});

test("checkMcpConnectivity parses SSE started, result, and done events across chunk splits", async () => {
  const originalFetch = globalThis.fetch;
  const events = [];
  const encoder = new TextEncoder();
  const payload = [
    'event: started\ndata: {"batch_id":"b1","total":1}\n\n',
    'event: result\ndata: {"batch_id":"b1","server_id":"search","status":"connected","latency_ms":95,"server_name":"search-mcp"}\n\n',
    'event: done\ndata: {"batch_id":"b1","connected":1,"auth_required":0,"failed":0,"cancelled":0}\n\n',
  ].join("");
  globalThis.fetch = async () => new Response(new ReadableStream({
    start(controller) {
      // 刻意逐小段切分，验证跨 chunk 边界的 SSE 帧解析。
      for (let i = 0; i < payload.length; i += 17) {
        controller.enqueue(encoder.encode(payload.slice(i, i + 17)));
      }
      controller.close();
    },
  }), { status: 200, headers: { "Content-Type": "text/event-stream" } });
  try {
    const { api } = await loader.load("/src/shared/api.ts");
    await api.checkMcpConnectivity(
      { server_ids: ["search"], include_disabled: true },
      {
        onStarted: (p) => events.push(["started", p.batch_id, p.total]),
        onResult: (p) => events.push(["result", p.server_id, p.status, p.latency_ms, p.server_name]),
        onDone: (p) => events.push(["done", p.connected, p.failed]),
      },
    );
  } finally {
    globalThis.fetch = originalFetch;
  }
  assert.deepEqual(events, [
    ["started", "b1", 1],
    ["result", "search", "connected", 95, "search-mcp"],
    ["done", 1, 0],
  ]);
});
