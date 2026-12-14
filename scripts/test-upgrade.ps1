# Installs the real Lucent 2.1.6 (-From nsis | msi | none), gives it some settings, then runs the Lucent Obsidian
# installer exactly as Lucent's updater does, and checks what is left. For a throw-away machine only (CI): it installs
# and uninstalls for real.
param([ValidateSet("nsis", "msi", "none")][string]$From = "nsis", [string]$SetupDir = "setup")
$ErrorActionPreference = "Stop"
if (-not $env:CI) { throw "throw-away machines only" }
New-Item -ItemType Directory -Force upgrade-log | Out-Null
$script:failed = 0
function Check($what, $ok) { Write-Host ("{0}  {1}" -f $(if ($ok) { "ok  " } else { "FAIL" }), $what); if (-not $ok) { $script:failed++ } }
function Save-Screen($name) {
    try {
        Add-Type -AssemblyName System.Windows.Forms, System.Drawing
        $b = [Windows.Forms.SystemInformation]::VirtualScreen
        $bmp = New-Object Drawing.Bitmap $b.Width, $b.Height
        [Drawing.Graphics]::FromImage($bmp).CopyFromScreen($b.Location, [Drawing.Point]::Empty, $b.Size)
        $bmp.Save("$pwd\upgrade-log\$name.png")
    } catch { Write-Host "no screenshot: $_" }
}
function Wait-For($seconds, $test) { for ($i = 0; $i -lt $seconds; $i++) { if (& $test) { return $true }; Start-Sleep 1 }; return $false }
Add-Type @"
using System; using System.Runtime.InteropServices;
public static class Tray {
  [DllImport("user32.dll", CharSet = CharSet.Unicode)] static extern IntPtr FindWindow(string c, string n);
  [DllImport("user32.dll")] static extern bool IsWindowVisible(IntPtr h);
  public static bool Visible() { return IsWindowVisible(FindWindow("Shell_TrayWnd", null)); }
}
"@

$uninstall = "Software\Microsoft\Windows\CurrentVersion\Uninstall"
$run = "HKCU:\Software\Microsoft\Windows\CurrentVersion\Run"
$old = "$env:LOCALAPPDATA\Lucent\lucent.exe"
$release = "https://github.com/Ayoub-Yone/Lucent/releases/download/v2.1.6"
if ($From -eq "nsis") {
    Invoke-WebRequest "$release/Lucent_2.1.6_x64-setup.exe" -OutFile old.exe -UseBasicParsing
    Start-Process .\old.exe "/S" -Wait
} elseif ($From -eq "msi") {
    Invoke-WebRequest "$release/Lucent_2.1.6_x64_en-US.msi" -OutFile old.msi -UseBasicParsing
    Start-Process msiexec "/i old.msi /qn /norestart" -Wait
    $old = "$env:ProgramFiles\Lucent\lucent.exe"
}
if ($From -ne "none") {
    Check "Lucent 2.1.6 is installed" (Test-Path $old)
    Start-Process $old
    Check "Lucent 2.1.6 makes its database" (Wait-For 60 { Test-Path "$env:APPDATA\lucent\lucent.db" })
    Start-Sleep 25
    # A finished setup and a look of its own, as a real user has.
    # Forced: on a first start its setup window is open and ignores a polite request.
    cmd /c "taskkill /F /IM lucent.exe >nul 2>&1"
    Check "Lucent 2.1.6 closes" (Wait-For 20 { @(Get-Process lucent -ErrorAction SilentlyContinue).Count -eq 0 })
    @"
import json, os, sqlite3
c = sqlite3.connect(os.environ['APPDATA'] + '/lucent/lucent.db')
row = c.execute("select value from kv where key='settings'").fetchone()
s = json.loads(row[0]) if row else {'schema': 8}
s.update(hasCompletedSetup=True, theme='cobalt', language='en', autoHideDock=False, trayPinned=['explorer'], disabledModules=[])
c.execute("insert or replace into kv(key, value, updated_at) values('settings', ?, 0)", (json.dumps(s),))
c.commit()
"@ | Set-Content seed.py -Encoding ascii
    python seed.py
    Check "settings were seeded" ($LASTEXITCODE -eq 0)
    Start-Process $old
    Start-Sleep 20
    Save-Screen "1-lucent"
    Get-Process lucent -ErrorAction SilentlyContinue | Format-Table Id, Path | Out-String | Write-Host
    Set-Content "$env:APPDATA\lucent\marker.txt" "kept"
    if ($From -eq "nsis") {
        $link = (New-Object -ComObject WScript.Shell).CreateShortcut("$([Environment]::GetFolderPath('Desktop'))\Lucent.lnk")
        $link.TargetPath = $old; $link.Save()
    }
}

