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
$process = Start-Process "$folder/pulse-desktop.exe" -PassThru
try {
    for ($i = 0; $i -lt 30; $i++) {
        $process.Refresh()
        if ($process.HasExited) { throw 'Pulse exited during startup.' }
        if ($process.MainWindowHandle -ne 0) { break }
        Start-Sleep -Seconds 1
    }
    if ($process.MainWindowHandle -eq 0) { throw 'Pulse never opened its window.' }
    Start-Sleep -Seconds 3
    $helper = Get-CimInstance Win32_Process -Filter "ParentProcessId=$($process.Id) AND Name='node.exe'"
    if ($helper.ExecutablePath -ne "$folder\windows-devices\node.exe") {
        throw 'Pulse did not keep the bundled My Devices helper running.'
    }
} finally {
    if (!$process.HasExited) { Stop-Process -Id $process.Id }
}
