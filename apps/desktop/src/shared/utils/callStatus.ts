import type { StatusTone } from "../ui/StatusPill";

/**
 * 一次调用的状态：颜色和文字统一在这里定义。
 */
const TONES: Record<string, StatusTone> = {
  completed: "ok",
  failed: "bad",
  error: "bad",
  cancelled: "warn",
  running: "info",
};

export function callStatusTone(status: string): StatusTone {
  return TONES[status] ?? "idle";
}

export function callStatusLabel(status: string): string {
  switch (status) {
    case "completed": return t("成功");
    case "failed": return t("失败");
    case "error": return t("错误");
    case "cancelled": return t("已取消");
    case "running": return t("进行中");
    default: return status;
  }
}

export function callClientLabel(source: string): string {
  switch (source) {
    case "cursor": return "Grok Build";
    case "grok_build": return "Grok Build";
    case "codex": return "Codex";
    case "claude": return "Claude";
    case "claude_code": return "Claude Code";
    case "claude_desktop": return "Claude Desktop";
    case "opencode": return "OpenCode";
    case "deepseek_harness": return "DeepSeek Harness";
    case "antigravity": return "Antigravity";
    case "workbuddy": return "WorkBuddy";
    case "zcode": return "ZCode";
    case "qoder_cli": return "Qoder CLI";
    case "gemini_cli": return "Gemini CLI";
    case "pi": return "Pi";
    case "minimax_code": return "MiniMax Code";
    case "kimi_code": return "Kimi Code";
    case "oh_my_pi": return "Oh My Pi";
    case "github_copilot_cli": return "GitHub Copilot CLI";
    case "codebuddy_cli": return "CodeBuddy CLI";
    case "step_code": return "Step Code";
    case "openclaw": return "OpenClaw";
    case "hermes": return "Hermes";
    case "external_api": return t("外部 API");
    case "internal": return t("内部调用");
    default: return source;
  }
}

export const callClientSources = [
  "cursor",
  "codex",
  "claude",
  "external_api",
  "internal",
] as const;

export function isOfficialRoute(route: string): boolean {
  return route === "official" || route === "cursor_official";
}

export function isSessionLogRoute(route: string): boolean {
  return route === "session_log";
}

export function callRouteLabel(call: { client_source: string; route: string }): string {
  if (isSessionLogRoute(call.route)) {
    return `${callClientLabel(call.client_source)} · ${t("会话日志")}`;
  }
  const official = isOfficialRoute(call.route);
  switch (call.client_source) {
    case "cursor": return official ? `Grok · ${t("官方")}` : "Grok · BYOK";
    case "codex": return official ? `Codex · ${t("官方")}` : "Codex · BYOK";
    case "claude": return official ? `Claude · ${t("官方")}` : "Claude · BYOK";
    case "external_api": return official ? `${t("外部 API")} · ${t("官方")}` : `${t("外部 API")} · BYOK`;
    default: return official ? t("官方") : "BYOK";
  }
}
