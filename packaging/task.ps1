param([Parameter(Mandatory)][ValidateSet("Install","Upgrade","Remove")][string]$Mode)
$ErrorActionPreference = 'Stop'
$root = $PSScriptRoot
$exe = Join-Path $root 'node.exe'
$script = Join-Path $root 'service.js'
$base = Split-Path $root -Parent
# Preserve the task's original identity and permissions on in-place upgrades.
$name = if ((Split-Path $base -Leaf) -eq 'VPN Tester') { 'VPN Tester - Network' } else { 'SimpleVPN - Network' }
$control = Join-Path $root 'control'
$private = Join-Path $root 'private'
$session = Join-Path $control 'session.json'
$arguments = '"' + $script + '"'

function Start-NetworkTask($task) {
    # Never accept the previous instance's control file as proof of startup.
    $before = if (Test-Path -LiteralPath $session) { [IO.File]::ReadAllText($session) }
    Start-ScheduledTask -InputObject $task
    for ($n = 0; $n -lt 100; $n++) {
        Start-Sleep -Milliseconds 200
        if ((Test-Path -LiteralPath $session) -and [IO.File]::ReadAllText($session) -ne $before) {
            return
        }
    }
    throw 'Network task failed to start'
}

function Stop-NetworkTask($task) {
    if ($task) {
        Stop-ScheduledTask -InputObject $task
        for ($n = 0; $n -lt 50; $n++) {
            $state = (Get-ScheduledTask -TaskName $name -TaskPath '\').State
            if ($state -notin 'Running','Queued') { break }
            Start-Sleep -Milliseconds 200
        }
        if ($state -in 'Running','Queued') { throw 'Network task failed to stop' }
    }

    # Stop an orphaned core only from this installation. Recheck paths by
    # process ID because the old worker may have exited during enumeration.
    $paths = @($exe,(Join-Path $root 'core\sing-box.exe'))
    if ($Mode -eq 'Remove') {
        $paths += (Join-Path $base 'SimpleVPN.exe')
        $paths += (Join-Path $base 'VPN Tester.exe')
    }
    $processes = Get-CimInstance Win32_Process | Where-Object { $_.ExecutablePath -in $paths }
    foreach ($proc in $processes) {
        $item = Get-Process -Id $proc.ProcessId -ErrorAction SilentlyContinue
        if ($item -and $item.Path -eq $proc.ExecutablePath -and !$item.HasExited) {
            $item.Kill()
            if (!$item.WaitForExit(5000)) { throw 'SimpleVPN worker did not exit' }
        }
    }
}

if ($Mode -ne 'Install') {
    $old = Get-ScheduledTask -TaskName $name -TaskPath '\' -ErrorAction SilentlyContinue
    if ($old -and (@($old.Actions).Count -ne 1 -or $old.Actions.Execute -ne $exe -or
                   $old.Actions.Arguments -ne $arguments -or $old.Actions.WorkingDirectory -ne $root)) {
        throw 'Unexpected SimpleVPN task action'
    }
    if ($Mode -eq 'Remove') {
        Stop-NetworkTask $old
        if ($old) { Unregister-ScheduledTask -InputObject $old -Confirm:$false }
        exit 0
    }

    # Upgrades retain the registered task, ACLs, subscription data, Node and
    # sing-box. Stage first so that interrupted extraction cannot stop the VPN.
    if (!$old -or $old.State -eq 'Disabled') { throw 'Network task missing or disabled' }
    $staging = Join-Path $root 'pending'
    $files = @(Get-ChildItem -LiteralPath $staging -File -Filter '*.js')
    if ('service.js' -notin $files.Name) { throw 'Missing staged service.js' }
    $updated = @()
    Stop-NetworkTask $old
    try {
        foreach ($file in $files) {
            $target = Join-Path $root $file.Name
            $backup = $null
            if ([IO.File]::Exists($target)) {
                $backup = $file.FullName + '.previous'
                [IO.File]::Replace($file.FullName, $target, $backup)
            } else {
                [IO.File]::Move($file.FullName, $target)
            }
            $updated += [PSCustomObject]@{ Target=$target; Source=$file.FullName; Backup=$backup }
        }
        Start-NetworkTask $old
    } catch {
        Stop-NetworkTask $old
        foreach ($entry in $updated) {
            if ($entry.Backup) {
                [IO.File]::Replace($entry.Backup, $entry.Target, $entry.Source)
            } else {
                [IO.File]::Move($entry.Target, $entry.Source)
            }
        }
        Start-NetworkTask $old
        throw
    }
    foreach ($entry in $updated) {
        if ($entry.Backup) { [IO.File]::Delete($entry.Backup) }
    }
    exit 0
}

# The desktop app runs as the interactive user. It can read the control token
# but has no write access to the scheduled task, its code or the settings file.
$identity = [Security.Principal.WindowsIdentity]::GetCurrent().User.Value
foreach ($dir in @($private,$control)) {
    $null = New-Item -ItemType Directory -Path $dir
    $grant = @('*S-1-5-18:(OI)(CI)F','*S-1-5-32-544:(OI)(CI)F')
    if ($dir -eq $control) { $grant += "*${identity}:(OI)(CI)RX" }
    & "$env:SystemRoot\System32\icacls.exe" $dir '/inheritance:r' '/grant:r' @grant
    if ($LASTEXITCODE -ne 0) { throw 'Could not restrict data permissions' }
}
$action = New-ScheduledTaskAction -Execute $exe -Argument $arguments -WorkingDirectory $root
$trigger = New-ScheduledTaskTrigger -AtStartup
$principal = New-ScheduledTaskPrincipal -UserId 'S-1-5-18' -LogonType ServiceAccount -RunLevel Highest
$settings = New-ScheduledTaskSettingsSet -ExecutionTimeLimit ([TimeSpan]::Zero) -AllowStartIfOnBatteries -DontStopIfGoingOnBatteries -RestartCount 50 -RestartInterval (New-TimeSpan -Minutes 1) -MultipleInstances IgnoreNew -StartWhenAvailable
$task = Register-ScheduledTask -TaskName $name -TaskPath '\' -Action $action -Trigger $trigger -Settings $settings -Principal $principal -Description 'SimpleVPN network controller. TUN starts only when requested or automation is enabled.'
Start-NetworkTask $task
