$ErrorActionPreference = 'Stop'
$homeDir = {{home}}
$token = {{token}}
$log = Join-Path $homeDir 'updates/install.log'
$failed = Join-Path $homeDir 'updates/install-failed'
$pending = Join-Path $homeDir 'updates/pending.json'
$ready = Join-Path $homeDir {{ready}}
$abort = Join-Path $homeDir {{abort}}
$guard = $null
$uiExited = $false
$ok = $false
function Log([string]$message) {
    try { Add-Content -LiteralPath $log -Value ((Get-Date -Format o) + ' ' + $message) -Encoding UTF8 } catch {}
}
function Clear-Drain {
    foreach ($name in @({{drain_file}}, {{drained_file}})) {
        $path = Join-Path $homeDir ('state/' + $name)
        if (Test-Path -LiteralPath $path) { Remove-Item -LiteralPath $path -ErrorAction Stop }
    }
}
try {
    $guard = [IO.File]::Open((Join-Path (Join-Path $homeDir 'state') {{agent_lock}}), [IO.FileMode]::OpenOrCreate, [IO.FileAccess]::ReadWrite, [IO.FileShare]::ReadWrite)
    $lockDeadline = (Get-Date).AddSeconds(10)
    while ($true) {
        if (Test-Path -LiteralPath $abort) { throw 'Installer handoff cancelled' }
        try { $guard.Lock(0, 1); break } catch [IO.IOException] {
            if ((Get-Date) -ge $lockDeadline) { throw 'Agent lock is still held; installation was not started' }
            Start-Sleep -Milliseconds 50
        }
    }
    # This byte-range overlaps Rust File::try_lock's whole-file LockFileEx.
    # Keep the handle alive through MSI and all drain/pending cleanup.
    [IO.File]::WriteAllText($ready, $token, (New-Object Text.UTF8Encoding($false)))
    Log ('Waiting for Control Center; update ' + $token)
    while ($true) {
        if (Test-Path -LiteralPath $abort) { throw 'Installer handoff cancelled' }
        try { Wait-Process -Id {{pid}} -Timeout 1 -ErrorAction Stop; break } catch {
            if ($_.FullyQualifiedErrorId -like 'NoProcessFoundForGivenId,*') { break }
            if ($_.FullyQualifiedErrorId -like 'ProcessNotTerminated,*') { continue }
            throw
        }
    }
    $uiExited = $true
    if (Test-Path -LiteralPath $abort) { throw 'Installer handoff cancelled' }
    # Per-user package: no elevation, no prompt; /passive shows progress without asking anything.
    Log 'Starting MSI installer'
    $installer = Start-Process -FilePath 'msiexec.exe' -ArgumentList {{msi_args}} -Wait -PassThru -ErrorAction Stop
    if ($installer.ExitCode -notin @(0, 1641, 3010)) { throw ('MSI failed or cancelled: exit ' + $installer.ExitCode) }
    Clear-Drain
    if (Test-Path -LiteralPath $failed) { Remove-Item -LiteralPath $failed -ErrorAction Stop }
    # Commit success before any relaunch, so startup cannot retry this package.
    if (Test-Path -LiteralPath $pending) { Remove-Item -LiteralPath $pending -ErrorAction Stop }
    $ok = $true
    Log 'Installation succeeded'
} catch {
    $failure = 'Installation failed/cancelled: ' + $_.Exception.Message
    Log $failure
    try { Set-Content -LiteralPath $failed -Value ($token + [Environment]::NewLine + $failure) -Encoding UTF8 } catch { Log ('Could not write failure marker: ' + $_) }
    try { Clear-Drain } catch { Log ('Could not clear drain state: ' + $_) }
} finally {
    if ($guard) { $guard.Dispose() }
}
# After success the team runs from the installed folder (it may have moved there from an
# old location); after a failure the previous binaries come back.
if ($ok) { $daemon = {{daemon}}; $ui = {{ui}} } else { $daemon = {{prev_daemon}}; $ui = {{prev_ui}} }
$agentArgs = {{agent_args}}
# The autostart task belongs to this data folder when it runs `run --home <this folder>`, or a
# plain `run` while this is the default folder. Such a task is pointed at $daemon after a
# successful install; a task of another folder is never touched or started.
function Get-OwnTask {
    $task = Get-ScheduledTask -TaskName 'LunimaTeamAgent' -ErrorAction SilentlyContinue
    if (-not $task -or @($task.Actions).Count -ne 1) { return $null }
    $user = [Security.Principal.WindowsIdentity]::GetCurrent()
    if ($task.Principal.UserId -notin @($user.Name, $user.User.Value, $env:USERNAME)) { throw 'Task belongs to a different user' }
    $action = $task.Actions[0]
    $conhost = $action.Execute -in @('conhost.exe', (Join-Path $env:SystemRoot 'System32/conhost.exe'))
    if ($conhost) {
        if ($action.Arguments -notmatch '^--headless\s+"([^"]+)"\s+(run.*)$') { throw 'Task arguments not recognised' }
        $exe = $Matches[1]; $run = $Matches[2]
    } else { $exe = $action.Execute; $run = $action.Arguments }
    if ((Split-Path -Leaf $exe) -ne 'lunima-team-agent.exe') { throw 'Task runs another program' }
    # `run --home "<folder>"` as register_script writes it; the folder's spelling may differ.
    if ($run -ceq 'run') { $same = {{default_home}} }
    elseif ($run -match '^run --home "([^"]+)"$') {
        $full = { param($p) [IO.Path]::GetFullPath($p).TrimEnd('\') }
        $same = [string]::Equals((& $full $Matches[1]), (& $full $homeDir), [StringComparison]::OrdinalIgnoreCase)
    } else { $same = $false }
    if (-not $same) { throw 'Task belongs to another data folder' }
    [pscustomobject]@{ Task = $task; Exe = $exe; Run = $run }
}
try {
    $own = Get-OwnTask
    if ($ok -and $own -and -not [string]::Equals($own.Exe, $daemon, [StringComparison]::OrdinalIgnoreCase)) {
        $moved = New-ScheduledTaskAction -Execute 'conhost.exe' -Argument ('--headless "' + $daemon + '" ' + $own.Run) -WorkingDirectory (Split-Path -Parent $daemon)
        Set-ScheduledTask -TaskName 'LunimaTeamAgent' -Action $moved -ErrorAction Stop | Out-Null
        Log ('Autostart task now runs ' + $daemon)
        $own.Exe = $daemon
    }
} catch { Log ('Autostart task unchanged: ' + $_); $own = $null }
try {
    # Start with the session (Run key) follows the Control Center to its new folder.
    $runKey = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Run'
    $entry = (Get-ItemProperty -LiteralPath $runKey -Name 'LunimaPOCenter' -ErrorAction SilentlyContinue).LunimaPOCenter
    $wanted = '"' + $ui + '" --tray'
    if ($ok -and $entry -and $entry -ne $wanted) {
        Set-ItemProperty -LiteralPath $runKey -Name 'LunimaPOCenter' -Value $wanted -ErrorAction Stop
        Log ('Start with Windows now runs ' + $ui)
    }
} catch { Log ('Start with Windows unchanged: ' + $_) }
if ({{restart}}) {
    $started = $false
    try {
        if ($own -and $own.Task.State -ne 'Disabled' -and [string]::Equals($own.Exe, $daemon, [StringComparison]::OrdinalIgnoreCase)) {
            Start-ScheduledTask -TaskName 'LunimaTeamAgent' -ErrorAction Stop
            $started = $true
        }
    } catch { Log ('Task restart unavailable: ' + $_) }
    if (-not $started) {
        try { Start-Process -FilePath $daemon -ArgumentList $agentArgs -WindowStyle Hidden -ErrorAction Stop } catch { Log ('Daemon restart failed: ' + $_) }
    }
}
if ($uiExited) {
    try { Start-Process -FilePath $ui -ArgumentList {{ui_args}} -WindowStyle Hidden -ErrorAction Stop } catch { Log ('Control Center relaunch failed: ' + $_) }
}
if (-not $ok) { exit 1 }
