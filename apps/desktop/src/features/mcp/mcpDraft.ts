/**
 * MCP 添加/编辑弹窗的纯函数草稿引擎（参考 CC Switch mcpDraft.ts 与 mcpPresets.ts）：
 * - 完整保留 `cwd` 以及表单不认识的 `extra` 扩展字段（如 `enabledTools` / `disabledTools` / `timeout`），绝不编辑一次就丢失；
 * - 严格解析 `KEY=VALUE` 行，遇到格式错误返回行号与原因，绝不静默丢行；
 * - 智能识别粘贴的 MCP 配置（单个对象、`"id": {...}`、`mcpServers`、OpenCode `mcp`、Codex `mcp_servers` JSON 与 TOML）；
 * - 提供常用 MCP 预设模板，Windows 下 npx 命令自动补 `cmd /c npx`。
 */

export type McpTransport = "stdio" | "http" | "sse";

export interface McpDraftConnection {
  transport: McpTransport;
  command: string;
  args: string[];
  cwd: string;
  envText: string;
  url: string;
  headersText: string;
  /** 表单不认识的字段（如 timeout / enabledTools / disabledTools），保存时原样保留。 */
  extra: Record<string, unknown>;
}

export interface McpPreset {
  id: string;
  name: string;
  description: string;
  tags: string[];
  homepage: string;
  docs: string;
  spec: Record<string, unknown>;
}

const KNOWN_FIELDS = new Set([
  "type",
  "command",
  "args",
  "env",
  "cwd",
  "url",
  "headers",
  "serverUrl",
  "http_headers",
  "environment",
  "enabled",
  "disabled",
]);

function isPlainObject(value: unknown): value is Record<string, unknown> {
  return value !== null && typeof value === "object" && !Array.isArray(value);
}

function isWindowsHost(): boolean {
  return typeof navigator !== "undefined" && /win/i.test(navigator.userAgent);
}

function npxSpec(pkg: string, extraArgs: string[] = []): Record<string, unknown> {
  if (isWindowsHost()) {
    return { type: "stdio", command: "cmd", args: ["/c", "npx", ...extraArgs, pkg] };
  }
  return { type: "stdio", command: "npx", args: [...extraArgs, pkg] };
}

export function buildMcpPresets(): McpPreset[] {
  return [
    {
      id: "fetch",
      name: "Fetch",
      description: t("网页抓取与 Markdown 转换"),
      tags: ["stdio", "web"],
      homepage: "https://github.com/modelcontextprotocol/servers",
      docs: "https://github.com/modelcontextprotocol/servers/tree/main/src/fetch",
      spec: { type: "stdio", command: "uvx", args: ["mcp-server-fetch"] },
    },
    {
      id: "time",
      name: "Time",
      description: t("时间与时区换算工具"),
      tags: ["stdio", "utility"],
      homepage: "https://github.com/modelcontextprotocol/servers",
      docs: "https://github.com/modelcontextprotocol/servers/tree/main/src/time",
      spec: { type: "stdio", command: "uvx", args: ["mcp-server-time"] },
    },
    {
      id: "memory",
      name: "Memory",
      description: t("本地知识图谱持久化记忆"),
      tags: ["stdio", "memory"],
      homepage: "https://github.com/modelcontextprotocol/servers",
      docs: "https://github.com/modelcontextprotocol/servers/tree/main/src/memory",
      spec: npxSpec("@modelcontextprotocol/server-memory", ["-y"]),
    },
    {
      id: "sequential-thinking",
      name: "Sequential Thinking",
      description: t("分步结构化推理辅助"),
      tags: ["stdio", "reasoning"],
      homepage: "https://github.com/modelcontextprotocol/servers",
      docs: "https://github.com/modelcontextprotocol/servers/tree/main/src/sequentialthinking",
      spec: npxSpec("@modelcontextprotocol/server-sequential-thinking", ["-y"]),
    },
    {
      id: "context7",
      name: "Context7",
      description: t("最新开源库文档检索"),
      tags: ["stdio", "docs"],
      homepage: "https://context7.com",
      docs: "https://github.com/upstash/context7/blob/master/README.md",
      spec: npxSpec("@upstash/context7-mcp", ["-y"]),
    },
  ];
}

export function serializeKv(value: unknown): string {
  if (!isPlainObject(value)) return "";
  return Object.entries(value)
    .map(([k, v]) => `${k}=${String(v ?? "")}`)
    .join("\n");
}

