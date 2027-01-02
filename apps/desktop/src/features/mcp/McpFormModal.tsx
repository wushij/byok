import { Activity, AlertTriangle, CheckCircle2, ChevronDown, ChevronRight, ClipboardPaste, Eye, EyeOff, Loader2, ShieldAlert } from "lucide-react";
import { useEffect, useMemo, useRef, useState } from "react";
import { api, type McpConnectivityResult, type McpServerView, type ToolTargetStatus, type UpsertMcpInput } from "../../shared/api";
import { Button } from "../../shared/ui/Button";
import controls from "../../shared/ui/Controls.module.scss";
import { JsonEditor } from "../../shared/ui/JsonEditor";
import { Modal } from "../../shared/ui/Modal";
import { Segmented } from "../../shared/ui/Segmented";
import { ToolTargetPicker } from "../extensions/ToolTargetPicker";
import { formatConnectivityDetail } from "./connectivityText";
import {
  buildMcpPresets,
  buildSpecFromConnection,
  connectionFromSpec,
  normalizeMcpSpec,
  recognizeMcpPaste,
  type McpDraftConnection,
  type McpPreset,
  type McpTransport,
} from "./mcpDraft";
import styles from "./McpManagementPage.module.scss";

type Mode = "form" | "json";

function formatKvError(field: "env" | "headers", line?: number, raw?: string): string {
  const label = field === "env" ? t("环境变量") : t("请求头");
  if (line !== undefined) {
    return t("{label}第 {line} 行格式错误（需为 KEY=VALUE）：{raw}", {
      label,
      line,
      raw: raw ?? "",
    });
  }
  return t("{label}格式错误", { label });
}

