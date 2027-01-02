# Whose Chrome is on the port? (issue #24, 2026-10-05: the person's own desktop Chrome, asked about over SSH,
# was called "another user's", and they were told to quit it.)
#
#   ./scripts/ci/whose-chrome-windows.ps1 -Cli '<exe>' [-Script '<dist/index.js>'] [-ExpectOld]
#
# A: this account's Chrome, asked from the same session     -> ours
# B: the same Chrome, asked from another session (0), same account -> ours
# C: another account's Chrome                                -> refused
# D: the same, while that Chrome is too busy to answer for 5 s -> refused all the same
# -Released: a version before D was fixed, shown beside it (reported, never failing).
# -ExpectOld: the control, a version before the fix, must get B wrong.
# For a clean machine (a CI runner, as an administrator): it makes a local account.
param([Parameter(Mandatory)] [string] $Cli, [string] $Script = '', [string] $Released = '', [switch] $ExpectOld)
$ErrorActionPreference = 'Stop'
if ($env:CI -ne 'true') { throw 'Only for a clean machine: it creates a local account.' }
$Cli = (Resolve-Path $Cli).Path
if ($Script) { $Script = (Resolve-Path $Script).Path }
$dir = Join-Path $env:PUBLIC ('ba-whose-' + [guid]::NewGuid().ToString('N').Substring(0, 6))
New-Item -ItemType Directory $dir | Out-Null
$prefix = if ($Script) { "`"$Cli`" `"$Script`"" } else { "`"$Cli`"" }
$chrome = @("$env:ProgramFiles\Google\Chrome\Application\chrome.exe", "${env:ProgramFiles(x86)}\Google\Chrome\Application\chrome.exe") | Where-Object { Test-Path $_ } | Select-Object -First 1

