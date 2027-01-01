import byokPng from "../../../src-tauri/icons/128x128.png";
import type { IconifyIcon } from "@iconify/react/offline";
import antigravitySvg from "../assets/agent-icons/antigravity.svg";
import hermesPng from "../assets/agent-icons/hermes.png";
import ompSvg from "../assets/agent-icons/omp.svg";
import openclawSvg from "../assets/agent-icons/openclaw.svg";
import opencodeSvg from "../assets/agent-icons/opencode.svg";
import piSvg from "../assets/agent-icons/pi.svg";
import workbuddySvg from "../assets/agent-icons/workbuddy.svg";
import zcodePng from "../assets/agent-icons/zcode.png";
import deepseekSvg from "../assets/provider-icons/deepseek.svg";
import geminiSvg from "../assets/provider-icons/gemini.svg";
import grokSvg from "../assets/provider-icons/grok.svg";
import minimaxSvg from "../assets/provider-icons/minimax.svg";
import {
  claudeIcon,
  kimiIcon,
  openAiIcon,
  puzzleIcon,
} from "../ui/icons";
import {
  codeBuddyIcon,
  githubCopilotIcon,
  qoderIcon,
  stepfunIcon,
} from "../ui/sourceBrandIcons";

export type SourceIconSpec = {
  icon?: IconifyIcon;
  src?: string;
  /** 图标本身已含圆角底板（如 Grok、WorkBuddy、ZCode 等），铺满槽位即可。 */
  tile?: boolean;
  /** 为 Claude Code 等工具标记右下角终端微角标。 */
  terminalBadge?: boolean;
  /** 图标建议着色（如 BYOK 主强调色）。 */
  accent?: boolean;
};

/**
 * 解析 BYOK 自身及全部 20 个外部 Agent 来源对应的图标。
 *
 * 与开源项目 CC Switch 的图标语义保持一致：自带实底的方标走 `<img>` + `tile`，
 * 单色矢量图标走 Iconify 内联 SVG（`currentColor` 自适应亮色与暗色主题）。
 */
export function resolveSourceIcon(sourceId: string): SourceIconSpec {
  switch (sourceId) {
    case "byok":
    case "internal":
      return { src: byokPng, tile: true };
    case "claude_code":
      return { icon: claudeIcon, terminalBadge: true };
    case "claude":
    case "claude_desktop":
      return { icon: claudeIcon };
    case "codex":
      return { icon: openAiIcon };
    case "opencode":
      return { src: opencodeSvg, tile: true };
    case "deepseek_harness":
      return { src: deepseekSvg };
    case "antigravity":
      return { src: antigravitySvg };
    case "workbuddy":
      return { src: workbuddySvg, tile: true };
    case "zcode":
      return { src: zcodePng, tile: true };
    case "qoder_cli":
      return { icon: qoderIcon };
    case "gemini_cli":
      return { src: geminiSvg };
    case "cursor":
    case "grok_build":
      return { src: grokSvg, tile: true };
    case "pi":
      return { src: piSvg };
    case "minimax_code":
      return { src: minimaxSvg };
    case "kimi_code":
      return { icon: kimiIcon };
    case "oh_my_pi":
      return { src: ompSvg, tile: true };
    case "github_copilot_cli":
      return { icon: githubCopilotIcon };
    case "codebuddy_cli":
      return { icon: codeBuddyIcon };
    case "step_code":
      return { icon: stepfunIcon };
    case "openclaw":
      return { src: openclawSvg };
    case "hermes":
      return { src: hermesPng, tile: true };
    default:
      return { icon: puzzleIcon };
  }
}
