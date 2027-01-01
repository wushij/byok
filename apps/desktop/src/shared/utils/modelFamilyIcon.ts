import type { IconifyIcon } from "@iconify/react/offline";
import type { Model, ModelFamily, ModelType } from "../api";
import deepseekSvg from "../assets/provider-icons/deepseek.svg";
import doubaoSvg from "../assets/provider-icons/doubao.svg";
import geminiSvg from "../assets/provider-icons/gemini.svg";
import grokSvg from "../assets/provider-icons/grok.svg";
import hunyuanSvg from "../assets/provider-icons/hunyuan.svg";
import minimaxSvg from "../assets/provider-icons/minimax.svg";
import qwenSvg from "../assets/provider-icons/qwen.svg";
import xiaomimimoSvg from "../assets/provider-icons/xiaomimimo.svg";
import zhipuSvg from "../assets/provider-icons/zhipu.svg";
import { claudeIcon, kimiIcon, openAiIcon, puzzleIcon } from "../ui/icons";
import { stepfunIcon } from "../ui/sourceBrandIcons";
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
 * 根据模型定价页 14 组供应商分类键直接返回专属品牌图标（覆盖 MiMo、Step、豆包、混元等）。
 */
export function resolveVendorGroupIcon(group: string | undefined | null): VendorIconProps {
  switch (group) {
    case "deepseek":
      return { src: deepseekSvg };
    case "gemini":
      return { src: geminiSvg };
    case "openai":
      return { icon: openAiIcon };
    case "claude":
      return { icon: claudeIcon };
    case "qwen":
      return { src: qwenSvg };
    case "glm":
      return { src: zhipuSvg };
    case "kimi":
      return { icon: kimiIcon };
    case "minimax":
      return { src: minimaxSvg };
    case "grok":
      return { src: grokSvg, tile: true };
    case "mimo":
      return { src: xiaomimimoSvg, tile: true };
    case "step":
      return { icon: stepfunIcon };
    case "doubao":
      return { src: doubaoSvg };
    case "hunyuan":
      return { src: hunyuanSvg };
    default:
      return { icon: puzzleIcon };
  }
}

/**
 * 解析模型所属供应商/家族的品牌图标。
 *
 * 先读取模型显式选择的家族；若为 `default` 或缺失，再用模型名称与地址自动推断，
 * 仍未命中时检查扩展品牌关键字（MiMo / Step / 豆包 / 混元），最后按接口协议兜底。
 */
export function resolveModelVendorIcon(
  model: Partial<Pick<Model, "model_family" | "model_id" | "base_url" | "type">>,
): VendorIconProps {
  const family: ModelFamily = model.model_family && model.model_family !== "default"
    ? model.model_family
    : inferModelFamily(model.model_id ?? "", model.base_url ?? "");
  if (family !== "default") {
    return resolveFamilyVendorIcon(family, model.type ?? "openai");
  }
  const lower = (model.model_id ?? "").trim().toLowerCase();
  if (lower.includes("mimo")) return { src: xiaomimimoSvg, tile: true };
  if (lower.includes("step")) return { icon: stepfunIcon };
  if (lower.includes("doubao")) return { src: doubaoSvg };
  if (lower.includes("hunyuan") || lower.startsWith("hy-")) return { src: hunyuanSvg };
  return resolveFamilyVendorIcon("default", model.type ?? "openai");
}