export type ParseKvResult =
  | { ok: true; value: Record<string, string> }
  | { ok: false; line: number; raw: string };

/** 严格解析 `KEY=VALUE` 行；忽略空行与 `#` 注释行；遇到缺少 `=` 或空键名立即返回行号错误。 */
export function parseKvStrict(text: string): ParseKvResult {
  const out: Record<string, string> = {};
  const lines = text.split(/\r?\n/);
  for (let i = 0; i < lines.length; i += 1) {
    const trimmed = lines[i].trim();
    if (!trimmed || trimmed.startsWith("#")) continue;
    const eq = trimmed.indexOf("=");
    if (eq <= 0) {
      return { ok: false, line: i + 1, raw: trimmed };
    }
    const key = trimmed.slice(0, eq).trim();
    const rawVal = trimmed.slice(eq + 1).trim();
    if (!key) {
      return { ok: false, line: i + 1, raw: trimmed };
    }
    out[key] = rawVal;
  }
  return { ok: true, value: out };
}

export function inferTransport(spec: Record<string, unknown>): McpTransport {
  const raw = typeof spec.type === "string" ? spec.type.trim() : "";
  if (raw === "sse") return "sse";
  if (raw === "http" || raw === "streamable-http" || raw === "streamableHttp") return "http";
  if (raw === "remote") return "http";
  if (!raw && (typeof spec.url === "string" || typeof spec.serverUrl === "string") && !spec.command) {
    return "http";
  }
  return "stdio";
}

/** 将不同工具的原生写法（OpenCode `local`/`remote`、`serverUrl`、`http_headers`、`environment`）归一为标准 spec。 */
export function normalizeMcpSpec(value: Record<string, unknown>): Record<string, unknown> {
  const out: Record<string, unknown> = JSON.parse(JSON.stringify(value));

  if (out.type === "remote") {
    out.type = "http";
  } else if (out.type === "local" || Array.isArray(out.command)) {
    const arr = Array.isArray(out.command) ? out.command.map(String) : [String(out.command ?? "")];
    out.type = "stdio";
    out.command = arr[0] ?? "";
    if (arr.length > 1) out.args = arr.slice(1);
    else delete out.args;
    if (isPlainObject(out.environment) && !isPlainObject(out.env)) {
      out.env = out.environment;
    }
    delete out.environment;
  }

  if (typeof out.serverUrl === "string") {
    if (out.url === undefined) out.url = out.serverUrl;
    delete out.serverUrl;
  }
  if (typeof out.type === "string" && (out.type === "streamable-http" || out.type === "streamableHttp")) {
    out.type = "http";
  }
  if (isPlainObject(out.http_headers) && !isPlainObject(out.headers)) {
    out.headers = out.http_headers;
    delete out.http_headers;
  }
  if (isPlainObject(out.environment) && !isPlainObject(out.env)) {
    out.env = out.environment;
    delete out.environment;
  }
  delete out.enabled;
  delete out.disabled;
  if (!out.type) {
    out.type = typeof out.url === "string" && !out.command ? "http" : "stdio";
  }
  return out;
}

export function connectionFromSpec(rawSpec: Record<string, unknown> | undefined): McpDraftConnection {
  const spec = rawSpec ? normalizeMcpSpec(rawSpec) : { type: "stdio" };
  const extra: Record<string, unknown> = {};
  for (const [k, v] of Object.entries(spec)) {
    if (!KNOWN_FIELDS.has(k)) extra[k] = v;
  }
  return {
    transport: inferTransport(spec),
    command: typeof spec.command === "string" ? spec.command : "",
    args: Array.isArray(spec.args) ? spec.args.map(String) : [],
    cwd: typeof spec.cwd === "string" ? spec.cwd : "",
    envText: serializeKv(spec.env),
    url: typeof spec.url === "string" ? spec.url : "",
    headersText: serializeKv(spec.headers),
    extra,
  };
}

export type BuildSpecResult =
  | { ok: true; spec: Record<string, unknown> }
  | { ok: false; field: "env" | "headers" | "command" | "url"; line?: number; raw?: string };

