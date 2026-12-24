# Installs TelescopeSetup.exe for this user (then for all users and into a chosen folder), looks at what it made, plays a self-update and "Open at sign-in", then
# uninstalls and checks it took everything with it. CI runs it on a fresh runner: rust-package.yml on pull requests,
# release.yml on the setup it publishes.
param(
    [Parameter(Mandatory)] [string] $Setup,
    [switch] $Rust  # a setup of the Rust app, whose folder holds ui-kit and FFmpeg instead of lib-<build>
)
$ErrorActionPreference = "Stop"

$app = "$env:LOCALAPPDATA\Programs\Telescope"
$menu = "$env:APPDATA\Microsoft\Windows\Start Menu\Programs\Telescope.lnk"
$runKey = "HKCU:\Software\Microsoft\Windows\CurrentVersion\Run"
if (-not (Test-Path $runKey)) { New-Item $runKey | Out-Null }  # fresh runner images can lack it; the app creates it too
$problems = @()

$p = Start-Process -FilePath $Setup -ArgumentList "/VERYSILENT", "/SUPPRESSMSGBOXES", "/NORESTART" -Wait -PassThru
if ($p.ExitCode -ne 0) { throw "Setup exited with $($p.ExitCode)" }

foreach ($want in "$app\TelescopeDesktop.exe", "$app\unitycapture", "$app\virtualcamera\TelescopeCamera.dll", "$app\unins000.exe", $menu) {
    if (-not (Test-Path $want)) { $problems += "after install, missing $want" }
}
if ($Rust) {
    foreach ($want in "$app\ui-kit\ui-kit.slint", "$app\rnnoise.dll", "$app\vcruntime140.dll") {
        if (-not (Test-Path $want)) { $problems += "after install, missing $want" }
    }
    foreach ($dll in "avcodec-*.dll", "avformat-*.dll", "avutil-*.dll", "swresample-*.dll", "swscale-*.dll") {
        if (-not (Get-ChildItem $app -Filter $dll)) { $problems += "after install, no $dll" }
    }
}
elseif (-not (Get-ChildItem $app -Directory -Filter "lib-*")) { $problems += "after install, no lib-<build> folder" }
if (Test-Path "$env:ProgramFiles\Telescope\TelescopeDesktop.exe") { $problems += "installed into Program Files" }
if (Get-ChildItem $app -Recurse -Filter "adb*.exe") { $problems += "adb is in the install; it's downloaded on request" }

