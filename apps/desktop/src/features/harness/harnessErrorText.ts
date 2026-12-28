// 接入页把服务端错误翻成界面上的说法。
//
// 管理接口的报错是英文原句（服务端不知道界面语言），直接显示就是中文界面里的一行英文报错，
// 而且前面还挂着 `configuration error:` 这类实现细节。这里按已知原因给出用户能照着做的说法；
// 认不出的原因保留原句，但去掉前缀——前缀是实现细节，不是给用户看的信息。
//
// 表里的 match 是服务端原句里的稳定片段：改服务端文案时这里要跟着改，测试会盯住
// 这些片段仍然被翻译。

import { RequestTimeoutError } from "../../shared/api";

interface KnownReason {
  /** 服务端原句里的片段，按最长/最具体优先排列。 */
  match: string;
  text: (raw: string) => string;
}

const knownReasons: KnownReason[] = [
  // ---- 模型库 ----
  { match: "model tooltip cannot be empty", text: () => t("模型备注不能为空。") },
  { match: "model display name cannot be empty", text: () => t("模型显示名称不能为空。") },
  { match: "model API key cannot be empty", text: () => t("模型 API Key 不能为空。") },
  { match: "model id cannot be empty", text: () => t("模型名称不能为空。") },
  { match: "not UTF-8", text: () => t("文件不是 UTF-8 文本，无法安全改写。") },
  { match: "port must be non-zero", text: () => t("端口不能为 0。") },
  { match: "is already used by BYOK as the management service port", text: () => t("这个端口是本应用的管理服务端口。给网关换一个端口，或先改服务端口。") },
  { match: "is already used by BYOK as the Cursor proxy port", text: () => t("这个端口是本应用的 Grok Build 代理端口。给网关换一个端口，或先改代理端口。") },
  { match: "is already used by BYOK as the Codex gateway port", text: () => t("这个端口是本应用的 Codex 网关端口。给网关换一个端口，或先改 Codex 端口。") },
  { match: "is already in use by another program on this machine", text: () => t("这个端口已被本机其它程序占用。关掉它，或给网关换一个端口。") },
  { match: "cannot be listened on by this app", text: () => t("这个端口本应用绑不上（通常是权限或系统保留端口）。给网关换一个端口。") },
  // ---- Codex 网关 ----
  { match: "quit Codex before applying the local route, then reopen it", text: () => t("请先完全退出 Codex，再应用接管配置，完成后重新打开 Codex。") },
  { match: "quit Codex before restoring its configuration, then reopen it", text: () => t("请先完全退出 Codex，再撤销接管配置，完成后重新打开 Codex。") },
  { match: "sign in to ChatGPT before using Codex hybrid mode", text: () => t("使用 Codex 混合模式前，请先在 Codex 登录 ChatGPT。") },
  { match: "the stored ChatGPT credential is not a valid bearer token", text: () => t("本地保存的 ChatGPT 登录凭据无效，请在 Codex 重新登录。") },
  { match: "Codex UI cache check failed", text: () => t("检查 Codex 界面缓存失败。") },
  { match: "Codex UI cache repair failed", text: () => t("修复 Codex 界面缓存失败。") },
  { match: "enable the Codex gateway before applying configuration", text: () => t("先启用 Codex 网关，再应用配置。") },
  { match: "restore the applied Codex configuration before changing", text: () => t("先撤销接管，再修改 Codex 网关设置。") },
  { match: "Codex routing conflicts with external configuration", text: () => t("目标目录里已有其他 provider，本机网关接管不了它；保留原文件，不强制覆盖。") },
  { match: "Codex routing is constrained by administrator requirements", text: () => t("管理员 requirements 限制了 Codex 路由；本机网关无法覆盖。") },
  { match: "Codex requirements could not be read; refusing to apply", text: () => t("无法读取 Codex 管理员策略，已拒绝应用。") },
  { match: "restore the interrupted Codex configuration update before applying", text: () => t("先撤销上次未完成的 Codex 配置更新，再应用。") },
  { match: "Codex configuration still points at this gateway but its catalog or model changed", text: () => t("Codex 仍指向本机网关，但模型或目录已变化；撤销后可重新应用。") },
  { match: "Codex configuration restored, but the pending receipt could not be removed", text: () => t("Codex 配置已恢复，但待提交收据无法清理；删掉残留后重试撤销。") },
  { match: "Codex configuration restored, but the restore receipt could not be removed", text: () => t("Codex 配置已恢复，但最终收据无法清理；请重试撤销。") },
  { match: "configure the actual context window", text: () => t("模型没有填真实的上下文窗口。请在模型库里补齐后再应用。") },
  { match: "configure a context window between", text: () => t("模型没有填真实的上下文窗口。请在模型库里补齐后再保存。") },
  { match: "configure the model context window", text: () => t("默认模型没有填上下文窗口。请在模型库里补齐后再应用。") },
  { match: "select a default Codex model", text: () => t("先选择默认模型。") },
  { match: "unknown Codex model", text: () => t("选中的模型已不在模型库里，请重新选择。") },
  { match: "Codex has active requests", text: () => t("Codex 正在处理请求，等它空闲后再改配置。") },
  { match: "settings were saved, but the Codex model catalog could not be refreshed", text: () => t("设置已保存，但 Codex 模型目录没有刷新成功；客户端暂时仍会看到旧目录。请重试保存，或撤销接管后重新应用。") },
  { match: "Codex model selections must be non-empty and unique", text: () => t("可用模型不能为空，也不能重复。") },
  { match: "Codex port must be non-zero", text: () => t("端口不能为 0。") },
  { match: "Codex home must be an absolute path", text: () => t("配置目录要填绝对路径。") },
  // ---- Claude 网关 ----
  { match: "quit Claude Desktop completely, then undo the takeover or rotate the gateway token", text: () => t("请先完全退出 Claude Desktop，再撤销接管或轮换网关令牌。") },
  { match: "undo the Claude Desktop takeover before rotating the gateway token", text: () => t("先撤销 Claude Desktop 接管，再轮换网关令牌。") },
  { match: "quit Claude Desktop before applying the gateway profile", text: () => t("请先完全退出 Claude Desktop，再应用接管配置。") },
  { match: "quit Claude Desktop before restoring its native configuration", text: () => t("请先完全退出 Claude Desktop，再撤销接管配置。") },
  { match: "quit Claude Desktop before changing its configuration", text: () => t("请先完全退出 Claude Desktop，再修改它的配置。") },
  { match: "enable the Claude gateway before applying the takeover", text: () => t("先启用 Claude 网关，再应用接管。") },
  { match: "select a default Claude model before applying the takeover", text: () => t("先选择默认 Claude 模型，再应用接管。") },
  { match: "the default Claude model no longer exists", text: () => t("默认 Claude 模型已不存在，请在 Claude 设置中重新选择。") },
  { match: "the Claude gateway is not listening", text: () => t("Claude 网关未在监听，请先保存设置并检查端口后再应用接管。") },
  { match: "the Claude gateway is listening on port", text: () => t("Claude 网关监听端口与已保存设置不一致，请重新保存设置后再应用接管。") },
  { match: "select at least one model for Claude Desktop", text: () => t("请至少为 Claude Desktop 选择一个模型。") },
  { match: "Claude Desktop model hash must not be blank", text: () => t("Claude Desktop 模型标识不能为空。") },
  { match: "duplicate Claude Desktop model", text: () => t("Claude Desktop 所选模型存在重复。") },
  { match: "Claude port must be non-zero", text: () => t("端口不能为 0。") },
  { match: "select a default Claude model before enabling the gateway", text: () => t("先在网关里选择默认模型，再启用。") },
  { match: "Claude has active requests", text: () => t("Claude 正在处理请求，等它空闲后再改配置。") },
  { match: "unknown Claude", text: () => t("选中的模型已不在模型库里，请重新选择。") },
  { match: "model must not be blank", text: () => t("模型映射不能为空；留空时请选择「使用默认模型」。") },
  { match: "is already used by BYOK as the Claude gateway port", text: () => t("这个端口是本应用的 Claude 网关端口。给网关换一个端口，或先改 Claude 端口。") },
  // ---- 插件模型 ----
  { match: "is disabled; enable it in the plugin", text: () => t("这个插件模型已经停用。到插件页的「模型管理」里启用它，或改用别的模型。") },
];

