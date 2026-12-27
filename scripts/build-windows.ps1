# Run with PowerShell 7 on Windows after preparing scripts/windows-devices.
# An explicit test build can never write to the release directory.
param([switch]$TestBuild)
$ErrorActionPreference = 'Stop'
if (!$IsWindows -or [Runtime.InteropServices.RuntimeInformation]::ProcessArchitecture -ne 'X64') {
    throw 'Build the Windows installer on Windows x64.'
}
Set-Location (Resolve-Path (Join-Path $PSScriptRoot '..'))
$version = (Get-Content -Raw 'src-tauri/tauri.conf.json' | ConvertFrom-Json).version
$target = if ($env:CARGO_TARGET_DIR) { $env:CARGO_TARGET_DIR } else { 'target' }
# Tauri runs Cargo from src-tauri, while PowerShell resolves paths from the workspace.
$target = $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($target)
$env:CARGO_TARGET_DIR = $target
$nsis = Join-Path $target 'release/bundle/nsis'
$folder = if ($TestBuild) { 'windows-test' } else { 'release-assets' }
$assets = Join-Path $target $folder
New-Item -ItemType Directory -Force -Path $assets | Out-Null
$filename = "Pulse-Desktop-$version-windows-x64-setup.exe"
$output = Join-Path $assets $filename
$buildArgs = @('run','tauri','--','build','--bundles','nsis')
if (!$TestBuild) {
    $thumbprint = $env:WINDOWS_CERTIFICATE_THUMBPRINT
    $timestamp = $env:WINDOWS_TIMESTAMP_URL
    if ($thumbprint -notmatch '^[a-fA-F0-9]{40}$' -or $timestamp -notmatch '^https?://\S+$') {
        throw 'Set WINDOWS_CERTIFICATE_THUMBPRINT and WINDOWS_TIMESTAMP_URL for your signing provider.'
    }
    $certificate = Get-Item "Cert:\CurrentUser\My\$thumbprint"
    if (!$certificate.HasPrivateKey -or $certificate.NotAfter -lt (Get-Date)) {
        throw 'Select a valid signing certificate with its key available.'
    }
    $config = Join-Path (Resolve-Path $assets) 'windows-sign.json'
    @{ bundle = @{ windows = @{
        certificateThumbprint = $thumbprint
        digestAlgorithm = 'sha256'
        timestampUrl = $timestamp
        tsp = $true
    } } } | ConvertTo-Json -Depth 4 | Set-Content -Encoding utf8NoBOM $config
    $buildArgs += @('--config', $config)
}
# Do not accept a previously cached installer, even when rebuilding the same version.
$started = [DateTime]::UtcNow
$buildArgs += @('--', '--locked')
& npm.cmd @buildArgs
if ($LASTEXITCODE -ne 0) { throw 'Tauri failed to build the installer.' }
$installers = @(Get-ChildItem "$nsis/*-setup.exe" | Where-Object { $_.LastWriteTimeUtc -ge $started })
if ($installers.Count -ne 1) { throw 'Expected one freshly built NSIS installer.' }
if (!$TestBuild) {
    foreach ($binary in @((Join-Path $target 'release/pulse-desktop.exe'), $installers[0].FullName)) {
        $signature = Get-AuthenticodeSignature -LiteralPath $binary
        if ($signature.Status -ne 'Valid' -or $signature.SignerCertificate.Thumbprint -ne $thumbprint -or !$signature.TimeStamperCertificate) {
            throw "Expected a valid publisher signature and timestamp on $binary"
        }
    }
}
Copy-Item -LiteralPath $installers[0].FullName -Destination $output
$hash = (Get-FileHash -Algorithm SHA256 -LiteralPath $output).Hash.ToLowerInvariant()
# A Unix newline also lets macOS shasum verify a download without renaming the file.
[IO.File]::WriteAllText("$output.sha256", "$hash  $filename`n", [Text.Encoding]::ASCII)
Write-Host "Verified installer output at $output"
