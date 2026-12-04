import type { IconifyIcon } from "@iconify/react/offline";
import type { ModelType } from "../api";
import deepseekIcon from "../assets/provider-icons/deepseek.svg";
import minimaxIcon from "../assets/provider-icons/minimax.svg";
import zhipuIcon from "../assets/provider-icons/zhipu.svg";
import { kimiIcon } from "../ui/icons";
import { defaultCustomHeaders } from "./modelDefaults";

export interface ModelPresetEntry {
  model_id: string;
  display_name: string;
  context_window_tokens: number | null;
  max_output_tokens: number | null;
}

/** 一个服务商在某种协议（anthropic / openai）下的接入端点 */
export interface ModelPresetEndpoint {
  baseUrl: string;
  /** true 时 baseUrl 即完整请求 URL；false 时由请求协议追加标准端点路径 */
  useFullUrl: boolean;
  /** openai 协议的请求端点（useFullUrl 为 true 时忽略） */
  openaiEndpoint: string;
  /** 非空时启用自定义 Headers（claude-cli 伪装头） */
  customHeaders: Record<string, string> | null;
}

export interface ModelPreset {
  key: string;
  /** 显示名与提示语在渲染期解析，语言切换后跟着变。 */
  name: () => string;
  icon: string | IconifyIcon;
  keyHint: () => string;
  /** 对应服务商获取 API Key 的官方控制台地址。 */
  apiKeyUrl: string;
  /** 预设服务商均同时提供 Anthropic 与 OpenAI 兼容协议 */
  endpoints: { anthropic: ModelPresetEndpoint; openai: ModelPresetEndpoint };
  models: ModelPresetEntry[];
}

const entry = (
  modelId: string,
  displayName: string,
  contextWindowTokens: number | null,
  maxOutputTokens: number | null,
): ModelPresetEntry => ({
  model_id: modelId,
  display_name: displayName,
  context_window_tokens: contextWindowTokens,
  max_output_tokens: maxOutputTokens,
});

const claudeHeaders = { ...defaultCustomHeaders };
/** anthropic 协议：填 Base URL，自动追加 /v1/messages */
const anthropic = (baseUrl: string): ModelPresetEndpoint => ({ baseUrl, useFullUrl: false, openaiEndpoint: "", customHeaders: claudeHeaders });
/** openai 协议：填 Base URL，自动追加 /v1/chat/completions */
const openaiChat = (baseUrl: string): ModelPresetEndpoint => ({ baseUrl, useFullUrl: false, openaiEndpoint: "/v1/chat/completions", customHeaders: null });
/** openai 协议：路径不规则，直接给完整请求 URL */
const openaiFullUrl = (url: string): ModelPresetEndpoint => ({ baseUrl: url, useFullUrl: true, openaiEndpoint: "/v1/chat/completions", customHeaders: null });

export const modelPresets: ModelPreset[] = [
  {
    key: "deepseek",
    name: () => "DeepSeek",
    icon: deepseekIcon,
    keyHint: () => "platform.deepseek.com → API Keys",
    apiKeyUrl: "https://platform.deepseek.com/api_keys",
    endpoints: {
      anthropic: anthropic("https://api.deepseek.com/anthropic"),
      openai: openaiChat("https://api.deepseek.com"),
    },
    models: [
      entry("deepseek-v4-pro", "DeepSeek V4 Pro", 1000000, 65536),
      entry("deepseek-v4-flash", "DeepSeek V4 Flash", 1000000, null),
    ],
  },
  {
    key: "zhipu",
    name: () => "GLM",
    icon: zhipuIcon,
    keyHint: () => t("bigmodel.cn → GLM Coding Plan → API Key（套餐 Key 与普通 Key 不通用）"),
    apiKeyUrl: "https://open.bigmodel.cn/usercenter/proj-mgmt/apikeys",
    endpoints: {
      anthropic: anthropic("https://open.bigmodel.cn/api/anthropic"),
      openai: openaiFullUrl("https://open.bigmodel.cn/api/coding/paas/v4/chat/completions"),
    },
    models: [
      entry("glm-5.3", "GLM 5.3", 1000000, 65536),
      entry("glm-5.2", "GLM 5.2", 200000, 32768),
      entry("glm-4.7", "GLM 4.7", 200000, 32768),
    ],
  },
  {
    key: "kimi",
    name: () => "Kimi",
    icon: kimiIcon,
    keyHint: () => t("Kimi Code 编程套餐页获取 API Key（api.kimi.com/coding 端点）"),
    apiKeyUrl: "https://www.kimi.com/code/console",
    endpoints: {
      anthropic: anthropic("https://api.kimi.com/coding"),
      openai: openaiChat("https://api.kimi.com/coding"),
    },
    models: [
      entry("k3", "Kimi K3", 1048576, 65536),
      entry("kimi-for-coding", "K2.7 Coding", 262144, 32768),
    ],
  },
  {
    key: "minimax",
    name: () => "MiniMax",
    icon: minimaxIcon,
    keyHint: () => t("platform.minimaxi.com → 订阅 Coding Plan → API Key"),
    apiKeyUrl: "https://platform.minimaxi.com",
    endpoints: {
      anthropic: anthropic("https://api.minimaxi.com/anthropic"),
      openai: { baseUrl: "https://api.minimaxi.com", useFullUrl: false, openaiEndpoint: "/v1/responses", customHeaders: null },
    },
    models: [
      entry("MiniMax-M3", "MiniMax M3", 1000000, 65536),
      entry("MiniMax-M2.7", "MiniMax M2.7", 205000, 32768),
    ],
  },
];

