import type { PaletteCommand } from "./commandPaletteCommands";

/** 非空查询时最多给几条。 */
export const QUERY_LIMIT = 30;

/**
 * 空查询时的默认列表：只展示主导航页面、接入模块与常用动作，
 * 过滤掉标记为 `searchOnly` 的设置子项、模型、插件和历史调用记录。
 */
export function emptyQueryMatches(commands: PaletteCommand[]): PaletteCommand[] {
  return commands.filter((command) => !command.searchOnly);
}

/**
 * 命中越靠前分越高，支持多词空格分词与顺序子序列命中（"cdx" 能命中 "Codex"）。
 * 返回 0 表示不命中。
 */
export function matchScore(command: PaletteCommand, query: string): number {
  const label = String(command.label ?? "").toLowerCase();
  const haystack = `${label} ${String(command.hint ?? "").toLowerCase()} ${String(command.keywords ?? "").toLowerCase()}`;
  if (label.startsWith(query)) return 100;
  if (label.includes(query)) return 80;
  if (haystack.includes(query)) return 60;

  const words = query.split(/\s+/).filter(Boolean);
  if (words.length > 1) {
    return words.every((word) => haystack.includes(word)) ? 55 : 0;
  }

  let position = 0;
  for (const character of query) {
    position = label.indexOf(character, position);
    if (position < 0) return 0;
    position += 1;
  }
  return 20;
}

/** 面板当前该显示哪些命令。 */
export function paletteMatches(commands: PaletteCommand[], query: string): PaletteCommand[] {
  const trimmed = query.trim().toLowerCase();
  if (!trimmed) return emptyQueryMatches(commands);
  return commands
    .map((command) => ({ command, score: matchScore(command, trimmed) }))
    .filter((entry) => entry.score > 0)
    .sort((left, right) => right.score - left.score)
    .slice(0, QUERY_LIMIT)
    .map((entry) => entry.command);
}
