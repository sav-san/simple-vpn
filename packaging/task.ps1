param([ValidateSet("Install","Remove")][string]$Mode)
$ErrorActionPreference = 'Stop'
$name = 'VPN Tester - Network'
$root = $PSScriptRoot
$exe = Join-Path $root 'node.exe'
$script = Join-Path $root 'service.js'
$base = Split-Path $root -Parent
$control = Join-Path $root 'control'
$private = Join-Path $root 'private'

if ($Mode -eq 'Remove') {
    $old = Get-ScheduledTask -TaskName $name -TaskPath '\' -ErrorAction SilentlyContinue
    if ($old -and ($old.Actions.Execute -eq $exe)) {
        Stop-ScheduledTask -InputObject $old
        Unregister-ScheduledTask -InputObject $old -Confirm:$false
    }
    # Only processes from this fixed installation directory.
    foreach ($path in @($exe,(Join-Path $root 'core\sing-box.exe'),(Join-Path $base 'VPN Tester.exe'))) {
        $p = Get-CimInstance Win32_Process | Where-Object { $_.ExecutablePath -eq $path }
        foreach ($proc in $p) {
            $item = Get-Process -Id $proc.ProcessId -ErrorAction SilentlyContinue
            if ($item -and $item.Path -eq $path) { $item.Kill(); $null = $item.WaitForExit(5000) }
        }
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
$action = New-ScheduledTaskAction -Execute $exe -Argument ('"' + $script + '"') -WorkingDirectory $root
$trigger = New-ScheduledTaskTrigger -AtStartup
$principal = New-ScheduledTaskPrincipal -UserId 'S-1-5-18' -LogonType ServiceAccount -RunLevel Highest
$settings = New-ScheduledTaskSettingsSet -ExecutionTimeLimit ([TimeSpan]::Zero) -AllowStartIfOnBatteries -DontStopIfGoingOnBatteries -RestartCount 50 -RestartInterval (New-TimeSpan -Minutes 1) -MultipleInstances IgnoreNew -StartWhenAvailable
$task = Register-ScheduledTask -TaskName $name -TaskPath '\' -Action $action -Trigger $trigger -Settings $settings -Principal $principal -Description 'VPN Tester network controller. TUN starts only when requested or automation is enabled.'
Start-ScheduledTask -InputObject $task
for ($n = 0; $n -lt 100; $n++) {
    Start-Sleep -Milliseconds 200
    if (Test-Path (Join-Path $control 'session.json')) { exit 0 }
}
throw 'Network task failed to start'
