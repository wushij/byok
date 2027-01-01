import type { IconifyIcon } from "@iconify/react";
import { harnessClients } from "../features/harness/harnessClients";
import { settingsDestinations, settingsSections } from "../features/settings/settingsNavigation";
import type { LlmCall, Model, PluginDescriptor } from "../shared/api";
import { appStore } from "../shared/store/appStore";
import { themeOptions, type ThemeId } from "../shared/theme/theme";
import { callStatusLabel } from "../shared/utils/callStatus";
import { activityIcon, eyeIcon, refreshIcon } from "../shared/ui/icons";
import { navCallsIcon, navHarnessIcon, navMcpIcon, navModelsIcon, navOverviewIcon, navPluginsIcon, navPricingIcon, navSettingsIcon, navSkillsIcon, navTutorialIcon } from "../shared/ui/navIcons";

export type PaletteCommand = {
  id: string;
  group: string;
  label: string;
  hint?: string;
  icon: IconifyIcon | string;
  keywords?: string;
  /** 仅在用户输入搜索词后出现（避免模型、插件、设置子项与调用记录挤占默认导航列表）。 */
  searchOnly?: boolean;
  run: () => void;
};

function urlHost(raw?: string | null): string | undefined {
  if (!raw) return undefined;
  try {
    return new URL(raw).host || undefined;
  } catch {
    return undefined;
  }
}

/**
 * 命令面板的命令表。
 *
 * 从组件里抽出来只为一件事：这些 `run` 是**动作**，而动作失败必须有人接。打开调用详情
 * 这条曾经直接 `void api.openCallDetails(...)`，服务不可达时 rejection 没人接、面板照常
 * 关闭，界面一点反馈都没有；同一动作在调用表和首页走的是 `appStore`，错误会变成提示条。
 * 抽成模块后可以用假服务端断言「点了之后 store 里有没有错误」，组件只负责画。
 */
