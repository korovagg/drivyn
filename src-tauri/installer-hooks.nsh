; Installer hooks for Drivyn.
; The UI runs non-elevated, so the logs folder next to the executable must be writable by Users.
; S-1-5-32-545 is BUILTIN\Users (locale-independent SID); downloads and driver backups stay
; writable only by administrators (the elevated helper).

!macro NSIS_HOOK_PREINSTALL
!macroend

!macro NSIS_HOOK_POSTINSTALL
  CreateDirectory "$INSTDIR\logs"
  nsExec::ExecToLog 'icacls "$INSTDIR\logs" /grant *S-1-5-32-545:(OI)(CI)M /T /C'
!macroend

!macro NSIS_HOOK_PREUPGRADE
!macroend

!macro NSIS_HOOK_POSTUPGRADE
  CreateDirectory "$INSTDIR\logs"
  nsExec::ExecToLog 'icacls "$INSTDIR\logs" /grant *S-1-5-32-545:(OI)(CI)M /T /C'
!macroend

!macro NSIS_HOOK_PREUNINSTALL
!macroend

!macro NSIS_HOOK_POSTUNINSTALL
!macroend
