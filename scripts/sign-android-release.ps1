[CmdletBinding()]
param(
    [string]$InputApk,
    [string]$KeystorePath,
    [string]$KeyAlias = "teleframe-release",
    [string]$OutputDirectory,
    [switch]$CheckOnly
)

$ErrorActionPreference = "Stop"

$repositoryRoot = Split-Path -Parent $PSScriptRoot
$tauriConfigPath = Join-Path $repositoryRoot "src-tauri\tauri.conf.json"
$tauriConfig = Get-Content -LiteralPath $tauriConfigPath -Raw -Encoding UTF8 | ConvertFrom-Json
$version = [string]$tauriConfig.version

if ([string]::IsNullOrWhiteSpace($InputApk)) {
    $InputApk = Join-Path $repositoryRoot "src-tauri\gen\android\app\build\outputs\apk\arm64\release\app-arm64-release-unsigned.apk"
}
if ([string]::IsNullOrWhiteSpace($KeystorePath)) {
    $KeystorePath = Join-Path $repositoryRoot ".release-secrets\teleframe-release.jks"
}
if ([string]::IsNullOrWhiteSpace($OutputDirectory)) {
    $OutputDirectory = Join-Path $repositoryRoot "release-artifacts\android"
}

$resolvedInputApk = [System.IO.Path]::GetFullPath($InputApk)
$resolvedKeystorePath = [System.IO.Path]::GetFullPath($KeystorePath)
$resolvedOutputDirectory = [System.IO.Path]::GetFullPath($OutputDirectory)

if (-not (Test-Path -LiteralPath $resolvedInputApk -PathType Leaf)) {
    throw "Unsigned APK not found: $resolvedInputApk"
}
if (-not (Test-Path -LiteralPath $resolvedKeystorePath -PathType Leaf)) {
    throw "Release keystore not found: $resolvedKeystorePath"
}
if ($KeyAlias -notmatch '^[A-Za-z0-9._-]+$') {
    throw "KeyAlias may contain only letters, numbers, '.', '_' and '-'."
}
if ([string]::IsNullOrWhiteSpace($env:ANDROID_HOME)) {
    throw "ANDROID_HOME is not set."
}

$buildToolsRoot = Join-Path $env:ANDROID_HOME "build-tools"
$buildTools = Get-ChildItem -LiteralPath $buildToolsRoot -Directory |
    Where-Object {
        (Test-Path -LiteralPath (Join-Path $_.FullName "zipalign.exe")) -and
        (Test-Path -LiteralPath (Join-Path $_.FullName "apksigner.bat"))
    } |
    Sort-Object Name -Descending |
    Select-Object -First 1

if ($null -eq $buildTools) {
    throw "No Android Build Tools installation containing zipalign and apksigner was found."
}

$zipalignPath = Join-Path $buildTools.FullName "zipalign.exe"
$apksignerPath = Join-Path $buildTools.FullName "apksigner.bat"
$aaptPath = Join-Path $buildTools.FullName "aapt.exe"
$outputApk = Join-Path $resolvedOutputDirectory "TeleFrame-$version-android-arm64.apk"
$alignedApk = Join-Path $resolvedOutputDirectory ".TeleFrame-$version-android-arm64-aligned.apk"
$checksumPath = "$outputApk.sha256"
$expectedCertificateSha256 = "21209985EAAA112C9658E78B73303658E384B0FB2717CED13C4F1C5F730DE1CE"

$badging = (& $aaptPath dump badging $resolvedInputApk 2>&1) -join "`n"
if ($LASTEXITCODE -ne 0) {
    throw "aapt could not inspect the unsigned APK."
}
$expectedPackage = [string]$tauriConfig.identifier
if ($badging -notmatch "package: name='$([regex]::Escape($expectedPackage))'") {
    throw "The APK package name does not match $expectedPackage."
}
if ($badging -notmatch "versionName='$([regex]::Escape($version))'") {
    throw "The APK version does not match $version."
}

