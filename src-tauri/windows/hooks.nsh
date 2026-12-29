!macro NSIS_HOOK_POSTINSTALL
  ; Automatically install bundled WHQL-signed VB-Audio Virtual Cable (7.1 capable)
  ; only if the Windows 10/11 64-bit driver is not already present.
  IfFileExists "$SYSDIR\drivers\vbaudio_cable64_win10.sys" vbcable_already_installed 0
    IfFileExists "$INSTDIR\resources\vbcable\VBCABLE_Setup_x64.exe" 0 vbcable_already_installed
      DetailPrint "Installing bundled VB-Audio Virtual Cable (7.1 audio driver)..."
      SetOutPath "$INSTDIR\resources\vbcable"
      ExecWait '"$INSTDIR\resources\vbcable\VBCABLE_Setup_x64.exe" -i -h' $0
      DetailPrint "VB-Audio Virtual Cable installer exited with code $0"
      SetOutPath "$INSTDIR"
  vbcable_already_installed:
!macroend
