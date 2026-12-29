; Installer hooks for Drivyn.
; The UI runs non-elevated, so the logs folder and the local update history next to the executable
; must be writable by Users. S-1-5-32-545 is BUILTIN\Users (locale-independent SID); downloads
; and driver backups stay writable only by administrators (the elevated helper).

!macro NSIS_HOOK_PREINSTALL
!macroend

!macro NSIS_HOOK_POSTINSTALL
  CreateDirectory "$INSTDIR\logs"
  nsExec::ExecToLog 'icacls "$INSTDIR\logs" /grant *S-1-5-32-545:(OI)(CI)M /T /C'
  IfFileExists "$INSTDIR\history.json" DrivynHistoryExistsInstall
    FileOpen $0 "$INSTDIR\history.json" w
    FileWrite $0 "[]"
    FileClose $0
DrivynHistoryExistsInstall:
  nsExec::ExecToLog 'icacls "$INSTDIR\history.json" /grant *S-1-5-32-545:M /C'
  IfFileExists "$INSTDIR\background.json" DrivynBackgroundExistsInstall
    FileOpen $0 "$INSTDIR\background.json" w
    FileWrite $0 "{}"
    FileClose $0
DrivynBackgroundExistsInstall:
  nsExec::ExecToLog 'icacls "$INSTDIR\background.json" /grant *S-1-5-32-545:M /C'
  IfFileExists "$INSTDIR\settings.json" DrivynSettingsExistsInstall
    FileOpen $0 "$INSTDIR\settings.json" w
    FileWrite $0 "{}"
    FileClose $0
DrivynSettingsExistsInstall:
  nsExec::ExecToLog 'icacls "$INSTDIR\settings.json" /grant *S-1-5-32-545:M /C'
  IfFileExists "$INSTDIR\notifications.json" DrivynNotificationsExistsInstall
    FileOpen $0 "$INSTDIR\notifications.json" w
    FileWrite $0 "{}"
    FileClose $0
DrivynNotificationsExistsInstall:
  nsExec::ExecToLog 'icacls "$INSTDIR\notifications.json" /grant *S-1-5-32-545:M /C'
!macroend

!macro NSIS_HOOK_PREUPGRADE
!macroend

!macro NSIS_HOOK_POSTUPGRADE
  CreateDirectory "$INSTDIR\logs"
  nsExec::ExecToLog 'icacls "$INSTDIR\logs" /grant *S-1-5-32-545:(OI)(CI)M /T /C'
  IfFileExists "$INSTDIR\history.json" DrivynHistoryExistsUpgrade
    FileOpen $0 "$INSTDIR\history.json" w
    FileWrite $0 "[]"
    FileClose $0
DrivynHistoryExistsUpgrade:
  nsExec::ExecToLog 'icacls "$INSTDIR\history.json" /grant *S-1-5-32-545:M /C'
  IfFileExists "$INSTDIR\background.json" DrivynBackgroundExistsUpgrade
    FileOpen $0 "$INSTDIR\background.json" w
    FileWrite $0 "{}"
    FileClose $0
DrivynBackgroundExistsUpgrade:
  nsExec::ExecToLog 'icacls "$INSTDIR\background.json" /grant *S-1-5-32-545:M /C'
  IfFileExists "$INSTDIR\settings.json" DrivynSettingsExistsUpgrade
    FileOpen $0 "$INSTDIR\settings.json" w
    FileWrite $0 "{}"
    FileClose $0
DrivynSettingsExistsUpgrade:
  nsExec::ExecToLog 'icacls "$INSTDIR\settings.json" /grant *S-1-5-32-545:M /C'
  IfFileExists "$INSTDIR\notifications.json" DrivynNotificationsExistsUpgrade
    FileOpen $0 "$INSTDIR\notifications.json" w
    FileWrite $0 "{}"
    FileClose $0
DrivynNotificationsExistsUpgrade:
  nsExec::ExecToLog 'icacls "$INSTDIR\notifications.json" /grant *S-1-5-32-545:M /C'
!macroend

!macro NSIS_HOOK_PREUNINSTALL
!macroend

!macro NSIS_HOOK_POSTUNINSTALL
  ; Remove the data Drivyn keeps next to the executable (logs, downloads, history and driver
  ; backups) and the WebView2 profile, so uninstall leaves no files behind.
  RMDir /r "$INSTDIR"
  SetShellVarContext current
  RMDir /r "$LOCALAPPDATA\win.korowin.drivyn"
!macroend
