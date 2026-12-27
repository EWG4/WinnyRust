<#
.SYNOPSIS
    Collects what an installation needs in dist\rs-shell, and makes the ZIP file and the single
    WinnyRust-Setup.exe from it. Run cargo build --release first.
.EXAMPLE
    powershell -NoProfile -ExecutionPolicy Bypass -File scripts\package.ps1
#>
Set-StrictMode -Version 2.0
$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
$target = Join-Path $root 'dist\rs-shell'
New-Item -ItemType Directory -Force -Path $target | Out-Null
foreach ($name in 'rs-shell-boot', 'rs-bar', 'rs-desktop', 'rs-launcher', 'rs-files', 'rs-tasks', 'rs-settings', 'rs-apps', 'rs-orbit') {
    Copy-Item -LiteralPath (Join-Path $root "target\release\$name.exe") -Destination $target -Force
}
# A window with a few choices. In this folder it installs what is next to it.
Copy-Item -LiteralPath (Join-Path $root 'target\release\rs-setup.exe') -Destination (Join-Path $target 'install.exe') -Force
Copy-Item -LiteralPath (Join-Path $PSScriptRoot 'vm-rollback.ps1') -Destination $target -Force
Copy-Item -LiteralPath (Join-Path $root 'crates\rs-ipc\config.template.toml') -Destination (Join-Path $target 'config.toml') -Force
Copy-Item -LiteralPath (Join-Path $root 'LICENSE') -Destination (Join-Path $target 'LICENSE.txt') -Force
# The maps of the planets need their sources next to them.
Copy-Item -LiteralPath (Join-Path $root 'crates\rs-orbit\assets\SOURCES.md') -Destination (Join-Path $target 'SOURCES-OF-PICTURES.txt') -Force
Get-ChildItem -LiteralPath $target | Format-Table Name, Length, LastWriteTime

$zip = Join-Path $root 'dist\rs-shell-x64.zip'
$names = 'rs-shell-boot.exe', 'rs-bar.exe', 'rs-desktop.exe', 'rs-launcher.exe', 'rs-files.exe', 'rs-tasks.exe', 'rs-settings.exe', 'rs-apps.exe', 'rs-orbit.exe', 'install.exe', 'vm-rollback.ps1', 'config.toml', 'LICENSE.txt', 'SOURCES-OF-PICTURES.txt'
Compress-Archive -LiteralPath ($names | ForEach-Object { Join-Path $target $_ }) -DestinationPath $zip -Force

# One file: the window, behind it the ZIP file, its length and a mark. See crates\rs-setup\src\package.rs.
$setup = Join-Path $root 'dist\WinnyRust-Setup.exe'
$out = [IO.File]::Create($setup)
try {
    foreach ($part in (Join-Path $target 'install.exe'), $zip) {
        $in = [IO.File]::OpenRead($part)
        try { $in.CopyTo($out) } finally { $in.Dispose() }
    }
    $length = [BitConverter]::GetBytes([uint64](Get-Item -LiteralPath $zip).Length)
    $out.Write($length, 0, 8)
    $out.Write([Text.Encoding]::ASCII.GetBytes('WINNYRS1'), 0, 8)
} finally { $out.Dispose() }
Get-Item -LiteralPath $zip, $setup | Format-Table Name, Length
