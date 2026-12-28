import type { IconifyIcon } from "@iconify/react/offline";
import type { Model, ModelFamily, ModelType } from "../api";
import deepseekSvg from "../assets/provider-icons/deepseek.svg";
import geminiSvg from "../assets/provider-icons/gemini.svg";
import grokSvg from "../assets/provider-icons/grok.svg";
import minimaxSvg from "../assets/provider-icons/minimax.svg";
import qwenSvg from "../assets/provider-icons/qwen.svg";
import zhipuSvg from "../assets/provider-icons/zhipu.svg";
import { claudeIcon, kimiIcon, openAiIcon } from "../ui/icons";
import { inferModelFamily } from "./modelFamily";

export type VendorIconProps = {
  icon?: IconifyIcon;
  src?: string;
  /** 图标本身已含圆角底板（如 Grok 黑色方标），放在徽章槽位时直接铺满而不套双层外框 */
  tile?: boolean;
};

/**
 * 根据已确定家族与接口协议返回对应的供应商图标。
 */
export function resolveFamilyVendorIcon(
  family: ModelFamily | undefined | null,
  fallbackType: ModelType = "openai",
): VendorIconProps {
  switch (family ?? "default") {
    case "deepseek":
      return { src: deepseekSvg };
    case "gemini":
      return { src: geminiSvg };
    case "claude":
      return { icon: claudeIcon };
    case "openai":
      return { icon: openAiIcon };
    case "grok":
      return { src: grokSvg, tile: true };
    case "kimi":
      return { icon: kimiIcon };
    case "glm":
      return { src: zhipuSvg };
    case "qwen":
      return { src: qwenSvg };
    case "minimax":
      return { src: minimaxSvg };
    case "default":
    default:
      return fallbackType === "anthropic" ? { icon: claudeIcon } : { icon: openAiIcon };
  }
}

/**
 * 解析模型所属供应商/家族的品牌图标。
 *
 * 先读取模型显式选择的家族；若为 `default` 或缺失，再用模型名称与地址自动推断，
 * 仍未命中时按接口协议（Anthropic / OpenAI）返回对应图标。
 */
export function resolveModelVendorIcon(
  model: Partial<Pick<Model, "model_family" | "model_id" | "base_url" | "type">>,
): VendorIconProps {
  const family: ModelFamily = model.model_family && model.model_family !== "default"
    ? model.model_family
    : inferModelFamily(model.model_id ?? "", model.base_url ?? "");
  return resolveFamilyVendorIcon(family, model.type ?? "openai");
}
