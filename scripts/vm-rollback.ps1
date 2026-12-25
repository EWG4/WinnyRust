<#
.SYNOPSIS
    Safety and rollback script for testing rs-shell inside a Windows 11 VM.

.DESCRIPTION
    Standalone: needs nothing but Windows PowerShell 5.1. Keep a copy on the VM desktop AND in C:\.

    -Action Status   (default) Read-only report. Changes nothing.
    -Action Backup   Saves the shell-related registry values to a JSON file, as a record.
    -Action Restore  Puts the stock Windows 11 values back, stops rs-shell, starts explorer.exe.

    Restore writes known stock values. It does not replay the backup, so it works
    even if the backup is missing or was taken after something was already changed.

    What Restore changes, and only if it differs from stock:
      HKU\<user>\...\Winlogon\Shell                     deleted
      HKU\<user>\...\Policies\System\Shell              deleted if it names rs-shell (needs admin)
      HKLM\...\Winlogon\Shell                           explorer.exe                 (needs admin)
      HKLM\...\IniFileMapping\system.ini\boot\Shell     SYS:...\Winlogon             (needs admin)

.PARAMETER Sid
    User whose shell is repaired. Defaults to the user signed in at the console, so it is
    still right when you elevate with a different administrator account.

.PARAMETER NoLaunch
    Restore only: do not start explorer.exe afterwards.

.PARAMETER TestRoot
    Development only: a registry path under HKCU:\Software\ used instead of the real
    locations. Process and explorer.exe handling is skipped.

.EXAMPLE
    powershell -NoProfile -ExecutionPolicy Bypass -File C:\vm-rollback.ps1 -Action Restore

.EXAMPLE
    powershell -NoProfile -ExecutionPolicy Bypass -File C:\vm-rollback.ps1 -Action Restore -WhatIf

.NOTES
    Exit codes: 0 = done / stock, 1 = failed, 2 = something still differs from stock.
#>
[CmdletBinding(SupportsShouldProcess = $true)]
param(
    [ValidateSet('Status', 'Backup', 'Restore')]
    [string]$Action = 'Status',

    [ValidatePattern('^S-1-[0-9-]+$')]
    [string]$Sid,

    [switch]$NoLaunch,

    [ValidatePattern('^HKCU:\\Software\\[^\\]+')]
    [string]$TestRoot
)

Set-StrictMode -Version 2.0
$ErrorActionPreference = 'Stop'

$StockShell = 'explorer.exe'
$StockMapping = 'SYS:Microsoft\Windows NT\CurrentVersion\Winlogon'
# The supervisor goes first so that it cannot respawn the others.
$RsProcesses = 'rs-shell-boot', 'rs-bar', 'rs-desktop', 'rs-launcher'

function Test-IsAdmin {
    $id = [Security.Principal.WindowsIdentity]::GetCurrent()
    ([Security.Principal.WindowsPrincipal]$id).IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)
}

function Resolve-TargetSid {
    if ($Sid) { return $Sid }
    # Read-only lookup. Without this, -WhatIf prints noise while the CIM module loads.
    $WhatIfPreference = $false
    try {
        $name = (Get-CimInstance Win32_ComputerSystem).UserName
        if ($name) {
            return ([Security.Principal.NTAccount]$name).Translate([Security.Principal.SecurityIdentifier]).Value
        }
    } catch {
        Write-Warning "Could not resolve the console user: $($_.Exception.Message)"
    }
    $me = [Security.Principal.WindowsIdentity]::GetCurrent()
    Write-Warning "Using the account running this script: $($me.Name)"
    $me.User.Value
}

function Read-RegValue([string]$Path) {
    # Returns $null when the key or the value does not exist.
    if (-not (Test-Path -LiteralPath $Path)) { return $null }
    $key = Get-Item -LiteralPath $Path
    if ($key.GetValueNames() -notcontains 'Shell') { return $null }
    [string]$key.GetValue('Shell', $null, 'DoNotExpandEnvironmentNames')
}

