$ErrorActionPreference = 'SilentlyContinue'
# Configures VB-Audio CABLE Input (Render) & CABLE Output (Capture) endpoints in Windows CoreAudio
# MMDevices to 7.1 Surround (8ch, 48000 Hz, 16-bit PCM, dwChannelMask = 0x0000063F) and restarts
# Audiosrv so Windows immediately exposes 8 discrete channels without manual mmsys.cpl setup.

$fmt71 = [byte[]]@(
  0x41,0x00,0x00,0x00, 0x00,0x00,0x00,0x00,
  0xFE,0xFF, 0x08,0x00, 0x80,0xBB,0x00,0x00,
  0x00,0xB8,0x0B,0x00, 0x10,0x00, 0x10,0x00,
  0x16,0x00, 0x10,0x00, 0x3F,0x06,0x00,0x00,
  0x01,0x00,0x00,0x00, 0x00,0x00, 0x10,0x00,
  0x80,0x00, 0x00,0xAA, 0x00,0x38,0x9B,0x71
)

$roots = @(
  'HKLM:\SOFTWARE\Microsoft\Windows\CurrentVersion\MMDevices\Audio\Render',
  'HKLM:\SOFTWARE\Microsoft\Windows\CurrentVersion\MMDevices\Audio\Capture'
)

$updated = 0
foreach ($root in $roots) {
  if (-not (Test-Path $root)) { continue }
  Get-ChildItem $root | ForEach-Object {
    $propsPath = Join-Path $_.PSPath 'Properties'
    if (-not (Test-Path $propsPath)) { return }
    $props = Get-ItemProperty $propsPath
    $friendly = ''
    foreach ($p in $props.PSObject.Properties) {
      if ($p.Value -is [string] -and ($p.Value -match 'VB-Audio|CABLE Input|CABLE Output')) {
        $friendly = $p.Value
        break
      }
    }
    if ($friendly -ne '') {
      try {
        Set-ItemProperty -Path $propsPath -Name '{e4870e26-3cc5-4cd2-ba46-ca0a9a70ed04},0' -Value $fmt71 -Type Binary -ErrorAction Stop
        Set-ItemProperty -Path $propsPath -Name '{e4870e26-3cc5-4cd2-ba46-ca0a9a70ed04},3' -Value $fmt71 -Type Binary -ErrorAction SilentlyContinue
        Set-ItemProperty -Path $propsPath -Name '{1da5d803-d492-4edd-8c23-e0c0ffee7f0e},3' -Value 0x0000063F -Type DWord -ErrorAction SilentlyContinue
        Set-ItemProperty -Path $propsPath -Name '{1da5d803-d492-4edd-8c23-e0c0ffee7f0e},6' -Value 0x0000063F -Type DWord -ErrorAction SilentlyContinue
        $updated++
      } catch {
        try {
          $subKey = $propsPath -replace '^HKLM:\\', ''
          $regKey = [Microsoft.Win32.Registry]::LocalMachine.OpenSubKey(
            $subKey,
            [Microsoft.Win32.RegistryKeyPermissionCheck]::ReadWriteSubTree,
            [System.Security.AccessControl.RegistryRights]::TakeOwnership
          )
          if ($regKey) {
            $acl = $regKey.GetAccessControl()
            $admin = New-Object System.Security.Principal.NTAccount('BUILTIN\Administrators')
            $acl.SetOwner($admin)
            $regKey.SetAccessControl($acl)
            $regKey.Close()

            $regKey2 = [Microsoft.Win32.Registry]::LocalMachine.OpenSubKey(
              $subKey,
              [Microsoft.Win32.RegistryKeyPermissionCheck]::ReadWriteSubTree,
              [System.Security.AccessControl.RegistryRights]::ChangePermissions
            )
            $acl2 = $regKey2.GetAccessControl()
            $rule = New-Object System.Security.AccessControl.RegistryAccessRule($admin, 'FullControl', 'Allow')
            $acl2.SetAccessRule($rule)
            $regKey2.SetAccessControl($acl2)
            $regKey2.Close()

            Set-ItemProperty -Path $propsPath -Name '{e4870e26-3cc5-4cd2-ba46-ca0a9a70ed04},0' -Value $fmt71 -Type Binary
            Set-ItemProperty -Path $propsPath -Name '{1da5d803-d492-4edd-8c23-e0c0ffee7f0e},3' -Value 0x0000063F -Type DWord
            Set-ItemProperty -Path $propsPath -Name '{1da5d803-d492-4edd-8c23-e0c0ffee7f0e},6' -Value 0x0000063F -Type DWord
            $updated++
          }
        } catch {}
      }
    }
  }
}

if ($updated -gt 0) {
  Restart-Service -Name 'Audiosrv' -Force -ErrorAction SilentlyContinue
  Start-Sleep -Milliseconds 900
}
