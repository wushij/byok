; 仅在真正卸载完成（非在线更新/覆盖升级的 /UPDATE 模式）时清理当前用户的开机自启注册表项，
; 避免覆盖升级丢掉用户的开机自启设置，也避免卸载中止时提前误删自启项。
!macro NSIS_HOOK_POSTUNINSTALL
  ${If} $UpdateMode <> 1
    ClearErrors
    DeleteRegValue HKCU "Software\Microsoft\Windows\CurrentVersion\Run" "${PRODUCTNAME}"
    ClearErrors
    DeleteRegValue HKCU "Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\Run" "${PRODUCTNAME}"
    ClearErrors
  ${EndIf}
!macroend
