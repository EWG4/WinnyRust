<#
.SYNOPSIS
    Checks a release build of rs-shell beside explorer.exe. Changes nothing permanent.

.DESCRIPTION
    Runs, in order: resource use, bar crash and restart, fullscreen yield, panic hotkey.
    Takes about a minute. During that time a black window covers the primary screen for two
    seconds, and Ctrl+Alt+Shift+Backspace is pressed for you: do not type while it runs.

    -CrashLoop adds a test that kills the bar until the supervisor gives up. It ends with a
    message box from Windows, which is expected.

.EXAMPLE
    powershell -NoProfile -ExecutionPolicy Bypass -File scripts\verify-dry-run.ps1
#>
[CmdletBinding()]
param(
    # Defaults to target\release of this checkout.
    [string]$BinDir,
    [ValidateRange(5, 600)][int]$IdleSeconds = 20,
    [switch]$CrashLoop
)
Set-StrictMode -Version 2.0
$ErrorActionPreference = 'Stop'

if (-not $BinDir) { $BinDir = Join-Path $PSScriptRoot '..\target\release' }
$boot = Join-Path (Resolve-Path -LiteralPath $BinDir) 'rs-shell-boot.exe'
$names = 'rs-shell-boot', 'rs-bar', 'rs-launcher', 'rs-desktop'
$script:failed = 0

Add-Type -ReferencedAssemblies System.Windows.Forms, System.Drawing -TypeDefinition @'
using System;
using System.Collections.Generic;
using System.Runtime.InteropServices;
using System.Text;
public static class RsVerify {
    delegate bool EnumProc(IntPtr h, IntPtr l);
    [DllImport("user32.dll")] static extern bool EnumWindows(EnumProc p, IntPtr l);
    [DllImport("user32.dll", CharSet = CharSet.Unicode)] static extern int GetClassNameW(IntPtr h, StringBuilder s, int n);
    [DllImport("user32.dll")] static extern bool IsWindowVisible(IntPtr h);
    [DllImport("user32.dll")] static extern bool SystemParametersInfoW(uint a, uint b, out RECT r, uint c);
    [DllImport("user32.dll")] static extern void keybd_event(byte vk, byte scan, uint flags, UIntPtr extra);
    [DllImport("user32.dll")] static extern bool SetProcessDPIAware();
    [DllImport("kernel32.dll")] static extern bool QueryProcessCycleTime(IntPtr p, out ulong c);
    public struct RECT { public int L, T, R, B; }
    static RsVerify() { SetProcessDPIAware(); }
    public static int VisibleBars() {
        int n = 0;
        EnumWindows((h, l) => {
            var s = new StringBuilder(64); GetClassNameW(h, s, 64);
            if (s.ToString() == "rs-bar" && IsWindowVisible(h)) n++;
            return true;
        }, IntPtr.Zero);
        return n;
    }
    [DllImport("user32.dll")] static extern IntPtr GetForegroundWindow();
    [DllImport("user32.dll")] static extern bool GetWindowRect(IntPtr h, out RECT r);
    [DllImport("user32.dll")] static extern int GetSystemMetrics(int i);
    public static bool FullscreenInFront() {
        var h = GetForegroundWindow(); var s = new StringBuilder(64); GetClassNameW(h, s, 64);
        RECT r;
        return s.ToString() != "Progman" && s.ToString() != "WorkerW" && GetWindowRect(h, out r)
            && r.L <= 0 && r.T <= 0 && r.R >= GetSystemMetrics(0) && r.B >= GetSystemMetrics(1);
    }
    public static string WorkArea() {
        RECT r; SystemParametersInfoW(0x30, 0, out r, 0);
        return r.L + "," + r.T + "," + r.R + "," + r.B;
    }
    public static ulong Cycles(IntPtr p) { ulong c; QueryProcessCycleTime(p, out c); return c; }
    public static void PanicHotkey() {
        byte[] keys = { 0x11, 0x12, 0x10, 0x08 };
        foreach (var k in keys) keybd_event(k, 0, 0, UIntPtr.Zero);
        Array.Reverse(keys);
        foreach (var k in keys) keybd_event(k, 0, 2, UIntPtr.Zero);
    }
}
'@