function Test-IsStock($Entry, $Value) {
    switch ($Entry.Rule) {
        'Absent'     { return $null -eq $Value }
        'NotRsShell' { return ($null -eq $Value) -or ($Value -notmatch 'rs-shell') }
        'Equals'     { return $Value -eq $Entry.Stock }
    }
}

function Get-Entries([string]$UserRoot, [string]$MachineRoot) {
    $winlogon = 'Microsoft\Windows NT\CurrentVersion\Winlogon'
    @(
        @{ Name = 'User Winlogon Shell'; Path = "$UserRoot\Software\$winlogon"; Rule = 'Absent'; Stock = $null }
        @{ Name = 'User policy Shell'; Path = "$UserRoot\Software\Microsoft\Windows\CurrentVersion\Policies\System"; Rule = 'NotRsShell'; Stock = $null }
        @{ Name = 'Machine Winlogon Shell'; Path = "$MachineRoot\SOFTWARE\$winlogon"; Rule = 'Equals'; Stock = $StockShell }
        @{ Name = 'IniFileMapping boot Shell'; Path = "$MachineRoot\SOFTWARE\Microsoft\Windows NT\CurrentVersion\IniFileMapping\system.ini\boot"; Rule = 'Equals'; Stock = $StockMapping }
    )
}

function Show-Status($Entries) {
    $different = 0
    foreach ($e in $Entries) {
        $value = Read-RegValue $e.Path
        $stock = Test-IsStock $e $value
        if (-not $stock) { $different++ }
        $shown = if ($null -eq $value) { '(not set)' } else { $value }
        $mark = if ($stock) { 'stock  ' } else { 'CHANGED' }
        Write-Host ("  [{0}] {1,-26} {2}" -f $mark, $e.Name, $shown)
    }
    $different
}

function Save-Backup($Entries, [string]$TargetSid) {
    $dir = Join-Path $PSScriptRoot 'rs-shell-backup'
    $file = Join-Path $dir ('shell-{0}.json' -f (Get-Date -Format 'yyyyMMdd-HHmmss-fff'))
    if (-not $PSCmdlet.ShouldProcess($file, 'Write backup')) { return }
    if (-not (Test-Path -LiteralPath $dir)) { New-Item -ItemType Directory -Path $dir | Out-Null }
    $values = foreach ($e in $Entries) {
        [pscustomobject]@{ Name = $e.Name; Path = $e.Path; Shell = (Read-RegValue $e.Path) }
    }
    [pscustomobject]@{
        Taken = (Get-Date).ToString('o'); Sid = $TargetSid
        Build = [Environment]::OSVersion.Version.ToString(); Values = @($values)
    } | ConvertTo-Json -Depth 4 | Set-Content -LiteralPath $file -Encoding UTF8
    Write-Host "Backup written: $file"
}

function Restore-Registry($Entries) {
    foreach ($e in $Entries) {
        $value = Read-RegValue $e.Path
        if (Test-IsStock $e $value) { continue }
        try {
            if ($null -eq $e.Stock) {
                if ($PSCmdlet.ShouldProcess("$($e.Path)\Shell", "Delete value '$value'")) {
                    Remove-ItemProperty -LiteralPath $e.Path -Name 'Shell'
                    Write-Host "  Removed $($e.Name) (was: $value)"
                }
            } elseif ($PSCmdlet.ShouldProcess("$($e.Path)\Shell", "Set to '$($e.Stock)' (was '$value')")) {
                if (-not (Test-Path -LiteralPath $e.Path)) { New-Item -Path $e.Path -Force | Out-Null }
                New-ItemProperty -LiteralPath $e.Path -Name 'Shell' -Value $e.Stock -PropertyType String -Force | Out-Null
                Write-Host "  Reset $($e.Name) to $($e.Stock) (was: $value)"
            }
        } catch {
            # Keep going: one entry that needs admin must not block the others.
            Write-Warning "$($e.Name): $($_.Exception.Message)"
        }
    }
}