$setup = (Get-ChildItem $SetupDir -Recurse -Filter "LucentObsidian_*_x64-setup.exe" | Select-Object -First 1).FullName
$arguments = if ($From -eq "none") { "/S /RELAUNCH" } else { "/P /R /UPDATE /ARGS" }
$p = Start-Process $setup $arguments -PassThru
Check "the installer ends" ($p.WaitForExit(180000))
Start-Sleep 25
Save-Screen "2-obsidian"

$new = "$env:LOCALAPPDATA\Lucent Obsidian\lucent-obsidian.exe"
Check "Lucent Obsidian is installed" (Test-Path $new)
$running = @(Get-Process lucent-obsidian -ErrorAction SilentlyContinue)
Check "Lucent Obsidian runs" ($running.Count -ge 1)
Check "no Lucent 2.x left running" (@(Get-Process lucent -ErrorAction SilentlyContinue).Count -eq 0)
Check "the Windows taskbar is hidden" (-not [Tray]::Visible())
Check "its Start menu shortcut exists" (Test-Path "$env:APPDATA\Microsoft\Windows\Start Menu\Programs\Lucent Obsidian.lnk")
Check "it is in Windows' installed apps" (Test-Path "HKCU:\$uninstall\LucentObsidian")
Check "its data folder exists" (Test-Path "$env:APPDATA\lucent-obsidian\lucent.db")
$names = if (Test-Path $run) { (Get-Item $run).Property } else { @() }
Write-Host "Run: $($names -join ', ')"
$taskName = "Lucent Obsidian Startup $([Security.Principal.WindowsIdentity]::GetCurrent().User.Value)"
$task = Get-ScheduledTask -TaskPath '\' -TaskName $taskName -ErrorAction SilentlyContinue
if ($From -eq 'none') {
    Check "fresh installs have a login task for this executable" ($task.Actions.Execute -eq $new -and $task.Triggers.CimClass.CimClassName -contains 'MSFT_TaskLogonTrigger')
    Check "the task runs without elevation" ($task.Principal.RunLevel -eq 'Limited')
    Check "no duplicate Run entry" ($names -notcontains 'LucentObsidian')
} else {
    Check "existing installations keep the Run entry" ($names -contains 'LucentObsidian')
    Check "upgrades do not add a task" ($null -eq $task)
}
Check "Lucent 2.x does not" (-not ($names -contains "Lucent"))
if ($From -ne "none") {
    Check "the old exe is gone" (-not (Test-Path $old))
    Check "the old entry is gone" (-not (Test-Path "HKCU:\$uninstall\Lucent"))
    Check "the old data stays" (Test-Path "$env:APPDATA\lucent\lucent.db")
    $look = python -c "import os,sqlite3;c=sqlite3.connect(os.environ['APPDATA']+'/lucent-obsidian/lucent.db');print('\n'.join(str(r) for r in c.execute('select * from kv')))"
    Check "the theme and the finished setup carried over" (($look -match '"theme": ?"cobalt"') -and ($look -match '"hasCompletedSetup": ?true'))
    Check "the data was copied" ((Get-Content "$env:APPDATA\lucent-obsidian\marker.txt" -ErrorAction SilentlyContinue) -eq "kept")
}
if ($From -eq "nsis") {
    $desk = [Environment]::GetFolderPath("Desktop")
    Check "the desktop shortcut moved" ((Test-Path "$desk\Lucent Obsidian.lnk") -and -not (Test-Path "$desk\Lucent.lnk"))
}

Start-Process "$env:LOCALAPPDATA\Lucent Obsidian\uninstall.exe" "/S" -Wait
Check "uninstalling closes it" (Wait-For 40 { @(Get-Process lucent-obsidian -ErrorAction SilentlyContinue).Count -eq 0 })
Check "the Windows taskbar is back" (Wait-For 10 { [Tray]::Visible() })
Check "uninstall removes the login task" ($null -eq (Get-ScheduledTask -TaskPath '\' -TaskName $taskName -ErrorAction SilentlyContinue))
foreach ($valueName in 'LucentObsidian', 'LucentOptimized') {
    Check "uninstall removes $valueName from Run" ($null -eq (Get-ItemPropertyValue -Path $run -Name $valueName -ErrorAction SilentlyContinue))
}
Save-Screen "3-uninstalled"
Copy-Item "$env:APPDATA\lucent\exit.log" upgrade-log\ -ErrorAction SilentlyContinue
if (Test-Path upgrade-log\exit.log) { Get-Content upgrade-log\exit.log }
if ($script:failed) { throw "$($script:failed) check(s) failed" }
