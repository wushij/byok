import type { McpConnectivityReason, McpConnectivityResult } from "../../shared/api";

/** 简洁耗时格式：毫秒或秒，适合放入矩阵窄胶囊。 */
export function formatConnectivityLatency(ms: number): string {
  if (!Number.isFinite(ms) || ms < 0) return "—";
  if (ms < 1000) return `${Math.round(ms)}ms`;
  return `${(ms / 1000).toFixed(1)}s`;
}

/** 将后端结构化错误码映射为清晰、不含凭据的中文提示与排查建议。 */
export function describeConnectivityReason(
  reason?: McpConnectivityReason,
  httpStatus?: number,
): string {
  switch (reason) {
    case "command_not_found":
      return t("未找到命令，请确认已安装对应程序或检查 PATH");
    case "process_exited":
      return t("服务进程启动后提前退出，请检查命令参数或依赖是否完整");
    case "timeout":
      return t("握手超时（30s），服务冷启动过慢或网络不可达");
    case "invalid_spec":
      return t("连接配置格式无效，请检查必填字段与请求头格式");
    case "invalid_url":
      return t("远程地址无效，仅支持合法的 http / https URL");
    case "dns_or_connect":
      return t("无法连接到远程地址，请检查主机名、端口或系统代理");
    case "tls_error":
      return t("TLS 证书或安全握手失败，请检查代理与证书配置");
    case "cross_origin_blocked":
      return t("已拦截跨源消息端点，避免请求头与凭据泄露");
    case "unauthorized":
      return httpStatus
        ? t("服务端可达（HTTP {status}），需要客户端登录或配置认证头", { status: httpStatus })
        : t("服务端可达，需要客户端登录或配置认证头");
    case "forbidden":
      return httpStatus
        ? t("服务端可达（HTTP {status}），当前凭据无权访问", { status: httpStatus })
        : t("服务端可达，当前凭据无权访问");
    case "http_error":
      return httpStatus
        ? t("远程服务返回异常状态（HTTP {status}）", { status: httpStatus })
        : t("远程服务返回异常 HTTP 状态");
    case "protocol_error":
      return t("未收到合法的 MCP initialize 握手响应，请核对传输类型");
    case "cancelled":
      return t("已取消检测");
    default:
      return t("连接失败，请检查配置后重试");
  }
}

/** 生成用于 Tooltip / 弹窗提示的单条完整结果说明。 */
export function formatConnectivityDetail(result: {
  status: McpConnectivityResult["status"];
  latency_ms: number;
  server_name?: string;
  server_version?: string;
  reason_code?: McpConnectivityReason;
  http_status?: number;
}): string {
  if (result.status === "connected") {
    const serverLabel = [result.server_name, result.server_version].filter(Boolean).join(" ");
    const latency = formatConnectivityLatency(result.latency_ms);
    return serverLabel
      ? t("已连通 · {latency} · {server}", { latency, server: serverLabel })
      : t("已连通 · {latency}", { latency });
  }
  if (result.status === "auth_required") {
    return describeConnectivityReason(result.reason_code ?? "unauthorized", result.http_status);
  }
  if (result.status === "cancelled") {
    return t("已取消检测");
  }
  return describeConnectivityReason(result.reason_code, result.http_status);
}