/** 从表单草稿组装完整 spec，严格保留 `extra` 与 `cwd`。 */
export function buildSpecFromConnection(
  conn: McpDraftConnection,
  argsText: string,
  maskSecrets = false,
): BuildSpecResult {
  const spec: Record<string, unknown> = { ...conn.extra };
  if (conn.transport === "stdio") {
    const command = conn.command.trim();
    if (!maskSecrets && !command) {
      return { ok: false, field: "command" };
    }
    const envParsed = parseKvStrict(conn.envText);
    if (!envParsed.ok) {
      return { ok: false, field: "env", line: envParsed.line, raw: envParsed.raw };
    }
    const args = argsText
      .split(/\r?\n/)
      .map((line) => line.trim())
      .filter(Boolean);
    spec.type = "stdio";
    spec.command = command;
    if (args.length > 0) spec.args = args;
    if (conn.cwd.trim()) spec.cwd = conn.cwd.trim();
    if (Object.keys(envParsed.value).length > 0) {
      spec.env = maskSecrets
        ? Object.fromEntries(Object.keys(envParsed.value).map((k) => [k, "••••••••"]))
        : envParsed.value;
    }
    return { ok: true, spec };
  }

  const url = conn.url.trim();
  if (!maskSecrets && !url) {
    return { ok: false, field: "url" };
  }
  const headersParsed = parseKvStrict(conn.headersText);
  if (!headersParsed.ok) {
    return { ok: false, field: "headers", line: headersParsed.line, raw: headersParsed.raw };
  }
  spec.type = conn.transport;
  spec.url = url;
  if (Object.keys(headersParsed.value).length > 0) {
    spec.headers = maskSecrets
      ? Object.fromEntries(Object.keys(headersParsed.value).map((k) => [k, "••••••••"]))
      : headersParsed.value;
  }
  return { ok: true, spec };
}

export type PasteFormat = "mcpServers" | "opencode" | "codex" | "codexToml" | "named" | "single";

export interface RecognizedPaste {
  format: PasteFormat;
  id: string;
  spec: Record<string, unknown>;
  totalEntries: number;
}

function looksLikeSpec(value: unknown): value is Record<string, unknown> {
  return (
    isPlainObject(value) &&
    (typeof value.command === "string" ||
      Array.isArray(value.command) ||
      typeof value.url === "string" ||
      typeof value.serverUrl === "string")
  );
}

function unescapeTomlString(raw: string): string {
  if (raw.startsWith('"') && raw.endsWith('"') && raw.length >= 2) {
    try {
      return String(JSON.parse(raw));
    } catch {
      return raw.slice(1, -1);
    }
  }
  if (raw.startsWith("'") && raw.endsWith("'") && raw.length >= 2) {
    return raw.slice(1, -1);
  }
  return raw;
}

/** 按引号感知切分 TOML inline table `{ K = "a=b", "X-Key" = "v" }`。 */
function parseTomlInlineTable(raw: string): Record<string, string> | null {
  const inner = raw.slice(1, -1).trim();
  if (!inner) return {};
  const entries: string[] = [];
  let start = 0;
  let quote: string | null = null;
  let escape = false;
  for (let i = 0; i < inner.length; i += 1) {
    const ch = inner[i];
    if (escape) {
      escape = false;
      continue;
    }
    if (quote) {
      if (ch === "\\" && quote === '"') escape = true;
      else if (ch === quote) quote = null;
      continue;
    }
    if (ch === '"' || ch === "'") {
      quote = ch;
      continue;
    }
    if (ch === ",") {
      entries.push(inner.slice(start, i).trim());
      start = i + 1;
    }
  }
  entries.push(inner.slice(start).trim());

  const out: Record<string, string> = {};
  for (const part of entries) {
    if (!part) continue;
    let eq = -1;
    let q: string | null = null;
    let esc = false;
    for (let i = 0; i < part.length; i += 1) {
      const ch = part[i];
      if (esc) { esc = false; continue; }
      if (q) {
        if (ch === "\\" && q === '"') esc = true;
        else if (ch === q) q = null;
        continue;
      }
      if (ch === '"' || ch === "'") { q = ch; continue; }
      if (ch === "=") { eq = i; break; }
    }
    if (eq <= 0) return null;
    const k = unescapeTomlString(part.slice(0, eq).trim());
    const v = unescapeTomlString(part.slice(eq + 1).trim());
    if (k) out[k] = v;
  }
  return out;
}

