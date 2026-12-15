#!/usr/bin/env pwsh
# Build (and optionally run) the Fokus Android debug/release APK with cargo-apk2.
# Requirements: Rust + Android targets, cargo-apk2 1.6+, Android SDK platform 35,
# NDK r30 or newer (Slint 1.19's prebuilt Skia requires NDK r30+; r27c links but crashes at startup).
param(
    [ValidateSet('x86_64', 'arm64', 'armv7')]
    [string]$Abi = 'x86_64',
    [switch]$Release,
    [switch]$Run,
    [string]$AndroidSdk,
    [string]$AndroidNdk,
    [string]$Device,
    # Optional local-only feedback inbox injection (never stored in the repo).
    # Defaults to the public placeholder feedback@example.com when empty.
    [string]$FeedbackEmail = $env:FOKUS_FEEDBACK_EMAIL
)

$ErrorActionPreference = 'Stop'

$appRoot = Split-Path -Parent $PSScriptRoot

function Get-NdkRevision {
    param([string]$Path)
    $props = Join-Path $Path 'source.properties'
    if (-not (Test-Path $props)) { return $null }
    $revLine = Get-Content $props | Where-Object { $_ -match '^Pkg\.Revision\s*=' } | Select-Object -First 1
    if (-not $revLine) { return $null }
    $rev = ($revLine -split '=', 2)[1].Trim()
    $major = 0
    if ($rev -match '^(\d+)') { $major = [int]$Matches[1] }
    return [pscustomobject]@{ Path = $Path; Revision = $rev; Major = $major }
}

# Resolve the Android SDK root. The SDK must contain platforms/android-35.
$sdkCandidates = @()
if ($AndroidSdk) { $sdkCandidates += $AndroidSdk }
$sdkCandidates += @($env:ANDROID_SDK_ROOT, $env:ANDROID_HOME, (Join-Path $env:LOCALAPPDATA 'Android\Sdk'))
$sdk = $sdkCandidates | Where-Object { $_ -and (Test-Path (Join-Path $_ 'platforms\android-35\android.jar')) } | Select-Object -First 1
if (-not $sdk) {
    throw "Android SDK with platforms/android-35 not found. Pass -AndroidSdk <sdk-root> or set ANDROID_SDK_ROOT."
}
$sdk = (Resolve-Path $sdk).Path

# Resolve a usable NDK r30+ (prefer the newest available).
$ndkCandidates = @()
if ($AndroidNdk) { $ndkCandidates += $AndroidNdk }
$ndkCandidates += @($env:ANDROID_NDK_ROOT, $env:ANDROID_NDK_HOME)
foreach ($parent in @((Join-Path $sdk 'ndk'), 'C:\Android\ndk')) {
    if (Test-Path $parent) {
        $ndkCandidates += (Get-ChildItem $parent -Directory -ErrorAction SilentlyContinue | ForEach-Object { $_.FullName })
    }
}
$ndk = $ndkCandidates |
    Where-Object { $_ -and (Test-Path $_) } |
    ForEach-Object { Get-NdkRevision -Path $_ } |
    Where-Object { $_ -and $_.Major -ge 30 } |
    Sort-Object Major -Descending |
    Select-Object -First 1
if (-not $ndk) {
    throw "No NDK r30+ found. Slint 1.19.1's prebuilt Skia requires NDK r30 or newer. Install NDK r30 and pass -AndroidNdk <path> or set ANDROID_NDK_ROOT."
}

$target = switch ($Abi) {
    'x86_64' { 'x86_64-linux-android' }
    'arm64'  { 'aarch64-linux-android' }
    'armv7'  { 'armv7-linux-androideabi' }
}

$installed = & rustup target list --installed 2>$null
if ($installed -notcontains $target) {
    throw "Rust target $target is not installed. Run: rustup target add $target"
}

$env:ANDROID_HOME = $sdk
$env:ANDROID_SDK_ROOT = $sdk
$env:ANDROID_NDK_HOME = $ndk.Path
$env:ANDROID_NDK_ROOT = $ndk.Path
if ($FeedbackEmail) {
    $env:FOKUS_FEEDBACK_EMAIL = $FeedbackEmail
}

Write-Host "Fokus Android build"
Write-Host "  SDK : $sdk"
Write-Host "  NDK : $($ndk.Path) (r$($ndk.Major), $($ndk.Revision))"
Write-Host "  ABI : $Abi ($target)"
Write-Host "  Mode: $(if ($Release) { 'release' } else { 'debug' })"
Write-Host "  Feedback inbox: $(if ($FeedbackEmail) { 'injected from local config' } else { 'public placeholder' })"

Push-Location $appRoot
try {
    $cargoArgs = @('apk2') + $(if ($Run) { @('run') } else { @('build') }) + @('--target', $target, '--lib')
    if ($Release) { $cargoArgs += '--release' }
    if ($Run) {
        $cargoArgs += '--no-logcat'
        if ($Device) { $cargoArgs += @('--device', $Device) }
    }
    # cargo writes progress to stderr; Windows PowerShell 5.1 treats that as a
    # terminating error when ErrorActionPreference is Stop. Temporarily relax it
    # and rely on the process exit code instead.
    $previousErrorAction = $ErrorActionPreference
    $ErrorActionPreference = 'Continue'
    try {
        & cargo @cargoArgs
        $cargoExit = $LASTEXITCODE
    }
    finally {
        $ErrorActionPreference = $previousErrorAction
    }
    if ($cargoExit -ne 0) {
        throw "cargo apk2 failed with exit code $cargoExit"
    }
    $profileDir = if ($Release) { 'release' } else { 'debug' }
    Write-Host "APK: $(Join-Path $appRoot "target\$profileDir\apk\fokus.apk")"
}
finally {
    Pop-Location
}