function Stop-RsShell {
    $session = (Get-Process -Id $PID).SessionId
    foreach ($name in $RsProcesses) {
        foreach ($p in @(Get-Process -Name $name -ErrorAction SilentlyContinue | Where-Object { $_.SessionId -eq $session })) {
            if (-not $PSCmdlet.ShouldProcess("$name (pid $($p.Id))", 'Stop process')) { continue }
            try {
                Stop-Process -Id $p.Id -Force -Confirm:$false
                Write-Host "  Stopped $name (pid $($p.Id))"
            } catch {
                # Usually already gone: stopping the supervisor closes its job object.
                if (Get-Process -Id $p.Id -ErrorAction SilentlyContinue) { Write-Warning "${name}: $($_.Exception.Message)" }
            }
        }
    }
}

function Test-ExplorerIsShell {
    if (-not ('RsRollback.Native' -as [type])) {
        Add-Type -Namespace RsRollback -Name Native -MemberDefinition @'
[DllImport("user32.dll")] public static extern IntPtr GetShellWindow();
[DllImport("user32.dll")] public static extern uint GetWindowThreadProcessId(IntPtr hWnd, out uint pid);
'@
    }
    $hwnd = [RsRollback.Native]::GetShellWindow()
    if ($hwnd -eq [IntPtr]::Zero) { return $false }
    [uint32]$owner = 0
    [void][RsRollback.Native]::GetWindowThreadProcessId($hwnd, [ref]$owner)
    $p = Get-Process -Id $owner -ErrorAction SilentlyContinue
    ($null -ne $p) -and ($p.ProcessName -eq 'explorer')
}

function Start-Explorer {
    if (Test-ExplorerIsShell) { Write-Host 'explorer.exe is already the running shell.'; return }
    if (Test-IsAdmin) {
        # A shell started from here would inherit the administrator token.
        Write-Host 'Registry is repaired. Now sign out and back in (Ctrl+Alt+Del > Sign out),'
        Write-Host 'or run explorer.exe from Task Manager WITHOUT the administrator checkbox.'
        return
    }
    if ($PSCmdlet.ShouldProcess('explorer.exe', 'Start')) {
        Start-Process -FilePath (Join-Path $env:windir 'explorer.exe')
        Write-Host 'Started explorer.exe.'
    }
}

try {
    if ($TestRoot) {
        $targetSid = 'TEST'
        $userRoot = "$TestRoot\User"
        $machineRoot = "$TestRoot\Machine"
    } else {
        $targetSid = Resolve-TargetSid
        $userRoot = "Registry::HKEY_USERS\$targetSid"
        $machineRoot = 'Registry::HKEY_LOCAL_MACHINE'
        if (-not (Test-Path -LiteralPath $userRoot)) {
            throw "The registry hive for $targetSid is not loaded. Sign in as that user, or use the offline steps in docs\phase-0.md."
        }
    }
    $entries = Get-Entries $userRoot $machineRoot

    Write-Host "Target user: $targetSid   Administrator: $(Test-IsAdmin)"
    $different = Show-Status $entries

    switch ($Action) {
        'Backup' { Save-Backup $entries $targetSid }
        'Restore' {
            Write-Host 'Restoring...'
            # Registry first: if anything later fails, the next sign-in is already safe.
            Restore-Registry $entries
            if (-not $TestRoot) { Stop-RsShell }
            Write-Host 'After restore:'
            $different = Show-Status $entries
            if (-not $TestRoot -and -not $NoLaunch) { Start-Explorer }
        }
    }

    if ($different -gt 0) {
        if ($Action -eq 'Restore' -and -not $WhatIfPreference -and -not (Test-IsAdmin)) {
            Write-Warning "$different value(s) still differ from stock. Run Restore again as administrator."
        }
        exit 2
    }
    exit 0
} catch {
    Write-Host "FAILED: $($_.Exception.Message)" -ForegroundColor Red
    exit 1
}
