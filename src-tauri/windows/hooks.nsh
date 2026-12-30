!macro NSIS_HOOK_POSTINSTALL
  ; 1. Automatically install bundled WHQL-signed VB-Audio Virtual Cable (7.1 capable)
  ;    only if the Windows 10/11 64-bit driver is not already present.
  IfFileExists "$SYSDIR\drivers\vbaudio_cable64_win10.sys" vbcable_already_installed 0
    IfFileExists "$INSTDIR\resources\vbcable\VBCABLE_Setup_x64.exe" 0 vbcable_already_installed
      DetailPrint "Installing bundled VB-Audio Virtual Cable (7.1 audio driver)..."
      SetOutPath "$INSTDIR\resources\vbcable"
      ExecWait '"$INSTDIR\resources\vbcable\VBCABLE_Setup_x64.exe" -i -h' $0
      DetailPrint "VB-Audio Virtual Cable installer exited with code $0"
      SetOutPath "$INSTDIR"
  vbcable_already_installed:

  ; 2. Automatically configure VB-Audio CABLE Input & CABLE Output endpoints to 7.1 Surround (8ch 48kHz, mask 0x63F)
  ;    via bundled PowerShell script so users do not need to manually open mmsys.cpl.
  IfFileExists "$INSTDIR\resources\vbcable\configure_71.ps1" 0 skip_vbcable_71_cfg
    DetailPrint "Configuring VB-Audio Virtual Cable for 7.1 Surround (8ch 48kHz)..."
    nsExec::ExecToLog 'powershell.exe -NoProfile -ExecutionPolicy Bypass -File "$INSTDIR\resources\vbcable\configure_71.ps1"'
  skip_vbcable_71_cfg:
!macroend
