<#
  Downloads the helper programs Trace bundles into app\src-tauri\binaries:

    adb.exe + AdbWinApi.dll + AdbWinUsbApi.dll   Android SDK Platform-Tools (Google)
    idevice*.exe + their DLLs                     libimobiledevice (from MSYS2)
    smartctl.exe                                  smartmontools

  They are shipped unmodified as separate programs (see THIRD_PARTY_NOTICES.md).

  Usage:
    C:\msys64\usr\bin\pacman -S --noconfirm mingw-w64-ucrt-x86_64-libimobiledevice
    .\scripts\fetch-tools.ps1 -Msys2Root C:\msys64
#>
param(
  [string]$Msys2Root = "C:\msys64",
  [string]$SmartmontoolsVersion = "7.4"
)

$ErrorActionPreference = "Stop"
$ProgressPreference = "SilentlyContinue"
$root = Split-Path -Parent $PSScriptRoot
$out = Join-Path $root "app\src-tauri\binaries"
$tmp = Join-Path ([IO.Path]::GetTempPath()) ("trace-tools-" + [Guid]::NewGuid())
New-Item -ItemType Directory -Force -Path $out, $tmp | Out-Null

function Copy-Tool($path) {
  Copy-Item -Force $path $out
  Write-Host "  $(Split-Path -Leaf $path)"
}

# ---------------------------------------------------------------- adb
Write-Host "Android platform-tools"
$zip = Join-Path $tmp "platform-tools.zip"
Invoke-WebRequest "https://dl.google.com/android/repository/platform-tools-latest-windows.zip" -OutFile $zip
Expand-Archive $zip -DestinationPath $tmp -Force
foreach ($f in "adb.exe", "AdbWinApi.dll", "AdbWinUsbApi.dll") {
  Copy-Tool (Join-Path $tmp "platform-tools\$f")
}

# ---------------------------------------------------------------- MSYS2 tools
$pacman = Join-Path $Msys2Root "usr\bin\pacman.exe"
$ucrt = Join-Path $Msys2Root "ucrt64\bin"
if (-not (Test-Path $pacman)) { throw "MSYS2 not found at $Msys2Root (install it from https://www.msys2.org)" }
& $pacman -S --noconfirm --needed mingw-w64-ucrt-x86_64-libimobiledevice mingw-w64-ucrt-x86_64-ntldd | Out-Null
# smartmontools from MSYS2 when the package exists; otherwise the official installer below.
& $pacman -S --noconfirm --needed mingw-w64-ucrt-x86_64-smartmontools 2>$null | Out-Null

$exes = @("idevice_id.exe", "ideviceinfo.exe", "idevicepair.exe", "idevicebackup2.exe")
if (Test-Path (Join-Path $ucrt "smartctl.exe")) { $exes += "smartctl.exe" }

Write-Host "libimobiledevice and dependencies"
$ntldd = Join-Path $ucrt "ntldd.exe"
$dlls = New-Object System.Collections.Generic.HashSet[string]
foreach ($e in $exes) {
  $p = Join-Path $ucrt $e
  if (-not (Test-Path $p)) { throw "$e not found in $ucrt" }
  Copy-Tool $p
  # Every DLL the program loads from MSYS2's ucrt64 (Windows' own DLLs are skipped).
  foreach ($line in (& $ntldd -R $p)) {
    if ($line -match "=>\s+(.+?\.dll)\s+\(0x") {
      $dll = $Matches[1].Trim()
      if ($dll -like "*ucrt64*" -and (Test-Path $dll)) { [void]$dlls.Add($dll) }
    }
  }
}
foreach ($d in $dlls) { Copy-Tool $d }

# ---------------------------------------------------------------- smartctl
if (-not (Test-Path (Join-Path $out "smartctl.exe"))) {
  Write-Host "smartmontools $SmartmontoolsVersion (official installer)"
  $setup = Join-Path $tmp "smartmontools-setup.exe"
  Invoke-WebRequest "https://downloads.sourceforge.net/project/smartmontools/smartmontools/$SmartmontoolsVersion/smartmontools-$SmartmontoolsVersion-1.win32-setup.exe" -OutFile $setup -UserAgent "Wget"
  $seven = (Get-Command 7z -ErrorAction SilentlyContinue).Source
  if (-not $seven) { $seven = "C:\Program Files\7-Zip\7z.exe" }
  if (-not (Test-Path $seven)) { throw "7-Zip is needed to unpack the smartmontools installer" }
  & $seven x -y "-o$tmp\smart" $setup | Out-Null
  $all = Get-ChildItem -Recurse -Filter smartctl.exe (Join-Path $tmp "smart")
  $pick = ($all | Where-Object { $_.FullName -match "64" } | Select-Object -First 1)
  if (-not $pick) { $pick = $all | Select-Object -First 1 }
  if (-not $pick) { throw "smartctl.exe not found in the smartmontools installer" }
  Copy-Tool $pick.FullName
}

Remove-Item -Recurse -Force $tmp
Write-Host "Tools ready in $out"