# What the app does to its folder later: an update's next libraries and leftovers, a log shortcut, the Run key
New-Item -ItemType Directory -Force "$app\lib-999999\PyQt6" | Out-Null
Set-Content "$app\lib-999999\PyQt6\x.dll" "x"
New-Item -ItemType Directory -Force "$app\.update-staging" | Out-Null
Set-Content "$app\.update.json" "{}"
Set-Content "$app\TelescopeDesktop.old.exe" "x"
if ($Rust) {
    # The next FFmpeg and a new ui-kit file, as an update would leave them
    foreach ($dll in "avcodec", "avformat", "avutil", "swresample", "swscale") { Set-Content "$app\$dll-99.dll" "x" }
    Set-Content "$app\ui-kit\new.slint" "x"
}
$adb = "$env:LOCALAPPDATA\Telescope\platform-tools"  # adb as Get adb downloads it
New-Item -ItemType Directory -Force "$env:TEMP\Telescope" | Out-Null
Set-Content "$env:TEMP\Telescope\telescope.log" "x"  # the log (diagnostics.py)
New-NetFirewallRule -DisplayName "telescopedesktop.exe" -Direction Inbound -Program "$app\TelescopeDesktop.exe" -Action Allow | Out-Null
New-Item -ItemType Directory -Force $adb | Out-Null
Set-Content "$adb\adb.exe" "x"
New-Item -ItemType Directory -Force "$env:LOCALAPPDATA\Telescope\vision\pack\mediapipe" | Out-Null  # the vision download
Set-Content "$env:LOCALAPPDATA\Telescope\vision\pack\.verified" "x"
New-Item -ItemType Directory -Force "$env:LOCALAPPDATA\Telescope\matting\pack" | Out-Null  # the matting download
Set-Content "$env:LOCALAPPDATA\Telescope\matting\pack\.verified" "x"
Set-ItemProperty $runKey -Name "Telescope" -Value "`"$app\TelescopeDesktop.exe`" --minimized"
# A camera registered from the app's own folder, the way Telescope 3.1.1 and older did, and one that isn't ours
$ucKey = "HKLM:\SOFTWARE\Classes\CLSID\{5C2CD55C-92AD-4999-8666-912BD3E70099}"
$otherKey = "HKLM:\SOFTWARE\Classes\CLSID\{5C2CD55C-92AD-4999-8666-912BD3E70098}"
New-Item "$ucKey\InprocServer32" -Force | Out-Null
Set-ItemProperty "$ucKey\InprocServer32" "(default)" "$app\unitycapture\UnityCaptureFilter64.dll"
New-Item "$otherKey\InprocServer32" -Force | Out-Null
Set-ItemProperty "$otherKey\InprocServer32" "(default)" "C:\Tools\UnityCapture\UnityCaptureFilter64.dll"

$p = Start-Process -FilePath "$app\unins000.exe" -ArgumentList "/VERYSILENT", "/SUPPRESSMSGBOXES", "/NORESTART" -Wait -PassThru
if ($p.ExitCode -ne 0) { $problems += "uninstall exited with $($p.ExitCode)" }
# The uninstaller hands over to a copy of itself in %TEMP% and returns, so wait for the folder to go
for ($i = 0; $i -lt 60 -and (Test-Path $app); $i++) { Start-Sleep -Seconds 1 }

if (Test-Path $app) {
    $left = Get-ChildItem $app -Recurse -Force | ForEach-Object { $_.FullName.Substring($app.Length + 1) }
    $problems += "after uninstall, the folder is still there with: $($left -join ', ')"
}
if (Test-Path $menu) { $problems += "after uninstall, the Start menu entry is still there" }
if (Test-Path "$env:LOCALAPPDATA\Telescope") { $problems += "after uninstall, the downloaded adb, vision or matting files are still there" }
if (Test-Path "$env:TEMP\Telescope") { $problems += "after uninstall, the log folder is still there" }
# The runner is admin, so the silent uninstall takes the camera the driver check installed, and its firewall rules
if (Test-Path "$env:ProgramFiles\Telescope") { $problems += "after uninstall, Program Files\Telescope (the camera) is still there" }
if (Get-NetFirewallApplicationFilter | Where-Object { $_.Program -eq "$app\TelescopeDesktop.exe" }) {
    $problems += "after uninstall, a firewall rule for Telescope is still there"
}
if (Test-Path $ucKey) { $problems += "after uninstall, the camera an older Telescope registered from its folder is still there" }
if (-not (Test-Path $otherKey)) { $problems += "uninstall took away a camera that isn't Telescope's" }
Remove-Item $ucKey, $otherKey -Recurse -Force -ErrorAction SilentlyContinue
if ((Get-ItemProperty $runKey -ErrorAction SilentlyContinue).PSObject.Properties.Name -contains "Telescope") {
    $problems += "after uninstall, Telescope still opens at sign-in"
}

# A Run entry for another copy of Telescope (an unzipped one, say) is left alone
$p = Start-Process -FilePath $Setup -ArgumentList "/VERYSILENT", "/SUPPRESSMSGBOXES", "/NORESTART" -Wait -PassThru
Set-ItemProperty $runKey -Name "Telescope" -Value "`"C:\Tools\Telescope\TelescopeDesktop.exe`" --minimized"
Start-Process -FilePath "$app\unins000.exe" -ArgumentList "/VERYSILENT", "/SUPPRESSMSGBOXES", "/NORESTART" -Wait | Out-Null
for ($i = 0; $i -lt 60 -and (Test-Path $app); $i++) { Start-Sleep -Seconds 1 }
if ((Get-ItemProperty $runKey).Telescope -notlike "*C:\Tools\Telescope*") { $problems += "uninstall removed another copy's sign-in entry" }
Remove-ItemProperty $runKey -Name "Telescope"

