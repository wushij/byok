#!/usr/bin/env node
// 校验 apps/desktop/src/whats-new/<version>.json 的完整性与人工审核状态，
// 并可渲染供 GitHub Release 与 latest.json 使用的 Markdown 更新说明。

import fs from "node:fs";
import path from "node:path";
import { pathToFileURL } from "node:url";

const VALID_TYPES = new Set(["new", "improve", "fix"]);
const VALID_STATUSES = new Set(["draft", "approved"]);
const REQUIRED_LOCALES = ["zh-CN", "en-US", "ru-RU"];
const SEMVER_PATTERN = /^\d+\.\d+\.\d+(?:-[0-9A-Za-z-]+(?:\.[0-9A-Za-z-]+)*)?$/;
const SECTION_LABELS = [
  ["new", "新增"],
  ["improve", "优化"],
  ["fix", "修复"],
];

const DOWNLOAD_FOOTER =
  "从下方资源中下载 BYOK Windows 安装包（`x64-setup.exe`），下载后双击安装或覆盖升级即可（配置与数据会自动保留）；已安装开启自动更新的版本也可在「设置 → 关于与更新」内直接检查更新。";

function parseArgs(argv) {
  const args = {
    version: "",
    dir: path.resolve("apps/desktop/src/whats-new"),
    requireApproved: false,
    validateAll: false,
    renderReleaseNotes: false,
  };
  for (let i = 0; i < argv.length; i += 1) {
    const token = argv[i];
    if (token === "--version") {
      const value = argv[++i];
      if (!value || value.startsWith("-")) {
        throw new Error("--version 缺少版本号参数");
      }
      args.version = value;
    } else if (token === "--dir") {
      const value = argv[++i];
      if (!value || value.startsWith("-")) {
        throw new Error("--dir 缺少目录路径参数");
      }
      args.dir = path.resolve(value);
    } else if (token === "--require-approved") {
      args.requireApproved = true;
    } else if (token === "--validate-all") {
      args.validateAll = true;
    } else if (token === "--render-release-notes") {
      args.renderReleaseNotes = true;
    } else {
      throw new Error(`未知参数: ${token}`);
    }
  }
  return args;
}

export function validateWhatsNewEntry(entry, expectedVersion, { requireApproved = false } = {}) {
  const errors = [];
  if (!entry || typeof entry !== "object" || Array.isArray(entry)) {
    return [`${expectedVersion}.json: 根节点必须是 JSON 对象`];
  }
  if (entry.version !== expectedVersion) {
    errors.push(`${expectedVersion}.json: version 字段 (${entry.version}) 必须与文件名 (${expectedVersion}) 一致`);
  }
  if (!VALID_STATUSES.has(entry.status)) {
    errors.push(`${expectedVersion}.json: status 必须是 "draft" 或 "approved"，当前为 ${JSON.stringify(entry.status)}`);
  } else if (requireApproved && entry.status !== "approved") {
    errors.push(`${expectedVersion}.json: 当前状态为 "${entry.status}"，必须经用户审核同意并改为 "approved" 后才能发布`);
  }
  if (!Array.isArray(entry.items)) {
    errors.push(`${expectedVersion}.json: items 必须是数组`);
    return errors;
  }
  entry.items.forEach((item, index) => {
    const prefix = `${expectedVersion}.json#items[${index}]`;
    if (!item || typeof item !== "object" || Array.isArray(item)) {
      errors.push(`${prefix}: 条目必须是对象`);
      return;
    }
    if (!VALID_TYPES.has(item.type)) {
      errors.push(`${prefix}: type 必须是 new / improve / fix 之一，当前为 ${JSON.stringify(item.type)}`);
    }
    for (const locale of REQUIRED_LOCALES) {
      if (typeof item[locale] !== "string" || item[locale].trim().length === 0) {
        errors.push(`${prefix}: 缺少非空的 ${locale} 文案`);
      } else if (/[\r\n]/.test(item[locale])) {
        errors.push(`${prefix}: ${locale} 文案必须为单行，不允许包含换行符`);
      }
    }
  });
  return errors;
}

export function renderReleaseNotes(entry) {
  const lines = [];
  for (const [type, heading] of SECTION_LABELS) {
    const group = entry.items.filter((item) => item.type === type);
    if (group.length === 0) continue;
    lines.push(`### ${heading}`);
    for (const item of group) {
      lines.push(`- ${item["zh-CN"].trim()}`);
    }
    lines.push("");
  }
  if (lines.length === 0) {
    lines.push("### 维护更新");
    lines.push("- 本版本为构建、依赖或稳定性维护，无新增功能变更。");
    lines.push("");
  }
  lines.push("---");
  lines.push(DOWNLOAD_FOOTER);
  return lines.join("\n");
}

export function checkWhatsNewDirectory({ dir, version, requireApproved = false, validateAll = false }) {
  const errors = [];
  let targetEntry = null;
  if (validateAll) {
    if (!fs.existsSync(dir)) {
      return { ok: false, errors: [`更新日志目录不存在: ${dir}`], targetEntry: null };
    }
    const files = fs.readdirSync(dir).filter((name) => name.endsWith(".json")).sort();
    for (const name of files) {
      const fileVersion = name.slice(0, -5);
      const fullPath = path.join(dir, name);
      try {
        const parsed = JSON.parse(fs.readFileSync(fullPath, "utf8"));
        errors.push(...validateWhatsNewEntry(parsed, fileVersion, { requireApproved: false }));
      } catch (error) {
        errors.push(`${name}: JSON 解析失败 (${error.message})`);
      }
    }
  }
  if (version) {
    if (!SEMVER_PATTERN.test(version)) {
      return { ok: false, errors: [`非法版本号格式: ${version}`], targetEntry: null };
    }
    const targetPath = path.join(dir, `${version}.json`);
    if (!fs.existsSync(targetPath)) {
      errors.push(`缺少当前版本 ${version} 的更新日志草稿: ${targetPath}`);
    } else {
      try {
        targetEntry = JSON.parse(fs.readFileSync(targetPath, "utf8"));
        errors.push(...validateWhatsNewEntry(targetEntry, version, { requireApproved }));
      } catch (error) {
        errors.push(`${version}.json: JSON 解析失败 (${error.message})`);
      }
    }
  }
  return { ok: errors.length === 0, errors, targetEntry };
}

function readDesktopVersion() {
  const configPath = path.resolve("apps/desktop/src-tauri/tauri.conf.json");
  const config = JSON.parse(fs.readFileSync(configPath, "utf8"));
  if (typeof config.version !== "string" || !config.version.trim()) {
    throw new Error(`无法从 ${configPath} 读取桌面端版本号`);
  }
  return config.version.trim();
}

const isEntrypoint = process.argv[1] && import.meta.url === pathToFileURL(path.resolve(process.argv[1])).href;
if (isEntrypoint) {
  const args = parseArgs(process.argv.slice(2));
  const version = args.version || readDesktopVersion();
  const result = checkWhatsNewDirectory({
    dir: args.dir,
    version,
    requireApproved: args.requireApproved,
    validateAll: args.validateAll,
  });
  if (!result.ok) {
    for (const message of result.errors) {
      console.error(`ERROR: ${message}`);
    }
    process.exit(1);
  }
  if (args.renderReleaseNotes) {
    process.stdout.write(renderReleaseNotes(result.targetEntry));
  } else {
    console.log(`whats-new 校验通过: ${version} (status=${result.targetEntry.status})`);
  }
}
