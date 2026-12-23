# Drive a real Chrome from inside Codex's `unelevated` Windows sandbox, which runs commands with a
# restricted token. Needs Chrome, npm and a desktop session; no Codex sign-in (`codex sandbox` runs
# one command, no model).
#
#   codex-sandbox-windows.ps1 -Exe path\to\browser-automation.exe -Platform win32-x64
#
# The released 0.9.3 goes first as the control: its pipe must refuse the sandboxed command.
param([Parameter(Mandatory)][string]$Exe, [Parameter(Mandatory)][string]$Platform, [string]$Codex = '0.162.1')
$ErrorActionPreference = 'Stop'
$PSNativeCommandUseErrorActionPreference = $false
$Exe = (Resolve-Path $Exe).Path
$T = Join-Path ([IO.Path]::GetTempPath()) "ba-codex-$PID"
New-Item -ItemType Directory -Force "$T\work", "$T\codex-home", "$T\old" | Out-Null
$env:CODEX_HOME = "$T\codex-home"; $env:NO_COLOR = '1'; $env:NO_UPDATE_NOTIFIER = '1'
Remove-Item Env:BROWSER_AUTOMATION_CDP, Env:BAC_CONTEXT -ErrorAction SilentlyContinue

npm install --prefix "$T\npm" --no-audit --no-fund "@openai/codex@$Codex" | Out-Host
$codexCmd = "$T\npm\node_modules\.bin\codex.cmd"
& $codexCmd --version | Out-Host
Invoke-WebRequest "https://github.com/generativereality/browser-automation/releases/download/v0.9.3/browser-automation-$Platform.zip" -OutFile "$T\old.zip"
Expand-Archive "$T\old.zip" "$T\old"
$old = (Get-ChildItem "$T\old" -Recurse -Filter browser-automation.exe | Select-Object -First 1).FullName

function Sandboxed([string]$ba, [string[]]$rest) {
  Push-Location "$T\work"
  try {
    $o = & $codexCmd sandbox -c "windows.sandbox='unelevated'" -c "sandbox_mode='workspace-write'" -- $ba @rest 2>&1 | ForEach-Object { "$_" }
    $code = $LASTEXITCODE
  } finally { Pop-Location }
  Write-Host ">>> sandboxed: $($rest -join ' ')`n$($o -join "`n")`n<<< exit $code"
  [pscustomobject]@{ Out = ($o -join "`n"); Code = $code }
}
function Plain([string]$ba, [string[]]$rest) {
  $o = & $ba @rest 2>&1 | ForEach-Object { "$_" }; $code = $LASTEXITCODE
  Write-Host ">>> plain: $($rest -join ' ')`n$($o -join "`n")`n<<< exit $code"
  [pscustomobject]@{ Out = ($o -join "`n"); Code = $code }
}
function Check([string]$what, [bool]$ok) {
  Write-Host "$(if ($ok) { 'ok  ' } else { 'FAIL' }) $what"
  if (-not $ok) { $script:failed = $true }
}
function Browser([string]$ba, [string]$name, [int]$port) {
  # USERPROFILE stays real: pointed elsewhere, Chrome refuses DevTools.
  $env:BROWSER_AUTOMATION_HOME = "$T\$name\home"; $env:BROWSER_AUTOMATION_PROFILE = "$T\$name\profile"
  $env:BROWSER_AUTOMATION_PORT = "$port"
  New-Item -ItemType Directory -Force $env:BROWSER_AUTOMATION_HOME, $env:BROWSER_AUTOMATION_PROFILE | Out-Null
  $l = Plain $ba @('launch')
  if ($l.Code -ne 0) { throw "Chrome did not start for $name" }
  $n = Plain $ba @('new', '-s', 'out', 'about:blank')
  if ($n.Code -ne 0) { throw "no tab for $name" }
}
function StopBrowser {
  $st = "$env:BROWSER_AUTOMATION_HOME\broker.json"
  if (Test-Path $st) { $j = Get-Content $st -Raw | ConvertFrom-Json; foreach ($id in @($j.chromePid, $j.brokerPid)) { if ($id) { Stop-Process -Id $id -Force -ErrorAction SilentlyContinue } } }
}

$failed = $false
# No < > & here: codex.cmd is a cmd.exe shim, which reads them as its own.
$page = 'data:text/html,sandbox-ok'
try {
  Write-Host '=== control: 0.9.3'
  Browser $old 'old' 40123
  $r = Sandboxed $old @('goto', '-s', 'out', $page)
  Check 'control: 0.9.3 is refused by the pipe' ($r.Code -ne 0 -and $r.Out -match 'os error 5')
  StopBrowser

  Write-Host '=== this build'
  Browser $Exe 'new' 40124
  $r = Sandboxed $Exe @('goto', '-s', 'out', $page)
  Check 'goto from the sandbox' ($r.Code -eq 0)
  $r = Sandboxed $Exe @('read', '-s', 'out')
  Check 'read from the sandbox gives the page' ($r.Code -eq 0 -and $r.Out -match 'sandbox-ok')
  $r = Sandboxed $Exe @('list')
  Check 'list from the sandbox shows the tab' ($r.Code -eq 0 -and $r.Out -match 'open tabs \([1-9]')
  $r = Sandboxed $Exe @('new', '-s', 'inside', $page)
  Check 'a new tab from the sandbox' ($r.Code -eq 0)
  $r = Plain $Exe @('read', '-s', 'out')
  Check 'the same tab from outside still works' ($r.Code -eq 0 -and $r.Out -match 'sandbox-ok')
  StopBrowser
  Start-Sleep 2
  $r = Plain $Exe @('list')
  Check 'list with no browser says so' ($r.Code -eq 1 -and $r.Out -match 'Could not reach the browser' -and $r.Out -notmatch 'open tabs \(0\)')
} finally { StopBrowser }
if ($failed) { exit 1 }
exit 0