# Telescope still running (in the tray, say) gets closed, so the uninstall can take all of its files
$p = Start-Process -FilePath $Setup -ArgumentList "/VERYSILENT", "/SUPPRESSMSGBOXES", "/NORESTART" -Wait -PassThru
$env:QT_QPA_PLATFORM = "offscreen"
$running = Start-Process -FilePath "$app\TelescopeDesktop.exe" -ArgumentList "--minimized" -PassThru
Remove-Item Env:QT_QPA_PLATFORM
Start-Sleep -Seconds 8
if ($running.HasExited) { $problems += "Telescope didn't stay running for the uninstall-while-running check" }
Start-Process -FilePath "$app\unins000.exe" -ArgumentList "/VERYSILENT", "/SUPPRESSMSGBOXES", "/NORESTART" -Wait | Out-Null
for ($i = 0; $i -lt 60 -and (Test-Path $app); $i++) { Start-Sleep -Seconds 1 }
if (Test-Path $app) {
    $left = Get-ChildItem $app -Recurse -Force | ForEach-Object { $_.FullName.Substring($app.Length + 1) }
    $problems += "uninstalling while Telescope ran left: $($left -join ', ')"
}
if (-not $running.HasExited) { $problems += "uninstalling left Telescope running"; Stop-Process -Id $running.Id -Force }

# adb still locked when uninstalling (a server that outlived Telescope): the next sign-in deletes it instead
$runOnce = "HKCU:\Software\Microsoft\Windows\CurrentVersion\RunOnce"
$p = Start-Process -FilePath $Setup -ArgumentList "/VERYSILENT", "/SUPPRESSMSGBOXES", "/NORESTART" -Wait -PassThru
New-Item -ItemType Directory -Force $adb | Out-Null
Set-Content "$adb\adb.exe" "x"
$lock = [IO.File]::Open("$adb\adb.exe", "Open", "Read", "Read")
Start-Process -FilePath "$app\unins000.exe" -ArgumentList "/VERYSILENT", "/SUPPRESSMSGBOXES", "/NORESTART" -Wait | Out-Null
for ($i = 0; $i -lt 60 -and (Test-Path $app); $i++) { Start-Sleep -Seconds 1 }
$lock.Close()
$cleanup = (Get-ItemProperty $runOnce -ErrorAction SilentlyContinue).TelescopeCleanup
if (-not $cleanup) { $problems += "a locked adb left no sign-in clean-up" }
else {
    # Run it the way Windows does at sign-in: the whole line, program first
    Start-Process -FilePath "cmd.exe" -ArgumentList $cleanup.Substring("cmd.exe ".Length) -Wait -WindowStyle Hidden
    if (Test-Path "$env:LOCALAPPDATA\Telescope") { $problems += "the sign-in clean-up didn't delete the adb folder" }
    Remove-ItemProperty $runOnce -Name "TelescopeCleanup"
}