export function McpFormModal({
  open,
  editing,
  tools,
  busy,
  onClose,
  onSubmit,
}: {
  open: boolean;
  editing: McpServerView | null;
  tools: ToolTargetStatus[];
  busy: boolean;
  onClose: () => void;
  onSubmit: (input: UpsertMcpInput) => Promise<void>;
}) {
  const presets = useMemo(() => buildMcpPresets(), []);
  const [mode, setMode] = useState<Mode>("form");
  const [id, setId] = useState("");
  const [name, setName] = useState("");
  const [description, setDescription] = useState("");
  const [tagsText, setTagsText] = useState("");
  const [homepage, setHomepage] = useState("");
  const [docs, setDocs] = useState("");
  const [metaOpen, setMetaOpen] = useState(false);
  const [pasteOpen, setPasteOpen] = useState(false);
  const [pasteText, setPasteText] = useState("");
  const [pasteNotice, setPasteNotice] = useState<string | null>(null);
  const [activePresetId, setActivePresetId] = useState<string | null>(null);

  const [conn, setConn] = useState<McpDraftConnection>(() => connectionFromSpec(undefined));
  const [argsText, setArgsText] = useState("");
  const [jsonText, setJsonText] = useState("{}");
  const [revealJsonSecrets, setRevealJsonSecrets] = useState(true);
  const [enabledApps, setEnabledApps] = useState<string[]>([]);
  const [error, setError] = useState<string | null>(null);
  const [probing, setProbing] = useState(false);
  const [probeResult, setProbeResult] = useState<{ signature: string; result: McpConnectivityResult } | null>(null);
  const probeAbortRef = useRef<AbortController | null>(null);

  const stopProbe = () => {
    probeAbortRef.current?.abort();
    probeAbortRef.current = null;
    setProbing(false);
  };

  useEffect(() => () => {
    probeAbortRef.current?.abort();
    probeAbortRef.current = null;
  }, []);

  useEffect(() => {
    if (!open) {
      stopProbe();
      setProbeResult(null);
      return;
    }
    stopProbe();
    setProbeResult(null);
    setError(null);
    setMode("form");
    setPasteOpen(false);
    setPasteText("");
    setPasteNotice(null);
    setActivePresetId(null);
    setRevealJsonSecrets(true);
    if (editing) {
      const cfg = editing.server_config ?? {};
      const nextConn = connectionFromSpec(cfg);
      setId(editing.id);
      setName(editing.name && editing.name !== editing.id ? editing.name : "");
      setDescription(editing.description ?? "");
      setTagsText((editing.tags ?? []).join(", "));
      setHomepage(editing.homepage ?? "");
      setDocs(editing.docs ?? "");
      setMetaOpen(Boolean(editing.description || editing.tags?.length || editing.homepage || editing.docs));
      setConn(nextConn);
      setArgsText(nextConn.args.join("\n"));
      setEnabledApps(editing.enabled_apps);
      setJsonText(JSON.stringify(normalizeMcpSpec(cfg), null, 2));
    } else {
      const emptyConn = connectionFromSpec({ type: "stdio" });
      setId("");
      setName("");
      setDescription("");
      setTagsText("");
      setHomepage("");
      setDocs("");
      setMetaOpen(false);
      setConn(emptyConn);
      setArgsText("");
      setEnabledApps([]);
      setJsonText(
        JSON.stringify(
          { type: "stdio", command: "npx", args: ["-y", "@modelcontextprotocol/server-filesystem"] },
          null,
          2,
        ),
      );
    }
  }, [editing, open]);

  const applyPreset = (preset: McpPreset) => {
    const nextConn = connectionFromSpec(preset.spec);
    setActivePresetId(preset.id);
    if (!editing) {
      setId(preset.id);
      setName(preset.name);
    }
    setDescription(preset.description);
    setTagsText(preset.tags.join(", "));
    setHomepage(preset.homepage);
    setDocs(preset.docs);
    setConn(nextConn);
    setArgsText(nextConn.args.join("\n"));
    setJsonText(JSON.stringify(preset.spec, null, 2));
    setError(null);
    setPasteNotice(null);
  };

  const applyPasteText = (raw: string) => {
    setPasteText(raw);
    if (!raw.trim()) {
      setPasteNotice(null);
      return;
    }
    const recognized = recognizeMcpPaste(raw);
    if (!recognized) {
      setPasteNotice(null);
      return;
    }
    const nextConn = connectionFromSpec(recognized.spec);
    setConn(nextConn);
    setArgsText(nextConn.args.join("\n"));
    setJsonText(JSON.stringify(recognized.spec, null, 2));
    if (!editing && recognized.id) {
      setId(recognized.id);
    }
    setActivePresetId(null);
    setError(null);
    const fmtLabel =
      recognized.format === "codexToml"
        ? "Codex TOML"
        : recognized.format === "codex"
          ? "Codex JSON"
          : recognized.format === "opencode"
            ? "OpenCode"
            : recognized.format === "mcpServers"
              ? "mcpServers"
              : "MCP JSON";
    setPasteNotice(
      recognized.totalEntries > 1
        ? t("已识别 {format}（共 {total} 项，已填入首个「{name}」）", {
            format: fmtLabel,
            total: recognized.totalEntries,
            name: recognized.id || nextConn.command || nextConn.url,
          })
        : t("已识别并填入 {format} 配置", { format: fmtLabel }),
    );
  };

  const handleModeChange = (next: string) => {
    const target = next as Mode;
    if (target === mode) return;
    if (target === "json") {
      // 切到 JSON 前允许空 command/url 预览骨架，但仍严格校验 env/headers 行格式。
      const display = buildSpecFromConnection(conn, argsText, !revealJsonSecrets);
      if (!display.ok && (display.field === "env" || display.field === "headers")) {
        setError(formatKvError(display.field, display.line, display.raw));
        return;
      }
      if (display.ok) {
        setJsonText(JSON.stringify(display.spec, null, 2));
      } else {
        // 保持当前 revealJsonSecrets 开关状态，绝不在明文模式下硬编码脱敏导致真实凭据被覆写为 ••••••••。
        const preview = buildSpecFromConnection(conn, argsText, !revealJsonSecrets);
        if (preview.ok) {
          setJsonText(JSON.stringify(preview.spec, null, 2));
        }
      }
      setError(null);
      setMode("json");
      return;
    }

    // 切回表单：若 JSON 存在语法或结构错误，阻止切换并报错，绝不静默丢弃用户改动。
    try {
      const recognized = recognizeMcpPaste(jsonText);
      if (!recognized) {
        setError(t("JSON 内容无法解析为有效 MCP 配置，请修正后再切换回表单"));
        return;
      }
      // 若当前处于脱敏状态（值全是 ••••••••），不要用掩码覆盖原草稿里的真实 env/headers。
      const nextConn = connectionFromSpec(recognized.spec);
      if (!revealJsonSecrets) {
        nextConn.envText = conn.envText;
        nextConn.headersText = conn.headersText;
      }
      setConn(nextConn);
      setArgsText(nextConn.args.join("\n"));
      if (!editing && !id.trim() && recognized.id) {
        setId(recognized.id);
      }
      setError(null);
      setMode("form");
    } catch (cause) {
      setError(t("JSON 格式无效：{error}", { error: String(cause) }));
    }
  };

  const restoreMaskedMap = (
    edited: unknown,
    original: unknown,
  ): Record<string, string> | null => {
    if (!edited || typeof edited !== "object" || Array.isArray(edited)) return null;
    const origObj = original && typeof original === "object" && !Array.isArray(original)
      ? (original as Record<string, unknown>)
      : {};
    const out: Record<string, string> = {};
    for (const [k, v] of Object.entries(edited as Record<string, unknown>)) {
      if (v === "••••••••" && typeof origObj[k] === "string") {
        out[k] = origObj[k] as string;
      } else {
        out[k] = String(v ?? "");
      }
    }
    return out;
  };

  const formatKvLines = (map: Record<string, string>): string =>
    Object.entries(map)
      .map(([k, v]) => `${k}=${v}`)
      .join("\n");

  const toggleRevealSecrets = () => {
    const nextReveal = !revealJsonSecrets;
    if (mode === "json") {
      const recognized = recognizeMcpPaste(jsonText);
      if (!recognized) {
        setError(t("JSON 内容暂无效，无法切换明文/脱敏预览"));
        return;
      }
      const updated = connectionFromSpec(recognized.spec);
      if (!revealJsonSecrets) {
        const orig = buildSpecFromConnection(conn, argsText, false);
        if (orig.ok) {
          const restored = restoreMaskedMap(recognized.spec.env, orig.spec.env);
          const restoredHeaders = restoreMaskedMap(recognized.spec.headers, orig.spec.headers);
          if (restored) updated.envText = formatKvLines(restored);
          if (restoredHeaders) updated.headersText = formatKvLines(restoredHeaders);
        }
      }
      setConn(updated);
      setArgsText(updated.args.join("\n"));
      const rebuilt = buildSpecFromConnection(updated, updated.args.join("\n"), !nextReveal);
      if (rebuilt.ok) {
        setJsonText(JSON.stringify(rebuilt.spec, null, 2));
      }
    }
    setRevealJsonSecrets(nextReveal);
  };

  const resolveDraftSpec = (): { ok: true; spec: Record<string, unknown>; inferredId: string } | { ok: false; error: string } => {
    let inferredId = id.trim();
    if (mode === "json") {
      const recognized = recognizeMcpPaste(jsonText);
      if (!recognized) {
        return { ok: false, error: t("JSON 格式无效或缺少 command / url 字段") };
      }
      if (recognized.totalEntries > 1) {
        return { ok: false, error: t("JSON 模式粘贴多个服务时请只保留 1 个服务条目") };
      }
      if (!inferredId && recognized.id) inferredId = recognized.id;
      const spec = { ...recognized.spec };
      // 脱敏视图下仅还原仍保持掩码占位符的键，允许用户正常删除或新增字段。
      if (!revealJsonSecrets) {
        const orig = buildSpecFromConnection(conn, argsText, false);
        if (orig.ok) {
          const restoredEnv = restoreMaskedMap(spec.env, orig.spec.env);
          const restoredHeaders = restoreMaskedMap(spec.headers, orig.spec.headers);
          if (restoredEnv && Object.keys(restoredEnv).length > 0) spec.env = restoredEnv;
          else if (restoredEnv) delete spec.env;
          if (restoredHeaders && Object.keys(restoredHeaders).length > 0) spec.headers = restoredHeaders;
          else if (restoredHeaders) delete spec.headers;
        }
      }
      return { ok: true, spec, inferredId };
    }
    const built = buildSpecFromConnection(conn, argsText, false);
    if (!built.ok) {
      if (built.field === "command") {
        return { ok: false, error: t("stdio 类型请填写 command 命令") };
      }
      if (built.field === "url") {
        return { ok: false, error: t("远程类型请填写 URL 地址") };
      }
      return { ok: false, error: formatKvError(built.field, built.line, built.raw) };
    }
    return { ok: true, spec: built.spec, inferredId };
  };

  const draftSignature = useMemo(
    () => `${mode}::${JSON.stringify(conn)}::${argsText}::${mode === "json" ? jsonText : ""}`,
    [argsText, conn, jsonText, mode],
  );
  const activeProbeResult = probeResult && probeResult.signature === draftSignature ? probeResult.result : null;

  const testDraftConnection = async () => {
    if (probing) {
      stopProbe();
      return;
    }
    setError(null);
    const resolved = resolveDraftSpec();
    if (!resolved.ok) {
      setError(resolved.error);
      return;
    }
    const controller = new AbortController();
    probeAbortRef.current = controller;
    setProbing(true);
    setProbeResult(null);
    try {
      const result = await api.checkMcpSpec(resolved.spec, controller.signal);
      if (controller.signal.aborted) return;
      setProbeResult({ signature: draftSignature, result });
    } catch (cause) {
      if (controller.signal.aborted) return;
      setError(cause instanceof Error ? cause.message : String(cause));
    } finally {
      if (probeAbortRef.current === controller) {
        probeAbortRef.current = null;
        setProbing(false);
      }
    }
  };

  const submit = async () => {
    setError(null);
    const resolved = resolveDraftSpec();
    if (!resolved.ok) {
      setError(resolved.error);
      return;
    }
    const finalId = resolved.inferredId;
    const spec = resolved.spec;

    if (!finalId) {
      setError(t("请填写 MCP 服务标识"));
      return;
    }
    if (finalId.includes("/") || finalId.includes("\\")) {
      setError(t("服务标识不能包含斜杠 / 或 \\"));
      return;
    }

    const tags = tagsText
      .split(/[,，]/)
      .map((item) => item.trim())
      .filter(Boolean);

    try {
      await onSubmit({
        id: finalId,
        name: name.trim() || finalId,
        description: description.trim() || null,
        homepage: homepage.trim() || null,
        docs: docs.trim() || null,
        tags,
        server_config: spec,
        enabled_apps: enabledApps,
        sync_enabled_apps: true,
      });
    } catch (cause) {
      setError(cause instanceof Error ? cause.message : String(cause));
    }
  };

  const extraFieldKeys = Object.keys(conn.extra);
  const currentTransport: McpTransport = conn.transport;
  const submitLabel = editing
    ? enabledApps.length > 0
      ? t("保存并同步")
      : t("保存")
    : enabledApps.length > 0
      ? t("添加并同步")
      : t("仅添加");

  return (
    <Modal
      open={open}
      dialogClassName={styles.formDialog}
      busy={busy}
      title={editing ? t("编辑 MCP：{name}", { name: editing.name }) : t("添加 MCP 服务")}
      submitLabel={submitLabel}
      secondaryAction={
        <Button disabled={busy} onClick={() => void testDraftConnection()}>
          {probing ? (
            <>
              <Loader2 size={13} strokeWidth={2.2} className={controls.spin} />
              {t("停止测试")}
            </>
          ) : (
            <>
              <Activity size={13} strokeWidth={2} />
              {t("测试连接")}
            </>
          )}
        </Button>
      }
      onClose={() => {
        stopProbe();
        onClose();
      }}
      onSubmit={() => void submit()}
    >
      <div className={styles.formGrid}>
        <div className={styles.toolbarRow}>
          <Segmented
            ariaLabel={t("编辑模式")}
            value={mode}
            onChange={handleModeChange}
            options={[
              { value: "form", label: t("表单") },
              { value: "json", label: "JSON" },
            ]}
          />
          {mode === "form" && (
            <Segmented
              ariaLabel={t("传输类型")}
              value={currentTransport}
              onChange={(next) => {
                setError(null);
                setConn((prev) => ({ ...prev, transport: next as McpTransport }));
              }}
              options={[
                { value: "stdio", label: "stdio" },
                { value: "http", label: "http" },
                { value: "sse", label: "sse" },
              ]}
            />
          )}
        </div>

        {!editing && mode === "form" && (
          <div className={styles.presetBar}>
            <span className={styles.presetLabel}>{t("常用预设")}</span>
            {presets.map((preset) => (
              <button
                key={preset.id}
                type="button"
                className={styles.presetBtn}
                data-active={activePresetId === preset.id || undefined}
                onClick={() => applyPreset(preset)}
              >
                {preset.name}
              </button>
            ))}
            <button
              type="button"
              className={styles.presetBtn}
              data-active={pasteOpen || undefined}
              onClick={() => setPasteOpen((prev) => !prev)}
            >
              <ClipboardPaste size={11} style={{ marginRight: 4, verticalAlign: "-1px" }} />
              {t("粘贴识别")}
            </button>
          </div>
        )}

        {!editing && mode === "form" && pasteOpen && (
          <div className={styles.pasteBox}>
            <textarea
              className={styles.textarea}
              style={{ minHeight: 72 }}
              value={pasteText}
              placeholder={t("粘贴任意格式的 mcpServers、OpenCode mcp、Codex TOML 或单个对象 JSON，自动填入下方表单…")}
              onChange={(event) => applyPasteText(event.target.value)}
            />
            {pasteNotice && <span className={styles.pasteMeta}>{pasteNotice}</span>}
          </div>
        )}

        <div className={styles.twoCols}>
          <label className={styles.field}>
            <span className={styles.label}>{t("服务标识（ID）")}</span>
            <input
              className={styles.input}
              value={id}
              disabled={Boolean(editing)}
              placeholder="context7 / chrome-devtools"
              onChange={(event) => {
                setError(null);
                setId(event.target.value);
              }}
            />
          </label>
          <label className={styles.field}>
            <span className={styles.label}>{t("显示名称")}</span>
            <input
              className={styles.input}
              value={name}
              placeholder={t("留空则与标识一致")}
              onChange={(event) => setName(event.target.value)}
            />
          </label>
        </div>

        {mode === "form" ? (
          currentTransport === "stdio" ? (
            <>
              <div className={styles.twoCols}>
                <label className={styles.field}>
                  <span className={styles.label}>{t("启动命令（command）")}</span>
                  <input
                    className={styles.input}
                    value={conn.command}
                    placeholder="npx / uvx / node"
                    onChange={(event) => {
                      setError(null);
                      setConn((prev) => ({ ...prev, command: event.target.value }));
                    }}
                  />
                </label>
                <label className={styles.field}>
                  <span className={styles.label}>{t("工作目录（cwd，可选）")}</span>
                  <input
                    className={styles.input}
                    value={conn.cwd}
                    placeholder={t("默认由客户端决定")}
                    onChange={(event) =>
                      setConn((prev) => ({ ...prev, cwd: event.target.value }))
                    }
                  />
                </label>
              </div>
              <div className={styles.twoCols}>
                <label className={styles.field}>
                  <span className={styles.label}>{t("命令参数（每行一个）")}</span>
                  <textarea
                    className={styles.textarea}
                    value={argsText}
                    placeholder={"-y\n@modelcontextprotocol/server-github"}
                    onChange={(event) => setArgsText(event.target.value)}
                  />
                </label>
                <label className={styles.field}>
                  <span className={styles.label}>{t("环境变量（KEY=VALUE，每行一个）")}</span>
                  <textarea
                    className={styles.textarea}
                    value={conn.envText}
                    placeholder={"API_KEY=your_value"}
                    onChange={(event) => {
                      setError(null);
                      setConn((prev) => ({ ...prev, envText: event.target.value }));
                    }}
                  />
                </label>
              </div>
            </>
          ) : (
            <>
              <label className={styles.field}>
                <span className={styles.label}>{t("服务地址（URL）")}</span>
                <input
                  className={styles.input}
                  value={conn.url}
                  placeholder="https://example.com/mcp"
                  onChange={(event) => {
                    setError(null);
                    setConn((prev) => ({ ...prev, url: event.target.value }));
                  }}
                />
              </label>
              <label className={styles.field}>
                <span className={styles.label}>{t("请求头（KEY=VALUE，每行一个）")}</span>
                <textarea
                  className={styles.textarea}
                  value={conn.headersText}
                  placeholder={"Authorization=Bearer ..."}
                  onChange={(event) => {
                    setError(null);
                    setConn((prev) => ({ ...prev, headersText: event.target.value }));
                  }}
                />
              </label>
            </>
          )
        ) : (
          <div className={styles.field}>
            <div className={styles.jsonHeader}>
              <span className={styles.label}>
                {t("MCP 配置 JSON（兼容单个对象、mcpServers、OpenCode mcp、Codex TOML）")}
              </span>
              <button
                type="button"
                className={styles.disclosureBtn}
                onClick={toggleRevealSecrets}
              >
                {revealJsonSecrets ? <EyeOff size={13} /> : <Eye size={13} />}
                <span>{revealJsonSecrets ? t("脱敏隐藏值") : t("显示明文值")}</span>
              </button>
            </div>
            <div className={styles.editorWrap}>
              <JsonEditor
                value={jsonText}
                onChange={setJsonText}
                ariaLabel={t("MCP 配置 JSON")}
              />
            </div>
          </div>
        )}

        {mode === "form" && extraFieldKeys.length > 0 && (
          <div className={styles.infoNote}>
            {t("已保留 {count} 个扩展字段（{keys}），切到 JSON 模式可查看或修改。", {
              count: extraFieldKeys.length,
              keys: extraFieldKeys.join("、"),
            })}
          </div>
        )}

        <div className={styles.field}>
          <button
            type="button"
            className={styles.disclosureBtn}
            onClick={() => setMetaOpen((prev) => !prev)}
          >
            {metaOpen ? <ChevronDown size={14} /> : <ChevronRight size={14} />}
            <span>{t("备注、标签与文档链接（可选）")}</span>
          </button>
          {metaOpen && (
            <div className={styles.metaFold}>
              <div className={styles.twoCols}>
                <label className={styles.field}>
                  <span className={styles.label}>{t("备注说明")}</span>
                  <input
                    className={styles.input}
                    value={description}
                    placeholder={t("简述该 MCP 服务的用途")}
                    onChange={(event) => setDescription(event.target.value)}
                  />
                </label>
                <label className={styles.field}>
                  <span className={styles.label}>{t("标签（逗号分隔）")}</span>
                  <input
                    className={styles.input}
                    value={tagsText}
                    placeholder="stdio, docs, search"
                    onChange={(event) => setTagsText(event.target.value)}
                  />
                </label>
              </div>
              <div className={styles.twoCols}>
                <label className={styles.field}>
                  <span className={styles.label}>{t("主页 URL")}</span>
                  <input
                    className={styles.input}
                    value={homepage}
                    placeholder="https://..."
                    onChange={(event) => setHomepage(event.target.value)}
                  />
                </label>
                <label className={styles.field}>
                  <span className={styles.label}>{t("文档 URL")}</span>
                  <input
                    className={styles.input}
                    value={docs}
                    placeholder="https://..."
                    onChange={(event) => setDocs(event.target.value)}
                  />
                </label>
              </div>
            </div>
          )}
        </div>

        <ToolTargetPicker
          label={t("同步启用到以下工具")}
          tools={tools}
          selected={enabledApps}
          onChange={setEnabledApps}
          disabledReason={(tool) =>
            mode === "form" && currentTransport === "sse" && !tool.supports_sse
              ? t("{tool} 不支持 SSE 传输", { tool: tool.label })
              : null
          }
          badgeFor={(tool) =>
            mode === "form" && currentTransport === "sse" && tool.sse_as_http
              ? {
                  label: t("按 HTTP"),
                  tone: "warn",
                  title: t("{tool} 会将 SSE 地址按 Streamable HTTP 写入", { tool: tool.label }),
                }
              : null
          }
        />

        {activeProbeResult && (
          <div
            className={styles.modalProbeAlert}
            data-tone={
              activeProbeResult.status === "connected"
                ? "ok"
                : activeProbeResult.status === "auth_required"
                  ? "warn"
                  : "bad"
            }
            role={activeProbeResult.status === "failed" ? "alert" : "status"}
          >
            {activeProbeResult.status === "connected" ? (
              <CheckCircle2 size={14} strokeWidth={2} />
            ) : activeProbeResult.status === "auth_required" ? (
              <ShieldAlert size={14} strokeWidth={2} />
            ) : (
              <AlertTriangle size={14} strokeWidth={2} />
            )}
            <span>{formatConnectivityDetail(activeProbeResult)}</span>
          </div>
        )}
        {error && <div className={styles.errorText}>{error}</div>}
      </div>
    </Modal>
  );
}
