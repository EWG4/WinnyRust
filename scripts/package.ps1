<#
.SYNOPSIS
    Collects what an installation needs in dist\rs-shell. Run cargo build --release first.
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
# The same program: under this name it installs what is next to it.
Copy-Item -LiteralPath (Join-Path $root 'target\release\rs-shell-boot.exe') -Destination (Join-Path $target 'install.exe') -Force
Copy-Item -LiteralPath (Join-Path $PSScriptRoot 'vm-rollback.ps1') -Destination $target -Force
Copy-Item -LiteralPath (Join-Path $root 'crates\rs-ipc\config.template.toml') -Destination (Join-Path $target 'config.toml') -Force
Copy-Item -LiteralPath (Join-Path $root 'LICENSE') -Destination (Join-Path $target 'LICENSE.txt') -Force
# The maps of the planets need their sources next to them.
Copy-Item -LiteralPath (Join-Path $root 'crates\rs-orbit\assets\SOURCES.md') -Destination (Join-Path $target 'SOURCES-OF-PICTURES.txt') -Force
Get-ChildItem -LiteralPath $target | Format-Table Name, Length, LastWriteTime
