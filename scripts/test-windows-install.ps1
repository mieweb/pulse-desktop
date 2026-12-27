# Exercise NSIS on an ephemeral Windows runner only. Never replace a developer's installation.
$ErrorActionPreference = 'Stop'
if ($env:RUNNER_ENVIRONMENT -ne 'github-hosted') { throw 'Only run on a disposable hosted Windows runner.' }
$installers = @(Get-ChildItem 'target/windows-test/*-setup.exe')
if ($installers.Count -ne 1) { throw 'Expected exactly one NSIS installer.' }
$folder = Join-Path $env:RUNNER_TEMP ('pulse-install-' + [guid]::NewGuid())
$installer = Start-Process $installers[0].FullName -ArgumentList "/S /D=$folder" -PassThru -Wait
if ($installer.ExitCode -ne 0) { throw "NSIS failed with exit code $($installer.ExitCode)" }
foreach ($name in 'pulse-desktop.exe', 'windows-devices/node.exe', 'windows-devices/devices.cjs', 'windows-devices/Third Party Notices.txt') {
    $path = Join-Path $folder $name
    if (!(Test-Path -LiteralPath $path -PathType Leaf)) { throw "Missing installed file $name" }
}
# Drive the actual installed helper over its private pipe using an empty test profile.
$profileDir = Join-Path $env:RUNNER_TEMP ('pulse-device-check-' + [guid]::NewGuid())
New-Item -Path $profileDir -ItemType Directory | Out-Null
$request = @{ root = $profileDir; key = @(0..31); networks = @() } | ConvertTo-Json -Compress
$reply = @($request | & "$folder/windows-devices/node.exe" "$folder/windows-devices/devices.cjs")
if ($LASTEXITCODE -ne 0 -or !$reply.Count) { throw 'Installed device service failed to start.' }
$state = ($reply[0] | ConvertFrom-Json).deviceState
if ($state.phase -ne 'idle' -or $state.error -or $state.devices.Count) {
    throw 'Installed device service could not open a fresh profile.'
}
# WebView2 may create a window before the app's setup callback starts the helper.
# Keep checking the installed child until startup has completed, then verify it stays up.
$log = Join-Path $profileDir 'startup.log'
$err = Join-Path $profileDir 'startup.err'
$expected = [IO.Path]::GetFullPath((Join-Path $folder 'windows-devices\node.exe'))
$process = Start-Process "$folder/pulse-desktop.exe" -PassThru -RedirectStandardOutput $log -RedirectStandardError $err
try {
    $started = $false
    for ($i = 0; $i -lt 45; $i++) {
        $process.Refresh()
        if ($process.HasExited) { throw "Pulse exited during startup ($($process.ExitCode))." }
        if ($process.MainWindowHandle -ne 0) {
            $helper = Get-CimInstance Win32_Process -Filter "ParentProcessId=$($process.Id) AND Name='node.exe'"
            if ($helper -and $helper.ExecutablePath) {
                $actual = $helper.ExecutablePath -replace '^\\\\\?\\', ''
                if ($actual -ne $expected) { throw "Unexpected helper path $actual" }
                if (Select-String -Quiet -SimpleMatch 'My Devices ready' -Path $log) {
                    $started = $true
                    break
                }
            }
        }
        Start-Sleep -Seconds 1
    }
    if (!$started) { throw 'Pulse never opened its window with a ready My Devices helper.' }
    Start-Sleep -Seconds 3
    if ($process.HasExited -or !(Get-Process -Id $helper.ProcessId -ErrorAction SilentlyContinue)) {
        throw 'Pulse did not keep the bundled My Devices helper running.'
    }
    Write-Host 'Installed Pulse opened a window and received state from its bundled My Devices helper.'
} finally {
    if (!$process.HasExited) { Stop-Process -Id $process.Id }
    Get-Content -LiteralPath $log, $err | Select-String -SimpleMatch 'My Devices', 'panicked at', 'global shortcut'
}
