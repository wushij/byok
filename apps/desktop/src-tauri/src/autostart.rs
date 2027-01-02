//! 跨平台开机自启统一收敛层（参考 cc-switch 独立模块设计并加固 Windows 注册表读写）。
//!
//! 解决 `tauri-plugin-autostart 2.5.1`（底层 `auto-launch 0.5.0`）在 Windows 上的三处缺陷：
//! 1. 写入 `HKCU\...\Run` 时未给可执行路径加双引号，安装路径含空格时会被截断；
//! 2. `is_enabled()` 仅判断键名存在，不核对路径是否指向当前可执行文件；
//! 3. `disable()` 在键已被系统/清理工具删除时直接报错，而非幂等成功。
//!
//! Windows 侧直接复用 `windows-sys` 宽字符注册表 API；macOS 与 Linux 继续委托给
//! `tauri-plugin-autostart`。前端仅通过 `read_autostart` / `set_autostart` 两个窄命令访问，
//! 不再直接授予前端 `autostart:default` 权限。

use tauri::AppHandle;

/// 随系统自启拉起进程时附加的参数，用于区分开机静默启动与用户手动双击。
pub(crate) const AUTOSTART_ARG: &str = "--autostart";

/// 剥离 Windows 扩展路径前缀（`\\?\` / `\\?\UNC\`，不区分大小写），便于比较与写入干净的启动命令。
#[cfg(any(windows, test))]
fn strip_windows_verbatim_prefix(path: &str) -> String {
    if path
        .get(..8)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case(r"\\?\UNC\"))
    {
        format!(r"\\{}", &path[8..])
    } else if let Some(rest) = path.strip_prefix(r"\\?\") {
        rest.to_string()
    } else {
        path.to_string()
    }
}

/// 展开 `REG_EXPAND_SZ` 中的 `%VAR%` 环境变量（未知变量原样保留）。
#[cfg(any(windows, test))]
fn expand_windows_env_vars(value: &str) -> String {
    expand_windows_env_vars_with(value, |name| std::env::var(name).ok())
}

#[cfg(any(windows, test))]
fn expand_windows_env_vars_with(value: &str, lookup: impl Fn(&str) -> Option<String>) -> String {
    let mut out = String::with_capacity(value.len());
    let mut rest = value;
    while let Some(start) = rest.find('%') {
        out.push_str(&rest[..start]);
        let after_start = &rest[start + 1..];
        if let Some(end) = after_start.find('%') {
            let var_name = &after_start[..end];
            if !var_name.is_empty() {
                if let Some(val) = lookup(var_name) {
                    out.push_str(&val);
                } else {
                    out.push('%');
                    out.push_str(var_name);
                    out.push('%');
                }
            } else {
                out.push_str("%%");
            }
            rest = &after_start[end + 1..];
        } else {
            out.push('%');
            rest = after_start;
        }
    }
    out.push_str(rest);
    out
}

/// 生成规范的 Windows `Run` 启动命令，始终用双引号包裹可执行路径，防止空格截断。
#[cfg(any(windows, test))]
pub(crate) fn format_windows_run_command(exe_path: &str, arg: &str) -> String {
    let trimmed = exe_path.trim();
    let unquoted = trimmed
        .strip_prefix('"')
        .and_then(|rest| rest.strip_suffix('"'))
        .unwrap_or(trimmed);
    let clean = strip_windows_verbatim_prefix(unquoted.trim());
    if arg.is_empty() {
        format!("\"{clean}\"")
    } else {
        format!("\"{clean}\" {arg}")
    }
}

/// 从 Windows `Run` 注册表值中解析出可执行文件路径（兼容旧版无引号及含空格路径）。
#[cfg(any(windows, test))]
pub(crate) fn parse_windows_run_exe(command: &str) -> Option<String> {
    let trimmed = command.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Some(rest) = trimmed.strip_prefix('"') {
        let end = rest.find('"')?;
        let path = rest[..end].trim();
        return (!path.is_empty()).then(|| path.to_string());
    }
    // 兼容历史 auto-launch 0.5.0 写入的无引号路径（含 `C:\Program Files\...\.exe --autostart`）。
    let lower = trimmed.to_ascii_lowercase();
    let mut offset = 0;
    while let Some(pos) = lower[offset..].find(".exe") {
        let end = offset + pos + 4;
        let boundary_ok = trimmed[end..]
            .chars()
            .next()
            .is_none_or(char::is_whitespace);
        if boundary_ok {
            let path = trimmed[..end].trim();
            return (!path.is_empty()).then(|| path.to_string());
        }
        offset = end;
    }
    trimmed
        .split_whitespace()
        .next()
        .map(std::string::ToString::to_string)
}

/// 将 Windows 路径规整为可比较形态（剥除 `\\?\`、统一分隔符、小写化）。
#[cfg(any(windows, test))]
fn normalize_windows_path(path: &str) -> String {
    strip_windows_verbatim_prefix(path.trim())
        .replace('/', "\\")
        .to_lowercase()
}

/// 按 Windows 任务管理器 `StartupApproved\Run` 二进制格式判断是否允许自启。
///
/// 启用状态首字节最低位为 `0`（常见 `0x02` / `0x06`）且末 8 字节全 `0`；
/// 禁用状态首字节最低位为 `1`（常见 `0x03` / `0x07`）或末 8 字节写入了禁用时间戳。
#[cfg(any(windows, test))]
pub(crate) fn is_windows_task_manager_approved(bytes: &[u8]) -> Option<bool> {
    // Windows StartupApproved\Run 固定为 12 字节（4 字节标志 + 8 字节 FILETIME）。
    // 少于 12 字节视为截断/损坏，不误判为已禁用。
    if bytes.len() < 12 {
        return None;
    }
    let enabled_flag = bytes[0] & 1 == 0;
    let no_disable_timestamp = bytes.iter().rev().take(8).all(|&b| b == 0);
    Some(enabled_flag && no_disable_timestamp)
}

/// 判断 Windows 当前自启状态是否对“本程序”生效且未被任务管理器禁用。
#[cfg(any(windows, test))]
pub(crate) fn windows_autostart_enabled(
    existing_command: Option<&str>,
    approved_bytes: Option<&[u8]>,
    current_exe: &str,
) -> bool {
    let Some(raw) = existing_command else {
        return false;
    };
    let Some(exe) = parse_windows_run_exe(raw) else {
        return false;
    };
    if normalize_windows_path(&exe) != normalize_windows_path(current_exe) {
        return false;
    }
    approved_bytes
        .and_then(is_windows_task_manager_approved)
        .unwrap_or(true)
}

#[cfg(any(windows, test))]
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum WindowsReconcileAction {
    /// 未配置自启且无历史批准记录，保持现状。
    Noop,
    /// `Run` 键缺失，但 `StartupApproved\Run` 留有历史标记（可能被清理工具移除）；不擅自写回。
    WarnMissingWithApproval,
    /// 用户已在任务管理器/系统设置中禁用，尊重系统决定，不覆盖。
    RespectSystemDisabled,
    /// `Run` 键当前指向另一处仍存在的安装副本（例如正式版），当前便携版/临时实例不得劫持。
    RespectOtherInstall { existing: String },
    /// 键值已规范且指向当前可执行文件。
    UpToDate,
    /// `Run` 键已存在但格式缺少引号、参数不规范，或旧路径文件已不存在，需要校准。
    Repair { previous: String, desired: String },
}

/// 根据注册表现状决定启动时是否校准；**绝不**在键已删除、系统已禁用或指向另一处仍存在的安装副本时擅自强写。
#[cfg(any(windows, test))]
pub(crate) fn plan_windows_reconcile(
    existing_command: Option<&str>,
    approved_bytes: Option<&[u8]>,
    current_exe: &str,
    arg: &str,
    existing_exe_exists: bool,
) -> WindowsReconcileAction {
    let Some(raw) = existing_command else {
        return if approved_bytes.is_some() {
            WindowsReconcileAction::WarnMissingWithApproval
        } else {
            WindowsReconcileAction::Noop
        };
    };
    if approved_bytes.and_then(is_windows_task_manager_approved) == Some(false) {
        return WindowsReconcileAction::RespectSystemDisabled;
    }
    let desired = format_windows_run_command(current_exe, arg);
    if raw == desired {
        return WindowsReconcileAction::UpToDate;
    }
    let points_to_current = parse_windows_run_exe(raw)
        .is_some_and(|exe| normalize_windows_path(&exe) == normalize_windows_path(current_exe));
    if !points_to_current && existing_exe_exists {
        return WindowsReconcileAction::RespectOtherInstall {
            existing: raw.to_string(),
        };
    }
    WindowsReconcileAction::Repair {
        previous: raw.to_string(),
        desired,
    }
}

/// 注册自启插件（Windows 走本模块直写注册表，非 Windows 沿用 `tauri-plugin-autostart`）。
pub(crate) fn init_plugin(app: &AppHandle) -> tauri::Result<()> {
    #[cfg(not(windows))]
    {
        app.plugin(tauri_plugin_autostart::init(
            tauri_plugin_autostart::MacosLauncher::LaunchAgent,
            Some(vec![AUTOSTART_ARG]),
        ))?;
    }
    #[cfg(windows)]
    let _ = app;
    Ok(())
}

/// 启动时执行一次自启诊断与安全校准（仅修正已存在且未被系统禁用的陈旧/无引号项）。
pub(crate) fn reconcile_on_startup(
    app: &AppHandle,
    started_by_autostart: bool,
    silent_start: bool,
) {
    #[cfg(windows)]
    {
        let value_name = app.package_info().name.clone();
        match windows_impl::reconcile(&value_name, started_by_autostart, silent_start) {
            Ok(()) => {}
            Err(error) => {
                tracing::warn!(%error, value_name, "failed to reconcile Windows autostart entry");
            }
        }
    }
    #[cfg(not(windows))]
    {
        let enabled = is_enabled(app).unwrap_or(false);
        tracing::info!(
            enabled,
            started_by_autostart,
            silent_start,
            "autostart state checked at startup"
        );
    }
}

/// 读取当前自启状态。
pub(crate) fn is_enabled(app: &AppHandle) -> std::result::Result<bool, String> {
    #[cfg(windows)]
    {
        windows_impl::is_enabled(&app.package_info().name)
    }
    #[cfg(not(windows))]
    {
        use tauri_plugin_autostart::ManagerExt;
        app.autolaunch()
            .is_enabled()
            .map_err(|error| error.to_string())
    }
}

/// 幂等开启或关闭开机自启。
pub(crate) fn set_enabled(app: &AppHandle, enabled: bool) -> std::result::Result<(), String> {
    #[cfg(windows)]
    {
        windows_impl::set_enabled(&app.package_info().name, enabled)
    }
    #[cfg(not(windows))]
    {
        use tauri_plugin_autostart::ManagerExt;
        let manager = app.autolaunch();
        let result = if enabled {
            manager.enable()
        } else {
            manager.disable()
        };
        match result {
            Ok(()) => Ok(()),
            // 非 Windows 平台关闭已不存在的自启条目同样按幂等处理。
            Err(_) if !enabled && matches!(manager.is_enabled(), Ok(false)) => Ok(()),
            Err(error) => Err(error.to_string()),
        }
    }
}

#[cfg(windows)]
mod windows_impl {
    use std::{ffi::OsStr, os::windows::ffi::OsStrExt, ptr};

    use windows_sys::Win32::{
        Foundation::{ERROR_FILE_NOT_FOUND, ERROR_MORE_DATA, ERROR_SUCCESS},
        System::Registry::{
            RegCloseKey, RegCreateKeyExW, RegDeleteValueW, RegOpenKeyExW, RegQueryValueExW,
            RegSetValueExW, HKEY, HKEY_CURRENT_USER, KEY_READ, KEY_SET_VALUE, REG_BINARY,
            REG_EXPAND_SZ, REG_OPTION_NON_VOLATILE, REG_SZ, REG_VALUE_TYPE,
        },
    };

    use super::{
        format_windows_run_command, plan_windows_reconcile, windows_autostart_enabled,
        WindowsReconcileAction, AUTOSTART_ARG,
    };

    const RUN_REG_PATH: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
    const STARTUP_APPROVED_REG_PATH: &str =
        r"Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\Run";
    const STARTUP_APPROVED_ENABLED: [u8; 12] = [
        0x02, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    ];

    struct RegKeyGuard(HKEY);

    impl Drop for RegKeyGuard {
        fn drop(&mut self) {
            if !self.0.is_null() {
                // SAFETY: 句柄由 RegOpenKeyExW / RegCreateKeyExW 成功返回且仅在此处关闭一次。
                unsafe {
                    RegCloseKey(self.0);
                }
            }
        }
    }

    fn to_wide(value: &str) -> Vec<u16> {
        OsStr::new(value)
            .encode_wide()
            .chain(std::iter::once(0))
            .collect()
    }

    fn open_hkcu_read(subkey: &str) -> std::result::Result<Option<RegKeyGuard>, String> {
        let wide_subkey = to_wide(subkey);
        let mut handle: HKEY = ptr::null_mut();
        // SAFETY: 传入有效 NUL 结尾宽字符串与可写句柄指针。
        let status = unsafe {
            RegOpenKeyExW(
                HKEY_CURRENT_USER,
                wide_subkey.as_ptr(),
                0,
                KEY_READ,
                &mut handle,
            )
        };
        if status == ERROR_FILE_NOT_FOUND {
            return Ok(None);
        }
        if status != ERROR_SUCCESS {
            return Err(format!(
                "open HKCU\\{subkey} for read failed (code {status})"
            ));
        }
        Ok(Some(RegKeyGuard(handle)))
    }

    fn open_hkcu_write(
        subkey: &str,
        create: bool,
    ) -> std::result::Result<Option<RegKeyGuard>, String> {
        let wide_subkey = to_wide(subkey);
        let mut handle: HKEY = ptr::null_mut();
        // SAFETY: 传入有效 NUL 结尾宽字符串与可写句柄指针。
        let status = unsafe {
            if create {
                RegCreateKeyExW(
                    HKEY_CURRENT_USER,
                    wide_subkey.as_ptr(),
                    0,
                    ptr::null(),
                    REG_OPTION_NON_VOLATILE,
                    KEY_SET_VALUE,
                    ptr::null(),
                    &mut handle,
                    ptr::null_mut(),
                )
            } else {
                RegOpenKeyExW(
                    HKEY_CURRENT_USER,
                    wide_subkey.as_ptr(),
                    0,
                    KEY_SET_VALUE,
                    &mut handle,
                )
            }
        };
        if !create && status == ERROR_FILE_NOT_FOUND {
            return Ok(None);
        }
        if status != ERROR_SUCCESS {
            return Err(format!(
                "open HKCU\\{subkey} for write failed (code {status})"
            ));
        }
        Ok(Some(RegKeyGuard(handle)))
    }

    fn read_raw_value(
        subkey: &str,
        name: &str,
    ) -> std::result::Result<Option<(REG_VALUE_TYPE, Vec<u8>)>, String> {
        let Some(key) = open_hkcu_read(subkey)? else {
            return Ok(None);
        };
        let wide_name = to_wide(name);
        let mut value_type: REG_VALUE_TYPE = 0;
        let mut size: u32 = 0;
        // 最多重试 3 次，应对两次调用之间注册表值被并发改长。
        for _ in 0..3 {
            // SAFETY: 首次传入空数据缓冲以查询所需字节数。
            let status = unsafe {
                RegQueryValueExW(
                    key.0,
                    wide_name.as_ptr(),
                    ptr::null(),
                    &mut value_type,
                    ptr::null_mut(),
                    &mut size,
                )
            };
            if status == ERROR_FILE_NOT_FOUND {
                return Ok(None);
            }
            if status != ERROR_SUCCESS {
                return Err(format!(
                    "query HKCU\\{subkey}\\{name} size failed (code {status})"
                ));
            }
            let mut buffer = vec![0u8; size as usize];
            // SAFETY: buffer 容量精确等于查询返回的 size 字节。
            let status = unsafe {
                RegQueryValueExW(
                    key.0,
                    wide_name.as_ptr(),
                    ptr::null(),
                    &mut value_type,
                    buffer.as_mut_ptr(),
                    &mut size,
                )
            };
            if status == ERROR_MORE_DATA {
                continue;
            }
            if status == ERROR_FILE_NOT_FOUND {
                return Ok(None);
            }
            if status != ERROR_SUCCESS {
                return Err(format!(
                    "read HKCU\\{subkey}\\{name} value failed (code {status})"
                ));
            }
            buffer.truncate(size as usize);
            return Ok(Some((value_type, buffer)));
        }
        Err(format!(
            "read HKCU\\{subkey}\\{name} kept changing during query"
        ))
    }

    fn read_run_value(name: &str) -> std::result::Result<Option<String>, String> {
        let Some((value_type, bytes)) = read_raw_value(RUN_REG_PATH, name)? else {
            return Ok(None);
        };
        if value_type != REG_SZ && value_type != REG_EXPAND_SZ {
            return Err(format!(
                "HKCU\\{RUN_REG_PATH}\\{name} has unexpected registry type {value_type}"
            ));
        }
        let mut units: Vec<u16> = bytes
            .as_chunks::<2>()
            .0
            .iter()
            .map(|&pair| u16::from_le_bytes(pair))
            .collect();
        while units.last() == Some(&0) {
            units.pop();
        }
        let decoded = String::from_utf16_lossy(&units);
        if value_type == REG_EXPAND_SZ {
            Ok(Some(super::expand_windows_env_vars(&decoded)))
        } else {
            Ok(Some(decoded))
        }
    }

    fn read_approved_value(name: &str) -> Option<Vec<u8>> {
        match read_raw_value(STARTUP_APPROVED_REG_PATH, name) {
            Ok(Some((_, bytes))) => Some(bytes),
            Ok(None) => None,
            Err(error) => {
                tracing::warn!(%error, name, "failed to read StartupApproved entry");
                None
            }
        }
    }

    fn write_run_value(name: &str, command: &str) -> std::result::Result<(), String> {
        let key = open_hkcu_write(RUN_REG_PATH, true)?
            .ok_or_else(|| format!("HKCU\\{RUN_REG_PATH} could not be created"))?;
        let wide_name = to_wide(name);
        let wide_value = to_wide(command);
        let byte_len = u32::try_from(wide_value.len() * std::mem::size_of::<u16>())
            .map_err(|_| "autostart command exceeds registry size limit".to_string())?;
        // SAFETY: wide_name 与 wide_value 均为有效 NUL 结尾 UTF-16，byte_len 含终止符。
        let status = unsafe {
            RegSetValueExW(
                key.0,
                wide_name.as_ptr(),
                0,
                REG_SZ,
                wide_value.as_ptr().cast::<u8>(),
                byte_len,
            )
        };
        if status != ERROR_SUCCESS {
            return Err(format!(
                "write HKCU\\{RUN_REG_PATH}\\{name} failed (code {status})"
            ));
        }
        Ok(())
    }

    fn write_approved_enabled(name: &str) -> std::result::Result<(), String> {
        let Some(key) = open_hkcu_write(STARTUP_APPROVED_REG_PATH, false)? else {
            return Ok(());
        };
        let wide_name = to_wide(name);
        // SAFETY: STARTUP_APPROVED_ENABLED 为固定 12 字节只读切片。
        let status = unsafe {
            RegSetValueExW(
                key.0,
                wide_name.as_ptr(),
                0,
                REG_BINARY,
                STARTUP_APPROVED_ENABLED.as_ptr(),
                STARTUP_APPROVED_ENABLED.len() as u32,
            )
        };
        if status != ERROR_SUCCESS {
            return Err(format!(
                "write HKCU\\{STARTUP_APPROVED_REG_PATH}\\{name} failed (code {status})"
            ));
        }
        Ok(())
    }

    fn delete_value_idempotent(subkey: &str, name: &str) -> std::result::Result<(), String> {
        let Some(key) = open_hkcu_write(subkey, false)? else {
            return Ok(());
        };
        let wide_name = to_wide(name);
        // SAFETY: 传入有效句柄与 NUL 结尾宽字符串。
        let status = unsafe { RegDeleteValueW(key.0, wide_name.as_ptr()) };
        if status == ERROR_FILE_NOT_FOUND || status == ERROR_SUCCESS {
            return Ok(());
        }
        Err(format!(
            "delete HKCU\\{subkey}\\{name} failed (code {status})"
        ))
    }

    fn current_exe_string() -> std::result::Result<String, String> {
        let exe = std::env::current_exe().map_err(|error| error.to_string())?;
        Ok(exe.display().to_string())
    }

    pub(super) fn is_enabled(value_name: &str) -> std::result::Result<bool, String> {
        let existing = read_run_value(value_name)?;
        let approved = read_approved_value(value_name);
        let current_exe = current_exe_string()?;
        Ok(windows_autostart_enabled(
            existing.as_deref(),
            approved.as_deref(),
            &current_exe,
        ))
    }

    pub(super) fn set_enabled(value_name: &str, enabled: bool) -> std::result::Result<(), String> {
        if enabled {
            let current_exe = current_exe_string()?;
            let command = format_windows_run_command(&current_exe, AUTOSTART_ARG);
            write_run_value(value_name, &command)?;
            if let Err(error) = write_approved_enabled(value_name) {
                // StartupApproved 不可写不应回滚主 Run 项，仅记录诊断日志。
                tracing::warn!(%error, value_name, "failed to update StartupApproved approval flag");
            }
            tracing::info!(value_name, command, "Windows autostart enabled");
            Ok(())
        } else {
            delete_value_idempotent(RUN_REG_PATH, value_name)?;
            if let Err(error) = delete_value_idempotent(STARTUP_APPROVED_REG_PATH, value_name) {
                tracing::warn!(%error, value_name, "failed to clean StartupApproved flag");
            }
            tracing::info!(value_name, "Windows autostart disabled");
            Ok(())
        }
    }

    pub(super) fn reconcile(
        value_name: &str,
        started_by_autostart: bool,
        silent_start: bool,
    ) -> std::result::Result<(), String> {
        let existing = read_run_value(value_name)?;
        let approved = read_approved_value(value_name);
        let current_exe = current_exe_string()?;
        // 开发构建绝不写回或劫持正式版的开机自启注册表项。
        if cfg!(debug_assertions) {
            tracing::info!(
                value_name,
                has_entry = existing.is_some(),
                started_by_autostart,
                silent_start,
                "skipping Windows autostart reconciliation in debug build"
            );
            return Ok(());
        }
        let existing_exe_exists = existing
            .as_deref()
            .and_then(super::parse_windows_run_exe)
            .is_some_and(|exe| std::path::Path::new(&exe).is_file());
        let action = plan_windows_reconcile(
            existing.as_deref(),
            approved.as_deref(),
            &current_exe,
            AUTOSTART_ARG,
            existing_exe_exists,
        );
        match action {
            WindowsReconcileAction::Noop => {
                if silent_start {
                    tracing::warn!(
                        value_name,
                        started_by_autostart,
                        silent_start,
                        "silent_start is enabled in settings, but HKCU Run autostart entry is missing"
                    );
                } else {
                    tracing::info!(
                        value_name,
                        started_by_autostart,
                        silent_start,
                        "Windows autostart entry is not configured"
                    );
                }
            }
            WindowsReconcileAction::WarnMissingWithApproval => {
                tracing::warn!(
                    value_name,
                    started_by_autostart,
                    silent_start,
                    "HKCU Run autostart entry is missing while StartupApproved still exists; leaving registry untouched"
                );
            }
            WindowsReconcileAction::RespectSystemDisabled => {
                tracing::info!(
                    value_name,
                    started_by_autostart,
                    silent_start,
                    "Windows autostart entry is disabled by StartupApproved; respecting system setting"
                );
            }
            WindowsReconcileAction::RespectOtherInstall { existing } => {
                tracing::info!(
                    value_name,
                    existing,
                    current_exe,
                    started_by_autostart,
                    silent_start,
                    "Windows autostart points to another existing executable; leaving registry untouched"
                );
            }
            WindowsReconcileAction::UpToDate => {
                tracing::info!(
                    value_name,
                    started_by_autostart,
                    silent_start,
                    "Windows autostart entry verified up to date"
                );
            }
            WindowsReconcileAction::Repair { previous, desired } => {
                write_run_value(value_name, &desired)?;
                tracing::info!(
                    value_name,
                    previous,
                    desired,
                    started_by_autostart,
                    silent_start,
                    "repaired stale or unquoted Windows autostart entry"
                );
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn format_windows_run_command_always_quotes_and_strips_verbatim_prefix() {
        assert_eq!(
            format_windows_run_command(r"C:\Program Files\BYOK\byok-desktop.exe", AUTOSTART_ARG),
            r#""C:\Program Files\BYOK\byok-desktop.exe" --autostart"#
        );
        assert_eq!(
            format_windows_run_command(r"\\?\D:\Soft\byok\byok-desktop.exe", AUTOSTART_ARG),
            r#""D:\Soft\byok\byok-desktop.exe" --autostart"#
        );
        assert_eq!(
            format_windows_run_command(r#""C:\Users\Zhang San\byok-desktop.exe""#, AUTOSTART_ARG),
            r#""C:\Users\Zhang San\byok-desktop.exe" --autostart"#
        );
        assert_eq!(
            format_windows_run_command(r"\\?\UNC\server\share\byok-desktop.exe", AUTOSTART_ARG),
            r#""\\server\share\byok-desktop.exe" --autostart"#
        );
        assert_eq!(
            format_windows_run_command(r"\\?\Unc\server\share\byok-desktop.exe", AUTOSTART_ARG),
            r#""\\server\share\byok-desktop.exe" --autostart"#
        );
    }

    #[test]
    fn expand_windows_env_vars_replaces_known_and_keeps_unknown() {
        let expanded = expand_windows_env_vars_with(
            r"%LOCALAPPDATA%\BYOK\%MISSING%\byok-desktop.exe --autostart",
            |name| match name {
                "LOCALAPPDATA" => Some(r"C:\Users\Demo\AppData\Local".to_string()),
                _ => None,
            },
        );
        assert_eq!(
            expanded,
            r"C:\Users\Demo\AppData\Local\BYOK\%MISSING%\byok-desktop.exe --autostart"
        );
    }

    #[test]
    fn parse_windows_run_exe_handles_quoted_and_legacy_unquoted_paths() {
        assert_eq!(
            parse_windows_run_exe(r#""C:\Program Files\BYOK\byok-desktop.exe" --autostart"#),
            Some(r"C:\Program Files\BYOK\byok-desktop.exe".to_string())
        );
        assert_eq!(
            parse_windows_run_exe(r"C:\Program Files\BYOK\byok-desktop.exe --autostart"),
            Some(r"C:\Program Files\BYOK\byok-desktop.exe".to_string())
        );
        assert_eq!(
            parse_windows_run_exe(r"D:\Soft\byok\byok-desktop.exe --autostart"),
            Some(r"D:\Soft\byok\byok-desktop.exe".to_string())
        );
        assert_eq!(
            parse_windows_run_exe(r"D:\Soft\my.exe.dir\byok-desktop.EXE --autostart"),
            Some(r"D:\Soft\my.exe.dir\byok-desktop.EXE".to_string())
        );
        assert_eq!(parse_windows_run_exe("   "), None);
    }

    #[test]
    fn task_manager_approval_distinguishes_enabled_and_disabled() {
        let enabled = [0x02, 0x00, 0x00, 0x00, 0, 0, 0, 0, 0, 0, 0, 0];
        let enabled_alt = [0x06, 0x00, 0x00, 0x00, 0, 0, 0, 0, 0, 0, 0, 0];
        let disabled = [0x03, 0x00, 0x00, 0x00, 0x10, 0x20, 0x30, 0x40, 0, 0, 0, 0];
        let disabled_flag_only = [0x03, 0x00, 0x00, 0x00, 0, 0, 0, 0, 0, 0, 0, 0];
        assert_eq!(is_windows_task_manager_approved(&enabled), Some(true));
        assert_eq!(is_windows_task_manager_approved(&enabled_alt), Some(true));
        assert_eq!(is_windows_task_manager_approved(&disabled), Some(false));
        assert_eq!(
            is_windows_task_manager_approved(&disabled_flag_only),
            Some(false)
        );
        assert_eq!(is_windows_task_manager_approved(&[0x02, 0x00]), None);
        assert_eq!(is_windows_task_manager_approved(&[0x02; 8]), None);
    }

    #[test]
    fn windows_autostart_enabled_requires_matching_exe_and_approval() {
        let approved = [0x02, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];
        let disabled = [0x03, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0];
        assert!(windows_autostart_enabled(
            Some(r"d:/soft/byok/byok-desktop.exe --autostart"),
            Some(&approved),
            r"\\?\D:\Soft\byok\byok-desktop.exe"
        ));
        assert!(!windows_autostart_enabled(
            Some(r#""D:\Old\byok-desktop.exe" --autostart"#),
            Some(&approved),
            r"D:\Soft\byok\byok-desktop.exe"
        ));
        assert!(!windows_autostart_enabled(
            Some(r#""D:\Soft\byok\byok-desktop.exe" --autostart"#),
            Some(&disabled),
            r"D:\Soft\byok\byok-desktop.exe"
        ));
        assert!(!windows_autostart_enabled(
            None,
            Some(&approved),
            r"D:\Soft\byok\byok-desktop.exe"
        ));
    }

    #[test]
    fn reconcile_plan_repairs_existing_but_never_overrides_missing_disabled_or_other_install() {
        let approved = [0x02, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];
        let disabled = [0x03, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0];
        let current = r"C:\Program Files\BYOK\byok-desktop.exe";

        assert_eq!(
            plan_windows_reconcile(None, None, current, AUTOSTART_ARG, false),
            WindowsReconcileAction::Noop
        );
        assert_eq!(
            plan_windows_reconcile(None, Some(&approved), current, AUTOSTART_ARG, false),
            WindowsReconcileAction::WarnMissingWithApproval
        );
        assert_eq!(
            plan_windows_reconcile(
                Some(r"D:\Old\byok-desktop.exe --autostart"),
                Some(&disabled),
                current,
                AUTOSTART_ARG,
                true
            ),
            WindowsReconcileAction::RespectSystemDisabled
        );
        assert_eq!(
            plan_windows_reconcile(
                Some(r#""D:\Soft\byok\byok-desktop.exe" --autostart"#),
                Some(&approved),
                current,
                AUTOSTART_ARG,
                true
            ),
            WindowsReconcileAction::RespectOtherInstall {
                existing: r#""D:\Soft\byok\byok-desktop.exe" --autostart"#.to_string(),
            }
        );
        assert_eq!(
            plan_windows_reconcile(
                Some(r#""C:\Program Files\BYOK\byok-desktop.exe" --autostart"#),
                Some(&approved),
                current,
                AUTOSTART_ARG,
                true
            ),
            WindowsReconcileAction::UpToDate
        );
        assert_eq!(
            plan_windows_reconcile(
                Some(r"C:\Program Files\BYOK\byok-desktop.exe --autostart"),
                Some(&approved),
                current,
                AUTOSTART_ARG,
                true
            ),
            WindowsReconcileAction::Repair {
                previous: r"C:\Program Files\BYOK\byok-desktop.exe --autostart".to_string(),
                desired: r#""C:\Program Files\BYOK\byok-desktop.exe" --autostart"#.to_string(),
            }
        );
        assert_eq!(
            plan_windows_reconcile(
                Some(r#""D:\Old\byok-desktop.exe" --autostart"#),
                Some(&approved),
                current,
                AUTOSTART_ARG,
                false
            ),
            WindowsReconcileAction::Repair {
                previous: r#""D:\Old\byok-desktop.exe" --autostart"#.to_string(),
                desired: r#""C:\Program Files\BYOK\byok-desktop.exe" --autostart"#.to_string(),
            }
        );
    }
}