function Write-Cmd([string] $name, [int] $port, [string] $sub) {
  $file = Join-Path $dir "$name.cmd"
  @('@echo off', "set USERPROFILE=$env:USERPROFILE", "set LOCALAPPDATA=$env:LOCALAPPDATA", 'set CHROME=', 'set BROWSER_AUTOMATION_CHROME=',
    "set BROWSER_AUTOMATION_CDP=http://127.0.0.1:$port", "set BROWSER_AUTOMATION_PORT=$port", "set BROWSER_AUTOMATION_PROFILE=$dir\profile",
    "powershell -NoProfile -Command `"'session ' + (Get-Process -Id `$PID).SessionId`" > `"$dir\$name.txt`"",
    "$prefix $sub >> `"$dir\$name.txt`" 2>&1", "echo exit %ERRORLEVEL% >> `"$dir\$name.txt`"") | Set-Content -Encoding ascii $file
  $file
}
function Read-Result([string] $name) {
  $t = [IO.File]::ReadAllText("$dir\$name.txt", [Text.Encoding]::UTF8)
  Write-Host "--- $name"; Write-Host $t; $t
}
function Ask-Here([string] $name, [int] $port, [string] $sub) {
  $f = Write-Cmd $name $port $sub
  # Not -Wait: that also waits for the Chrome it starts, which stays.
  $p = Start-Process cmd.exe "/c `"$f`"" -PassThru -WindowStyle Hidden
  if (-not $p.WaitForExit(120000)) { throw "$name did not end" }
  Read-Result $name
}
# S4U: this account, without a desktop, in session 0 (what an SSH login gets).
function Ask-Session0([string] $name, [int] $port, [string] $sub) {
  $f = Write-Cmd $name $port $sub
  $who = [Security.Principal.WindowsIdentity]::GetCurrent().Name
  Register-ScheduledTask $name -Force -Action (New-ScheduledTaskAction -Execute cmd.exe -Argument "/c `"$f`"") `
    -Principal (New-ScheduledTaskPrincipal -UserId $who -LogonType S4U -RunLevel Highest) | Out-Null
  Start-ScheduledTask $name
  for ($i = 0; $i -lt 180; $i++) {
    if ((Test-Path "$dir\$name.txt") -and (Select-String -Quiet -Path "$dir\$name.txt" -Pattern '^exit ')) { break }
    Start-Sleep -Milliseconds 500
  }
  Unregister-ScheduledTask $name -Confirm:$false
  Read-Result $name
}
$bad = @()
function Check([string] $what, [bool] $ok) { Write-Host ("{0} {1}" -f $(if ($ok) { 'PASS' } else { 'FAIL' }), $what); if (-not $ok) { $script:bad += $what } }
$theirs = "another user's|not a Chrome\s+this account started|ANOTHER user's"

$l = Ask-Here 'a-launch' 9341 'launch'
$a = Ask-Here 'a-doctor' 9341 'doctor'
$b = Ask-Session0 'b-doctor' 9341 'doctor'
$b2 = Ask-Session0 'b-launch' 9341 'launch'
if ($b -notmatch 'session 0' -or $a -match 'session 0') { throw 'the two sessions are not different: nothing was tested' }
$bOurs = ($b -match 'Chrome reachable') -and ($b -notmatch $theirs) -and ($b2 -match 'Already running')
if ($ExpectOld) {
  Get-CimInstance Win32_Process -Filter "Name='chrome.exe'" | ForEach-Object { Stop-Process -Id $_.ProcessId -Force -ErrorAction SilentlyContinue }
  if ($bOurs) { throw 'the control got it right: this check proves nothing' }
  Write-Host 'Control: the old version calls it another user''s, as reported.'
  exit 0
}
Check 'A: doctor, same session, says it is ours' (($a -match 'Chrome reachable') -and ($a -notmatch $theirs))
Check 'B: doctor and launch, from session 0, say it is ours' $bOurs

# C: a second account's Chrome, on another port.
$pw = 'Ba-' + [guid]::NewGuid().ToString('N').Substring(0, 12) + '!9'
$user = 'ba-other'
Get-LocalUser $user -ErrorAction SilentlyContinue | Remove-LocalUser
New-LocalUser $user -Password (ConvertTo-SecureString $pw -AsPlainText -Force) | Out-Null
Add-LocalGroupMember -SID 'S-1-5-32-544' -Member $user # so that it may run a task ("log on as a batch job")
$prof = "$dir\other-profile"
Register-ScheduledTask 'ba-other-chrome' -Force -User $user -Password $pw -RunLevel Highest `
  -Action (New-ScheduledTaskAction -Execute $chrome -Argument "--headless=new --remote-debugging-port=9342 --user-data-dir=`"$prof`" --no-first-run about:blank") | Out-Null
Start-ScheduledTask 'ba-other-chrome'
$up = $false
for ($i = 0; $i -lt 120 -and -not $up; $i++) { try { Invoke-RestMethod http://127.0.0.1:9342/json/version -TimeoutSec 2 | Out-Null; $up = $true } catch { Start-Sleep -Milliseconds 500 } }
if (-not $up) { throw "the other account's Chrome never started: C was not tested" }
$c = Ask-Here 'c-doctor' 9342 'doctor'
$c2 = Ask-Here 'c-launch' 9342 'launch'
Check "C: doctor and launch refuse another account's Chrome" (($c -match $theirs) -and ($c2 -match $theirs) -and ($c2 -match 'exit 1'))

# D: freeze the other account's browser process, ask, and let it go on 5 s later.
Add-Type -Namespace BaCi -Name Nt -MemberDefinition '[DllImport("ntdll.dll")] public static extern int NtSuspendProcess(System.IntPtr h); [DllImport("ntdll.dll")] public static extern int NtResumeProcess(System.IntPtr h);'
function Ask-While-Frozen([string] $name) {
  $other = Get-CimInstance Win32_Process -Filter "Name='chrome.exe'" | Where-Object { $_.CommandLine -match 'remote-debugging-port=9342' -and $_.CommandLine -match 'other-profile' -and $_.CommandLine -notmatch '--type=' } | Select-Object -First 1
  if (-not $other) { throw "the other account's Chrome is gone: D was not tested" }
  $proc = [Diagnostics.Process]::GetProcessById($other.ProcessId)
  $f = Write-Cmd $name 9342 'launch'
  if ([BaCi.Nt]::NtSuspendProcess($proc.Handle) -ne 0) { throw 'could not freeze the other Chrome: D was not tested' }
  try { $p = Start-Process cmd.exe "/c `"$f`"" -PassThru -WindowStyle Hidden; Start-Sleep -Seconds 5 }
  finally { [void][BaCi.Nt]::NtResumeProcess($proc.Handle) }
  if (-not $p.WaitForExit(120000)) { throw "$name did not end" }
  if ($proc.HasExited) { throw "the other account's Chrome ended: D was not tested" }
  Read-Result $name
}
$d = Ask-While-Frozen 'd-launch'
Check "D: launch refuses another account's Chrome that is slow to answer" (($d -match $theirs) -and ($d -match 'exit 1'))
if ($Released) {
  $prefix = "`"$((Resolve-Path $Released).Path)`""
  $r = Ask-While-Frozen 'd-launch-released'
  Write-Host ('Released version in D: ' + $(if ($r -match 'Chrome launched') { 'takes it for its own (the fault)' } else { 'refuses it' }))
}

Unregister-ScheduledTask 'ba-other-chrome' -Confirm:$false
Get-CimInstance Win32_Process -Filter "Name='chrome.exe'" | ForEach-Object { Stop-Process -Id $_.ProcessId -Force -ErrorAction SilentlyContinue }
Remove-LocalUser $user
if ($bad) { throw ($bad -join '; ') }