/** 服务端错误前缀：`configuration error: …`、`io error: …` 等。 */
const errorPrefix = /^[a-z][a-z ]* error: /;

/**
 * 界面要显示给用户的错误说法。
 *
 * 认得出的原因给中文，认不出的原因保留服务端原句（去掉前缀），这样排查时仍能看到真实
 * 原因，而不是一律塌成"操作失败"。
 */
export function clientErrorText(cause: unknown): string {
  const raw = cause instanceof Error ? cause.message : String(cause ?? "");
  const text = raw.trim();
  if (!text) return t("操作失败");
  for (const reason of knownReasons) {
    if (text.includes(reason.match)) return reason.text(text);
  }
  return text.replace(errorPrefix, "");
}

/**
 * 写操作失败时的说法。
 *
 * 写超时和读超时不是一回事：读超时就是没读到，写超时是"服务端可能已经保存了，也可能没有"。
 * 报成普通的一句"管理请求超时"会让人以为没生效而重复提交（第二次可能被服务端以"已经存在"
 * 拒绝，甚至写出两份）。所以这一类失败必须说清"结果未知"，并指向刷新确认。
 */
export function writeFailureText(cause: unknown): string {
  if (cause instanceof RequestTimeoutError) {
    return t("这次写入还没有结果：服务端可能已经保存，也可能没有。先刷新确认，再决定要不要重试。");
  }
  return clientErrorText(cause);
}