export const trimTrailingSlash = (url: string) => url.replace(/\/+$/, "");

export const presetEndpoint = (preset: ModelPreset, type: ModelType): ModelPresetEndpoint => preset.endpoints[type];

export type ProviderKeyPlatform = {
  label: string;
  url: string;
};

const KNOWN_KEY_PLATFORMS: Array<{ match: (host: string) => boolean; label: string; url: string }> = [
  { match: (h) => h === "api.openai.com" || h.endsWith(".openai.com"), label: "OpenAI", url: "https://platform.openai.com/api-keys" },
  { match: (h) => h === "api.anthropic.com" || h.endsWith(".anthropic.com"), label: "Anthropic", url: "https://console.anthropic.com/settings/keys" },
  { match: (h) => h === "api.deepseek.com" || h.endsWith(".deepseek.com"), label: "DeepSeek", url: "https://platform.deepseek.com/api_keys" },
  { match: (h) => h === "open.bigmodel.cn" || h.endsWith(".bigmodel.cn"), label: "GLM", url: "https://open.bigmodel.cn/usercenter/proj-mgmt/apikeys" },
  { match: (h) => h === "api.kimi.com" || h === "api.kimi.ai" || h.endsWith(".kimi.com"), label: "Kimi", url: "https://www.kimi.com/code/console" },
  { match: (h) => h === "api.moonshot.cn" || h === "api.moonshot.ai" || h.endsWith(".moonshot.cn") || h.endsWith(".moonshot.ai"), label: "Kimi", url: "https://platform.moonshot.cn/console/api-keys" },
  { match: (h) => h === "api.minimaxi.com" || h.endsWith(".minimaxi.com"), label: "MiniMax", url: "https://platform.minimaxi.com" },
  { match: (h) => h === "api.minimax.io" || h.endsWith(".minimax.io"), label: "MiniMax", url: "https://platform.minimax.io" },
  { match: (h) => h === "generativelanguage.googleapis.com", label: "Gemini", url: "https://aistudio.google.com/apikey" },
  { match: (h) => h === "dashscope.aliyuncs.com" || h.endsWith(".dashscope.aliyuncs.com"), label: "阿里云百炼", url: "https://bailian.console.aliyun.com/" },
  { match: (h) => h === "api.x.ai" || h.endsWith(".x.ai"), label: "xAI", url: "https://console.x.ai/" },
  { match: (h) => h === "openrouter.ai" || h.endsWith(".openrouter.ai"), label: "OpenRouter", url: "https://openrouter.ai/keys" },
  { match: (h) => h === "api.siliconflow.cn" || h.endsWith(".siliconflow.cn"), label: "硅基流动", url: "https://cloud.siliconflow.cn/account/ak" },
  { match: (h) => h.endsWith(".volces.com"), label: "火山方舟", url: "https://console.volcengine.com/ark/" },
];

function isLocalHostname(host: string): boolean {
  return host === "localhost" || host === "127.0.0.1" || host === "::1" || host === "[::1]" || host === "0.0.0.0";
}

function parseHttpUrl(raw: string): URL | null {
  const trimmed = raw.trim();
  if (!trimmed) return null;
  try {
    const parsed = new URL(/^[a-zA-Z][a-zA-Z0-9+.-]*:\/\//.test(trimmed) ? trimmed : `https://${trimmed}`);
    return (parsed.protocol === "http:" || parsed.protocol === "https:") && parsed.hostname ? parsed : null;
  } catch {
    return null;
  }
}

/**
 * 根据模型配置的接口地址与协议，解析用于跳转获取 API Key 的平台名称与官网地址。
 * 优先命中常用预设，其次匹配主流官网域名；对自定义远程中转地址则提供打开对应站点的快捷入口。
 */
export function resolveProviderKeyPlatform(baseUrl: string, modelType: ModelType): ProviderKeyPlatform | null {
  const normalizedBase = trimTrailingSlash(baseUrl.trim());
  if (!normalizedBase) {
    return modelType === "anthropic"
      ? { label: "Anthropic", url: "https://console.anthropic.com/settings/keys" }
      : { label: "OpenAI", url: "https://platform.openai.com/api-keys" };
  }

  for (const preset of modelPresets) {
    if (
      trimTrailingSlash(preset.endpoints.openai.baseUrl) === normalizedBase
      || trimTrailingSlash(preset.endpoints.anthropic.baseUrl) === normalizedBase
    ) {
      return { label: preset.name(), url: preset.apiKeyUrl };
    }
  }

  const parsed = parseHttpUrl(normalizedBase);
  if (!parsed) return null;
  const host = parsed.hostname.toLowerCase();
  const known = KNOWN_KEY_PLATFORMS.find((item) => item.match(host));
  if (known) return { label: known.label, url: known.url };
  if (isLocalHostname(host)) return null;
  return { label: host, url: parsed.origin };
}