function Wait-Until([scriptblock]$Condition, [int]$Milliseconds) {
    $watch = [Diagnostics.Stopwatch]::StartNew()
    while (-not (& $Condition)) {
        if ($watch.ElapsedMilliseconds -gt $Milliseconds) { return -1 }
        Start-Sleep -Milliseconds 10
    }
    $watch.ElapsedMilliseconds
}

function Report([string]$Name, [bool]$Ok, [string]$Detail) {
    if (-not $Ok) { $script:failed++ }
    Write-Host ('{0}  {1,-34} {2}' -f $(if ($Ok) { 'PASS' } else { 'FAIL' }), $Name, $Detail)
}

function Get-Rs { @(Get-Process -Name $names -ErrorAction SilentlyContinue) }

function Start-DryRun {
    Start-Process -FilePath $boot -ArgumentList '--dry-run'
    $ms = Wait-Until { [RsVerify]::VisibleBars() -gt 0 } 10000
    if ($ms -lt 0) { throw 'The bar did not appear. See %LOCALAPPDATA%\rs-shell\logs.' }
    $ms
}

if (Get-Rs) { throw 'rs-shell is already running. Stop it with: rs-shell-boot.exe --panic' }
if ([RsVerify]::FullscreenInFront()) {
    throw 'A fullscreen window is in front. The bar would hide for it and this test would take its focus. Minimize it first.'
}
$explorer = @(Get-Process explorer | ForEach-Object Id)
$area = [RsVerify]::WorkArea()