# An install for all users (the runner is admin, so /ALLUSERS needs no prompt): its own folder in Program Files, never the camera's
# Program Files\Telescope, an entry for the machine and none for this user, and an uninstall that takes the same things away
$all = "$env:ProgramFiles\Telescope Desktop"
$allKey = "HKLM:\Software\Microsoft\Windows\CurrentVersion\Uninstall\{BF097F77-F8B9-4F70-B23C-0B500DB1A07C}_is1"
$userKey = "HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\{BF097F77-F8B9-4F70-B23C-0B500DB1A07C}_is1"
$allMenu = "$env:ProgramData\Microsoft\Windows\Start Menu\Programs\Telescope.lnk"
$p = Start-Process -FilePath $Setup -ArgumentList "/VERYSILENT", "/SUPPRESSMSGBOXES", "/NORESTART", "/ALLUSERS" -Wait -PassThru
if ($p.ExitCode -ne 0) { $problems += "the all-users setup exited with $($p.ExitCode)" }
foreach ($want in "$all\TelescopeDesktop.exe", "$all\unins000.exe", $allMenu) {
    if (-not (Test-Path $want)) { $problems += "after an all-users install, missing $want" }
}
if ((Get-ItemProperty $allKey -ErrorAction SilentlyContinue).InstallLocation -notlike "$all*") { $problems += "the all-users install has no machine uninstall entry for its folder" }
if (Test-Path $userKey) { $problems += "an all-users install also wrote a per-user uninstall entry" }
if (Test-Path "$app\TelescopeDesktop.exe") { $problems += "an all-users install also went into the user's folder" }
if (Test-Path "$env:ProgramFiles\Telescope\TelescopeDesktop.exe") { $problems += "an all-users install went into the camera's Program Files\Telescope" }
# The app's update runs the same setup over it with these switches. A message box here would wait for an answer that nobody gives
$p = Start-Process -FilePath $Setup -ArgumentList "/VERYSILENT", "/NORESTART", "/SP-", "/ALLUSERS", "/RELAUNCH=0", "/DIR=`"$all`"" -Wait -PassThru
if ($p.ExitCode -ne 0) { $problems += "updating the all-users install exited with $($p.ExitCode)" }
if (-not (Test-Path "$all\TelescopeDesktop.exe") -or (Test-Path $userKey) -or (Test-Path "$app\TelescopeDesktop.exe")) { $problems += "updating the all-users install changed its mode or folder" }
$p = Start-Process -FilePath "$all\unins000.exe" -ArgumentList "/VERYSILENT", "/SUPPRESSMSGBOXES", "/NORESTART" -Wait -PassThru
if ($p.ExitCode -ne 0) { $problems += "uninstalling the all-users install exited with $($p.ExitCode)" }
for ($i = 0; $i -lt 60 -and (Test-Path $all); $i++) { Start-Sleep -Seconds 1 }
if (Test-Path $all) { $problems += "after uninstalling for all users, $all is still there" }
if (Test-Path $allKey) { $problems += "after uninstalling for all users, the machine uninstall entry is still there" }
if (Test-Path $allMenu) { $problems += "after uninstalling for all users, the Start menu entry is still there" }

# A folder someone picked: files go there, per user, and the uninstall clears them without touching what else is there. Its name has
# both apostrophes, which PowerShell takes for quotes: the uninstall's script has to find its firewall rule all the same
$chosenName = "Sam's and Alex$([char]0x2019)s Telescope"
$chosen = Join-Path $env:RUNNER_TEMP $chosenName
if (-not $env:RUNNER_TEMP) { $chosen = Join-Path $env:TEMP $chosenName }
$p = Start-Process -FilePath $Setup -ArgumentList "/VERYSILENT", "/SUPPRESSMSGBOXES", "/NORESTART", "/CURRENTUSER", "/DIR=`"$chosen`"" -Wait -PassThru
if ($p.ExitCode -ne 0) { $problems += "the setup into a chosen folder exited with $($p.ExitCode)" }
if (-not (Test-Path "$chosen\TelescopeDesktop.exe")) { $problems += "a chosen folder didn't get the app" }
if (Test-Path "$app\TelescopeDesktop.exe") { $problems += "a chosen folder also installed into the default one" }
New-NetFirewallRule -DisplayName "telescope in a chosen folder" -Direction Inbound -Program "$chosen\TelescopeDesktop.exe" -Action Allow | Out-Null
$p = Start-Process -FilePath "$chosen\unins000.exe" -ArgumentList "/VERYSILENT", "/SUPPRESSMSGBOXES", "/NORESTART" -Wait -PassThru
for ($i = 0; $i -lt 60 -and (Test-Path $chosen); $i++) { Start-Sleep -Seconds 1 }
if (Test-Path $chosen) { $problems += "after uninstalling from a chosen folder, it is still there" }
if (Get-NetFirewallRule -DisplayName "telescope in a chosen folder" -ErrorAction SilentlyContinue) { $problems += "after uninstalling from a chosen folder, its firewall rule is still there" }

if ($problems) {
    $problems | ForEach-Object { Write-Host "::error::$_" }
    exit 1
}
Write-Host "Installer verified: per-user, all-users and chosen-folder installs, Start menu entry, clean uninstall."
