/**
 * 已关闭面向原仓库的启动静默更新检查。
 *
 * 保留导出以维持顶栏状态区调用边界稳定；`useAvailableUpdate` 恒返回 null。
 */
export function useAvailableUpdate(): { version: string } | null {
  return null;
}

export async function checkForUpdatesAtStartup() {
  return;
}