try {
    # 1. Resources
    $ms = Start-DryRun
    $bars = [RsVerify]::VisibleBars()
    Report 'bar appears' $true "$ms ms, $bars bar(s)"
    # The bar replaces a taskbar of the same height, so the area may well be unchanged.
    Report 'work area reserved' ([RsVerify]::WorkArea() -ne "0,0,$([Windows.Forms.Screen]::PrimaryScreen.Bounds.Width),$([Windows.Forms.Screen]::PrimaryScreen.Bounds.Height)") "$area -> $([RsVerify]::WorkArea())"
    Start-Sleep -Seconds 3

    $processes = Get-Rs
    $before = @{}
    foreach ($p in $processes) { $before[$p.Id] = [RsVerify]::Cycles($p.Handle) }
    Write-Host "      measuring idle use for $IdleSeconds s..."
    Start-Sleep -Seconds $IdleSeconds
    $hz = (Get-ItemProperty 'HKLM:\HARDWARE\DESCRIPTION\System\CentralProcessor\0').'~MHz' * 1e6
    $gpu = @(Get-CimInstance Win32_PerfRawData_GPUPerformanceCounters_GPUProcessMemory)
    $rows = foreach ($p in $processes) {
        $vram = 0
        foreach ($entry in $gpu) { if ($entry.Name -like "pid_$($p.Id)_*") { $vram += $entry.DedicatedUsage } }
        $p.Refresh()
        $perf = Get-CimInstance Win32_PerfRawData_PerfProc_Process -Filter "IDProcess=$($p.Id)"
        [pscustomobject]@{
            Process   = $p.ProcessName
            WS_MB     = [math]::Round($p.WorkingSet64 / 1MB, 1)
            Private_MB = [math]::Round($perf.WorkingSetPrivate / 1MB, 1)
            VRAM_MB   = [math]::Round($vram / 1MB, 1)
            CPU_pct_of_one_core = [math]::Round(([RsVerify]::Cycles($p.Handle) - $before[$p.Id]) / $hz / $IdleSeconds * 100, 3)
        }
    }
    $rows | Format-Table -AutoSize | Out-String | Write-Host
    $ws = ($rows | Measure-Object WS_MB -Sum).Sum
    $vram = ($rows | Measure-Object VRAM_MB -Sum).Sum
    $cpu = ($rows | Measure-Object CPU_pct_of_one_core -Sum).Sum
    Report 'working set below 40 MB' ($ws -lt 40) "$ws MB in total"
    Report 'no VRAM' ($vram -eq 0) "$vram MB"
    Report 'idle CPU below 0.5% of one core' ($cpu -lt 0.5) "$([math]::Round($cpu, 3)) %"

    # 2. Crash and restart
    $old = (Get-Process rs-bar).Id
    Stop-Process -Name rs-bar -Force
    $ms = Wait-Until { ([RsVerify]::VisibleBars() -gt 0) -and ((Get-Process rs-bar -ErrorAction SilentlyContinue).Id -ne $old) } 5000
    Report 'crashed bar is restarted' ($ms -ge 0) "$ms ms"

    # 3. Fullscreen
    Start-Sleep -Milliseconds 500
    $form = New-Object Windows.Forms.Form -Property @{
        FormBorderStyle = 'None'; StartPosition = 'Manual'; BackColor = 'Black'; Text = 'rs-shell fullscreen test'
        Bounds = [Windows.Forms.Screen]::PrimaryScreen.Bounds
    }
    $form.Show(); $form.Activate()
    $pump = { [Windows.Forms.Application]::DoEvents(); [RsVerify]::VisibleBars() -eq $bars - 1 }
    $ms = Wait-Until $pump 2000
    Report 'bar yields to a fullscreen window' ($ms -ge 0) "$ms ms"
    $until = (Get-Date).AddMilliseconds(1500)
    while ((Get-Date) -lt $until) { [Windows.Forms.Application]::DoEvents(); Start-Sleep -Milliseconds 20 }
    Report 'and stays hidden' ([RsVerify]::VisibleBars() -eq $bars - 1) ''
    $form.Close(); $form.Dispose()
    $ms = Wait-Until { [Windows.Forms.Application]::DoEvents(); [RsVerify]::VisibleBars() -eq $bars } 2000
    Report 'bar returns' ($ms -ge 0) "$ms ms"

    # 4. Panic hotkey
    [RsVerify]::PanicHotkey()
    $ms = Wait-Until { -not (Get-Rs) } 5000
    Report 'panic hotkey stops everything' ($ms -ge 0) "$ms ms"
    $ms = Wait-Until { [RsVerify]::WorkArea() -eq $area } 3000
    Report 'work area is back' ($ms -ge 0) ([RsVerify]::WorkArea())

    # 5. Crash loop
    if ($CrashLoop) {
        [void](Start-DryRun)
        $watch = [Diagnostics.Stopwatch]::StartNew()
        $kills = 0
        while ((Get-Process rs-shell-boot -ErrorAction SilentlyContinue) -and $watch.Elapsed.TotalSeconds -lt 25) {
            $bar = Get-Process rs-bar -ErrorAction SilentlyContinue
            if ($bar) { $bar | Stop-Process -Force -ErrorAction SilentlyContinue; $kills++ }
            Start-Sleep -Milliseconds 50
        }
        Report 'crash loop ends in recovery' (-not (Get-Rs)) "after $kills kills, $([int]$watch.Elapsed.TotalSeconds) s"
        $ms = Wait-Until { [RsVerify]::WorkArea() -eq $area } 3000
        Report 'work area is back' ($ms -ge 0) ([RsVerify]::WorkArea())
    }

    $same = -not (Compare-Object $explorer @(Get-Process explorer | ForEach-Object Id))
    Report 'explorer.exe untouched' $same "pid $($explorer -join ', ')"
} finally {
    if (Get-Rs) { & $boot --panic | Out-Host }
}
Write-Host $(if ($script:failed) { "$($script:failed) check(s) failed" } else { 'All checks passed' })
exit [int]($script:failed -gt 0)
