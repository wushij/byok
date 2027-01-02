import type { Locale } from "../../i18n/runtime";

/**
 * 应用内更新日志数据源：每版一份 `src/whats-new/<version>.json`，构建时打进安装包，离线秒开。
 *
 * 审核规则：所有新写或改动的 JSON 默认 `"status": "draft"`，必须经用户审核同意后才改为
 * `"approved"`；发版流水线 `release.yml` 会拦截未通过审核的条目，并由同一份 JSON 生成
 * GitHub Release 正文与 `latest.json` 的 `notes`。
 */

export const WHATS_NEW_ITEM_TYPES = ["new", "improve", "fix"] as const;
export type WhatsNewItemType = (typeof WHATS_NEW_ITEM_TYPES)[number];

export type WhatsNewStatus = "draft" | "approved";

export interface WhatsNewItem {
  type: WhatsNewItemType;
  "zh-CN": string;
  "en-US": string;
  "ru-RU": string;
}

export interface WhatsNewEntry {
  version: string;
  status: WhatsNewStatus;
  /** 空数组表示纯维护/构建版本，不在近期更新列表中展示。 */
  items: WhatsNewItem[];
}

export type ParsedReleaseNotes =
  | { kind: "items"; items: Array<{ type: WhatsNewItemType; text: string }> }
  | { kind: "raw"; text: string };

const RELEASES_BASE_URL = "https://github.com/wushij/byok/releases";

const modules = import.meta.glob<WhatsNewEntry>("../../whats-new/*.json", {
  eager: true,
  import: "default",
});

/** 轻量 SemVer 比较（支持 `X.Y.Z` 与 `-beta.N` 预发布段），避免为此引入新依赖。 */
export function compareVersions(a: string, b: string): number {
  const parse = (raw: string) => {
    const clean = raw.trim().replace(/^v/i, "");
    const [core, prerelease] = clean.split("-", 2);
    const nums = core.split(".").map((part) => Number.parseInt(part, 10) || 0);
    return {
      major: nums[0] ?? 0,
      minor: nums[1] ?? 0,
      patch: nums[2] ?? 0,
      prerelease: prerelease ? prerelease.split(".") : null,
    };
  };
  const va = parse(a);
  const vb = parse(b);
  for (const key of ["major", "minor", "patch"] as const) {
    if (va[key] !== vb[key]) return va[key] - vb[key];
  }
  if (va.prerelease === vb.prerelease) return 0;
  if (!va.prerelease) return 1;
  if (!vb.prerelease) return -1;
  const max = Math.max(va.prerelease.length, vb.prerelease.length);
  for (let i = 0; i < max; i += 1) {
    const pa = va.prerelease[i];
    const pb = vb.prerelease[i];
    if (pa === undefined) return -1;
    if (pb === undefined) return 1;
    const na = /^\d+$/.test(pa) ? Number.parseInt(pa, 10) : null;
    const nb = /^\d+$/.test(pb) ? Number.parseInt(pb, 10) : null;
    if (na !== null && nb !== null && na !== nb) return na - nb;
    if (na !== null && nb === null) return -1;
    if (na === null && nb !== null) return 1;
    if (pa !== pb) return pa < pb ? -1 : 1;
  }
  return 0;
}

/** 所有版本更新日志，按版本号从新到旧排序。 */
export const WHATS_NEW_ENTRIES: WhatsNewEntry[] = Object.values(modules).sort(
  (a, b) => compareVersions(b.version, a.version),
);

/** 过滤出「不超过当前版本且有内容」的条目；加载中（null）返回空数组，网页预览（unknown）展示全部。 */
export function entriesUpTo(
  entries: WhatsNewEntry[],
  currentVersion: string | null | undefined,
): WhatsNewEntry[] {
  if (!currentVersion) {
    return [];
  }
  const nonEmpty = entries.filter((entry) => entry.items.length > 0);
  if (currentVersion === "unknown") {
    return nonEmpty;
  }
  return nonEmpty.filter((entry) => compareVersions(entry.version, currentVersion) <= 0);
}

/** 取指定语言的条目文本，缺失时回退简体中文。 */
export function resolveWhatsNewText(item: WhatsNewItem, locale: Locale): string {
  return item[locale]?.trim() || item["zh-CN"];
}

/** 构造 GitHub Releases 页面或指定版本的详情链接。 */
export function releaseTagUrl(version?: string): string {
  if (!version) return RELEASES_BASE_URL;
  return `${RELEASES_BASE_URL}/tag/byok-v${version.replace(/^v/i, "")}`;
}

/** 更新类型标签文案（须在渲染期调用以响应运行时语言切换）。 */
export function whatsNewTypeLabel(type: WhatsNewItemType): string {
  switch (type) {
    case "new":
      return t("新增");
    case "improve":
      return t("优化");
    case "fix":
      return t("修复");
  }
}

const HEADING_TYPE_MAP: Record<string, WhatsNewItemType> = {
  新增: "new",
  new: "new",
  features: "new",
  优化: "improve",
  改进: "improve",
  维护更新: "improve",
  maintenance: "improve",
  improvements: "improve",
  improve: "improve",
  修复: "fix",
  fixes: "fix",
  fix: "fix",
};

/**
 * 将远端 `latest.json.notes` 解析为结构化更新条目；遇到未知标题或旧版纯文本时原样降级展示。
 */
export function parseReleaseNotes(notes: string | undefined | null): ParsedReleaseNotes | null {
  const text = notes?.trim();
  if (!text) return null;
  const items: Array<{ type: WhatsNewItemType; text: string }> = [];
  let currentType: WhatsNewItemType | null = null;
  let sawUnknownHeading = false;
  for (const rawLine of text.split(/\r?\n/)) {
    const line = rawLine.trim();
    if (!line) continue;
    // 遇到分割线或下载说明尾注后停止条目解析。
    if (/^(?:---+|\*\*\*+)$/.test(line)) break;
    const headingMatch = /^#{2,4}\s+(.+)$/.exec(line);
    if (headingMatch) {
      const rawHeading = headingMatch[1].trim();
      const mapped = HEADING_TYPE_MAP[rawHeading] ?? HEADING_TYPE_MAP[rawHeading.toLowerCase()] ?? null;
      if (!mapped) {
        sawUnknownHeading = true;
        currentType = null;
        continue;
      }
      currentType = mapped;
      continue;
    }
    // 优先识别行内 `[新增]` / `[优化]` / `[修复]` 标签，避免被外层分组标题覆盖。
    const inlineTagMatch = /^[-*]?\s*\[(新增|优化|修复|New|Improve|Fix)\]\s*(.+)$/i.exec(line);
    if (inlineTagMatch) {
      const mapped = HEADING_TYPE_MAP[inlineTagMatch[1]] ?? HEADING_TYPE_MAP[inlineTagMatch[1].toLowerCase()];
      const content = inlineTagMatch[2].trim();
      if (mapped && content) items.push({ type: mapped, text: content });
      continue;
    }
    const bulletMatch = /^[-*]\s+(.+)$/.exec(line);
    if (bulletMatch && currentType) {
      const content = bulletMatch[1].trim();
      if (content) items.push({ type: currentType, text: content });
    }
  }
  if (!sawUnknownHeading && items.length > 0) {
    return { kind: "items", items };
  }
  return { kind: "raw", text };
}
