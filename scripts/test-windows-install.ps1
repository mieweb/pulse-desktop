# Exercise NSIS on an ephemeral Windows runner only. Never replace a developer's installation.
$ErrorActionPreference = 'Stop'
if ($env:RUNNER_ENVIRONMENT -ne 'github-hosted') { throw 'Only run on a disposable hosted Windows runner.' }
$installers = @(Get-ChildItem 'target/release/bundle/nsis/*-setup.exe')
if ($installers.Count -ne 1) { throw 'Expected exactly one NSIS installer.' }
$folder = Join-Path $env:RUNNER_TEMP ('pulse-install-' + [guid]::NewGuid())
$installer = Start-Process $installers[0].FullName -ArgumentList "/S /D=$folder" -PassThru -Wait
if ($installer.ExitCode -ne 0) { throw "NSIS failed with exit code $($installer.ExitCode)" }
foreach ($name in 'pulse-desktop.exe', 'windows-devices/node.exe', 'windows-devices/devices.cjs', 'windows-devices/Third Party Notices.txt') {
    $path = Join-Path $folder $name
    if (!(Test-Path -LiteralPath $path -PathType Leaf)) { throw "Missing installed file $name" }
}
& "$folder/windows-devices/node.exe" --check "$folder/windows-devices/devices.cjs"
if ($LASTEXITCODE -ne 0) { throw 'Installed device service failed its syntax check.' }
$process = Start-Process "$folder/pulse-desktop.exe" -PassThru
try {
    for ($i = 0; $i -lt 30; $i++) {
        $process.Refresh()
        if ($process.HasExited) { throw 'Pulse exited during startup.' }
        if ($process.MainWindowHandle -ne 0) { break }
        Start-Sleep -Seconds 1
    }
    if ($process.MainWindowHandle -eq 0) { throw 'Pulse never opened its window.' }
} finally {
    if (!$process.HasExited) { Stop-Process -Id $process.Id }
}