Add-Type -AssemblyName System.IO.Compression.FileSystem
$apkArchive = [System.IO.Compression.ZipFile]::OpenRead($resolvedInputApk)
try {
    $requiredLegalEntries = @(
        "assets/licenses/LICENSE",
        "assets/licenses/PRIVACY.md",
        "assets/licenses/THIRD_PARTY_NPM_LICENSES.csv",
        "assets/licenses/THIRD_PARTY_RUST_ANDROID_LICENSES.html",
        "assets/licenses/THIRD_PARTY_RUST_WINDOWS_LICENSES.html"
    )
    foreach ($entryName in $requiredLegalEntries) {
        if ($null -eq $apkArchive.GetEntry($entryName)) {
            throw "The APK is missing required legal resource: $entryName"
        }
    }

    $nativeEntry = $apkArchive.GetEntry("lib/arm64-v8a/libteleframe_lib.so")
    if ($null -eq $nativeEntry) {
        throw "The APK does not contain the ARM64 TeleFrame native library."
    }
    $unexpectedNativeEntries = @($apkArchive.Entries | Where-Object {
        $_.FullName -match '^lib/(armeabi-v7a|x86|x86_64)/libteleframe_lib\.so$'
    })
    if ($unexpectedNativeEntries.Count -gt 0) {
        throw "The ARM64 release APK contains an unexpected TeleFrame native ABI."
    }
    $nativeStream = $nativeEntry.Open()
    try {
        $nativeBuffer = New-Object System.IO.MemoryStream
        $nativeStream.CopyTo($nativeBuffer)
        $nativeText = [System.Text.Encoding]::ASCII.GetString($nativeBuffer.ToArray())
        if ($nativeText.Contains("10.0.2.2:10808")) {
            throw "Refusing to sign an APK containing the local emulator Telegram proxy."
        }
    }
    finally {
        if ($null -ne $nativeBuffer) {
            $nativeBuffer.Dispose()
        }
        $nativeStream.Dispose()
    }
}
finally {
    $apkArchive.Dispose()
}

Write-Host "TeleFrame Android release signing"
Write-Host "Input:       $resolvedInputApk"
Write-Host "Keystore:    $resolvedKeystorePath"
Write-Host "Alias:       $KeyAlias"
Write-Host "Build Tools: $($buildTools.Name)"
Write-Host "Output:      $outputApk"

if ($CheckOnly) {
    Write-Host "Release signing environment check passed."
    exit 0
}

if (Test-Path -LiteralPath $outputApk) {
    throw "Refusing to overwrite an existing signed release: $outputApk"
}
if (Test-Path -LiteralPath $alignedApk) {
    throw "Remove the stale temporary aligned APK before retrying: $alignedApk"
}

New-Item -ItemType Directory -Path $resolvedOutputDirectory -Force | Out-Null

try {
    Write-Host "Aligning APK for 16 KiB native-library pages..."
    & $zipalignPath -P 16 -f -v 4 $resolvedInputApk $alignedApk
    if ($LASTEXITCODE -ne 0) {
        throw "zipalign failed with exit code $LASTEXITCODE."
    }

    Write-Host "Signing APK. Enter the keystore password when apksigner prompts."
    & $apksignerPath sign --ks $resolvedKeystorePath --ks-key-alias $KeyAlias --out $outputApk $alignedApk
    if ($LASTEXITCODE -ne 0) {
        throw "apksigner failed with exit code $LASTEXITCODE."
    }

    Write-Host "Verifying APK alignment..."
    & $zipalignPath -P 16 -c -v 4 $outputApk
    if ($LASTEXITCODE -ne 0) {
        throw "Signed APK alignment verification failed with exit code $LASTEXITCODE."
    }

    Write-Host "Verifying APK signature and certificate..."
    $verificationOutput = (& $apksignerPath verify --verbose --print-certs $outputApk 2>&1) -join "`n"
    if ($LASTEXITCODE -ne 0) {
        throw "APK signature verification failed with exit code $LASTEXITCODE."
    }
    Write-Host $verificationOutput
    $certificateMatch = [regex]::Match(
        $verificationOutput,
        '(?im)^Signer #1 certificate SHA-256 digest:\s*([0-9a-f]{64})\s*$'
    )
    if (-not $certificateMatch.Success) {
        throw "apksigner did not report the release certificate SHA-256 digest."
    }
    $actualCertificateSha256 = $certificateMatch.Groups[1].Value.ToUpperInvariant()
    if ($actualCertificateSha256 -ne $expectedCertificateSha256) {
        throw "The APK was signed with an unexpected certificate."
    }

    $apkHash = (Get-FileHash -LiteralPath $outputApk -Algorithm SHA256).Hash.ToLowerInvariant()
    "$apkHash  $([System.IO.Path]::GetFileName($outputApk))" |
        Set-Content -LiteralPath $checksumPath -Encoding ASCII

    Write-Host ""
    Write-Host "Signed release created successfully."
    Write-Host "APK:    $outputApk"
    Write-Host "SHA256: $apkHash"
    Write-Host "Digest: $checksumPath"
}
catch {
    if (Test-Path -LiteralPath $outputApk) {
        Remove-Item -LiteralPath $outputApk -Force
    }
    if (Test-Path -LiteralPath $checksumPath) {
        Remove-Item -LiteralPath $checksumPath -Force
    }
    throw
}
finally {
    if (Test-Path -LiteralPath $alignedApk) {
        Remove-Item -LiteralPath $alignedApk -Force
    }
}