export function commandPaletteCommands(input: {
  calls: LlmCall[];
  models: Model[];
  plugins?: PluginDescriptor[];
  developerMode?: boolean;
  locale: string;
  theme: ThemeId;
  navigate: (path: string) => void;
  close: () => void;
}): PaletteCommand[] {
  const { calls, models, plugins = [], developerMode = false, locale, theme, navigate, close } = input;
  const go = (path: string) => () => { navigate(path); close(); };

  const pages: PaletteCommand[] = [
    {
      id: "page-overview",
      group: t("页面"),
      label: t("概览"),
      icon: navOverviewIcon,
      keywords: "首页 仪表盘 统计 用量 费用 缓存 趋势 overview dashboard home",
      run: go("/"),
    },
    {
      id: "page-calls",
      group: t("页面"),
      label: t("调用"),
      icon: navCallsIcon,
      keywords: "调用记录 日志 请求 历史 耗时 缓存 calls logs history",
      run: go("/calls"),
    },
    {
      id: "page-pricing",
      group: t("页面"),
      label: t("计价"),
      icon: navPricingIcon,
      keywords: "计价 定价 价格 费用 用量 同步 币种 人民币 美元 汇率 峰谷 models.dev pricing cost currency",
      run: go("/pricing"),
    },
    {
      id: "page-harness",
      group: t("页面"),
      label: t("接入"),
      icon: navHarnessIcon,
      keywords: "接管 客户端 网关 harness cursor codex claude",
      run: go("/harness/cursor"),
    },
    {
      id: "page-models",
      group: t("页面"),
      label: t("模型库"),
      icon: navModelsIcon,
      keywords: "模型 添加 导入 密钥 测试 模型管理 models library",
      run: go("/models"),
    },
    {
      id: "page-mcp",
      group: t("页面"),
      label: "MCP",
      icon: navMcpIcon,
      keywords: "mcp model context protocol 服务器 工具 stdio http sse 同步",
      run: go("/mcp"),
    },
    {
      id: "page-skills",
      group: t("页面"),
      label: "Skills",
      icon: navSkillsIcon,
      keywords: "skills 技能 skill 仓库 符号链接 目录联接 同步",
      run: go("/skills"),
    },
    {
      id: "page-plugins",
      group: t("页面"),
      label: t("插件配置"),
      icon: navPluginsIcon,
      keywords: "插件 扩展 插件市场 oauth plugins extensions",
      run: go("/plugins"),
    },
    {
      id: "page-settings",
      group: t("页面"),
      label: t("系统设置"),
      icon: navSettingsIcon,
      keywords: "设置 偏好 配置 settings preferences",
      run: go("/settings"),
    },
    {
      id: "page-tutorial",
      group: t("页面"),
      label: t("使用教程"),
      icon: navTutorialIcon,
      keywords: "教程 帮助 文档 常见问题 faq tutorial help",
      run: go("/tutorial"),
    },
  ];

  // 「页面」与「接入模块」各自连续排列，避免渲染时分组标题被拆散。
  const clients: PaletteCommand[] = [
    ...harnessClients.map((client) => ({
      id: `page-harness-${client.id}`,
      group: t("接入模块"),
      label: client.label,
      icon: client.icon,
      keywords: `${client.id} harness 接管 客户端`,
      run: go(client.path),
    })),
    ...settingsDestinations("tab").concat(settingsDestinations("commit")).map((dest) => ({
      id: `dest-${dest.label}`,
      group: t("接入模块"),
      label: dest.label,
      hint: "Grok Build",
      icon: navHarnessIcon,
      keywords: dest.keywords,
      searchOnly: true,
      run: go(dest.path),
    })),
  ];

  // 索引计价页面的子页签直达项，以及设置分类下的所有具体设置项。
  const pricingSubPages: PaletteCommand[] = [
    {
      id: "pricing-rules",
      group: t("计价"),
      label: t("模型定价"),
      hint: t("计价"),
      icon: navPricingIcon,
      keywords: "价格 定价 费用 币种 人民币 美元 汇率 高峰 低谷 models.dev token pricing cost currency цена тариф стоимость валюта",
      searchOnly: true,
      run: go("/pricing?tab=pricing"),
    },
    {
      id: "pricing-sources",
      group: t("计价"),
      label: t("外部 Agent 用量同步"),
      hint: t("计价"),
      icon: navPricingIcon,
      keywords: "外部 agent 用量 同步 codex claude opencode antigravity zcode workbuddy gemini dsh sync session usage",
      searchOnly: true,
      run: go("/pricing?tab=sources"),
    },
  ];

  const settings: PaletteCommand[] = settingsSections(developerMode).flatMap((section) =>
    section.items.map((item) => ({
      id: `setting-${item.id}`,
      group: t("设置"),
      label: item.label,
      hint: section.label,
      icon: navSettingsIcon,
      keywords: `${section.label} ${item.keywords}`,
      searchOnly: true,
      run: go(`/settings?section=${section.id}`),
    })),
  );

  const actions: PaletteCommand[] = [
    {
      id: "action-refresh",
      group: t("动作"),
      label: t("刷新数据"),
      hint: t("重新读取模型、调用与状态"),
      icon: refreshIcon,
      keywords: "刷新 同步 重载 refresh reload",
      run: () => { void appStore.refresh(); close(); },
    },
    ...themeOptions
      .filter((option) => option.id !== theme)
      .map((option) => ({
        id: `theme-${option.id}`,
        group: t("动作"),
        label: t("切换到{name}", { name: themeName(option.id) }),
        icon: navSettingsIcon,
        keywords: `主题 皮肤 暗色 亮色 theme ${option.id}`,
        run: () => { appStore.selectTheme(option.id); close(); },
      })),
  ];

  const modelCommands: PaletteCommand[] = models.map((model) => {
    const label = model.display_name || model.model_id || model.model_hash;
    const idHint = model.model_id && model.model_id !== label ? model.model_id : undefined;
    const hostHint = urlHost(model.base_url);
    return {
      id: `model-${model.model_hash}`,
      group: t("模型"),
      label,
      hint: [idHint, hostHint].filter(Boolean).join(" · ") || undefined,
      icon: navModelsIcon,
      keywords: `${model.model_id ?? ""} ${model.base_url ?? ""} ${model.type ?? ""}`,
      searchOnly: true,
      run: go("/models"),
    };
  });

  const pluginCommands: PaletteCommand[] = plugins.flatMap((plugin) => {
    const pluginLabel = plugin.name || plugin.id;
    const entry: PaletteCommand = {
      id: `plugin-${plugin.id}`,
      group: t("插件"),
      label: pluginLabel,
      hint: plugin.name && plugin.name !== plugin.id ? plugin.id : undefined,
      icon: navPluginsIcon,
      keywords: `${plugin.id} ${plugin.author ?? ""} ${plugin.providers.map((p) => p.displayName).join(" ")}`,
      searchOnly: true,
      run: go("/plugins"),
    };
    const pluginModels: PaletteCommand[] = plugin.providers.flatMap((provider) =>
      provider.configured
        ? provider.models
            .filter((pm) => pm.enabled)
            .map((pm) => {
              const label = pm.displayName || pm.modelId;
              return {
                id: `plugin-model-${pm.id}`,
                group: t("模型"),
                label,
                hint: pm.modelId !== label ? `${pm.modelId} · ${pluginLabel}` : pluginLabel,
                icon: navPluginsIcon,
                keywords: `${pm.modelId} ${pluginLabel} ${provider.displayName}`,
                searchOnly: true,
                run: go("/plugins"),
              };
            })
        : [],
    );
    return [entry, ...pluginModels];
  });

  const callCommands: PaletteCommand[] = calls.map((call) => ({
    id: `call-${call.call_id}`,
    group: t("调用"),
    label: call.display_name || call.model_id || call.call_id,
    hint: `${new Date(call.created_at_ms).toLocaleString(locale)} · ${callStatusLabel(call.status)}`,
    icon: call.status === "completed" ? activityIcon : eyeIcon,
    keywords: `${call.call_id} ${call.conversation_id ?? ""} ${call.model_id ?? ""}`,
    searchOnly: true,
    // 和调用表、首页最近调用共用 store 的错误通道：服务不可达时这条命令原来会静默
    // 什么都不做（裸 api 的 rejection 没人接），现在至少会弹出一条提示。
    run: () => { void appStore.openCallDetails(call.call_id); close(); },
  }));

  return [...pages, ...clients, ...pricingSubPages, ...settings, ...actions, ...pluginCommands, ...modelCommands, ...callCommands];
}

function themeName(id: string) {
  if (id === "midnight") return t("午夜靛蓝");
  if (id === "default-dark") return t("默认暗色");
  return t("默认亮色");
}