/** 解析单段 Codex `[mcp_servers.<id>]` 及其 `.env` / `.headers` 子表 TOML 片段。 */
function tryParseCodexToml(text: string): RecognizedPaste | null {
  const headerMatch = /^\[mcp_servers\.([^\]\r\n]+)\]\s*$/m.exec(text);
  if (!headerMatch) return null;
  const rawId = headerMatch[1].trim().replace(/^["']|["']$/g, "");
  if (!rawId) return null;
  const body = text.slice(headerMatch.index + headerMatch[0].length);
  const spec: Record<string, unknown> = {};
  let section: "root" | "env" | "headers" = "root";
  const prefix = `mcp_servers.${rawId}.`;
  const quotedPrefix = `mcp_servers."${rawId}".`;
  for (const rawLine of body.split(/\r?\n/)) {
    const line = rawLine.trim();
    if (!line || line.startsWith("#")) continue;
    if (line.startsWith("[") && line.endsWith("]")) {
      const secName = line.slice(1, -1).trim();
      const sub = secName.startsWith(prefix)
        ? secName.slice(prefix.length)
        : secName.startsWith(quotedPrefix)
          ? secName.slice(quotedPrefix.length)
          : null;
      if (sub === "env" || sub === "http_headers" || sub === "headers") {
        section = sub === "env" ? "env" : "headers";
        continue;
      }
      break;
    }
    const eq = line.indexOf("=");
    if (eq <= 0) continue;
    const key = unescapeTomlString(line.slice(0, eq).trim());
    const valRaw = line.slice(eq + 1).trim();
    if (section === "env" || section === "headers") {
      const bag = (spec[section] && typeof spec[section] === "object"
        ? spec[section]
        : {}) as Record<string, string>;
      bag[key] = unescapeTomlString(valRaw);
      spec[section] = bag;
      continue;
    }
    if (valRaw.startsWith("[") && valRaw.endsWith("]")) {
      try {
        spec[key] = JSON.parse(valRaw);
      } catch {
        continue;
      }
    } else if (valRaw.startsWith("{") && valRaw.endsWith("}")) {
      const parsedTable = parseTomlInlineTable(valRaw);
      if (parsedTable) spec[key] = parsedTable;
    } else if ((valRaw.startsWith('"') && valRaw.endsWith('"')) || (valRaw.startsWith("'") && valRaw.endsWith("'"))) {
      spec[key] = unescapeTomlString(valRaw);
    } else if (valRaw === "true" || valRaw === "false") {
      spec[key] = valRaw === "true";
    }
  }
  if (!looksLikeSpec(spec)) return null;
  return {
    format: "codexToml",
    id: rawId,
    spec: normalizeMcpSpec(spec),
    totalEntries: 1,
  };
}

/**
 * 识别粘贴的 MCP 配置文本，提取首个条目并归一格式。
 * 兼容：单个对象、`"id": {...}`、`{"mcpServers": {...}}`、OpenCode `{"mcp": {...}}`、
 * Codex JSON `{"mcp_servers": {...}}`、以及 Codex TOML `[mcp_servers.id]`。
 */
export function recognizeMcpPaste(raw: string): RecognizedPaste | null {
  const trimmed = raw.trim();
  if (!trimmed) return null;

  if (trimmed.includes("[mcp_servers.")) {
    const tomlHit = tryParseCodexToml(trimmed);
    if (tomlHit) return tomlHit;
  }

  let parsed: unknown;
  try {
    parsed = JSON.parse(trimmed);
  } catch {
    // 兼容粘贴片段 `"my-mcp": { "command": "npx", ... }`（外层缺花括号）
    try {
      parsed = JSON.parse(`{${trimmed.replace(/,\s*$/, "")}}`);
    } catch {
      return null;
    }
  }
  if (!isPlainObject(parsed)) return null;

  const pickFirst = (map: Record<string, unknown>, format: PasteFormat): RecognizedPaste | null => {
    const entries = Object.entries(map).filter(([, v]) => isPlainObject(v));
    if (entries.length === 0) return null;
    const [firstId, firstVal] = entries[0];
    return {
      format,
      id: firstId,
      spec: normalizeMcpSpec(firstVal as Record<string, unknown>),
      totalEntries: entries.length,
    };
  };

  if (isPlainObject(parsed.mcpServers)) return pickFirst(parsed.mcpServers, "mcpServers");
  if (isPlainObject(parsed.mcp)) return pickFirst(parsed.mcp, "opencode");
  if (isPlainObject(parsed.mcp_servers)) return pickFirst(parsed.mcp_servers, "codex");
  if (looksLikeSpec(parsed)) {
    return { format: "single", id: "", spec: normalizeMcpSpec(parsed), totalEntries: 1 };
  }
  const keys = Object.keys(parsed);
  if (keys.length > 0 && keys.every((k) => looksLikeSpec(parsed[k]))) {
    return pickFirst(parsed, "named");
  }
  return null;
}
