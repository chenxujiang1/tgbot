[CmdletBinding()]
param(
    [string]$OutputDirectory,
    [string]$KeyAlias = "teleframe-release",
    [string]$DistinguishedName = "CN=TeleFrame, OU=Release, O=TeleFrame, L=Unknown, ST=Unknown, C=CN",
    [ValidateRange(9125, 36500)]
    [int]$ValidityDays = 10000,
    [switch]$CheckOnly
)

$ErrorActionPreference = "Stop"

$repositoryRoot = Split-Path -Parent $PSScriptRoot
if ([string]::IsNullOrWhiteSpace($OutputDirectory)) {
    $OutputDirectory = Join-Path $repositoryRoot ".release-secrets"
}

if ($KeyAlias -notmatch '^[A-Za-z0-9._-]+$') {
    throw "KeyAlias may contain only letters, numbers, '.', '_' and '-'."
}

$keytoolPath = $null
if (-not [string]::IsNullOrWhiteSpace($env:JAVA_HOME)) {
    $javaHomeKeytool = Join-Path $env:JAVA_HOME "bin\keytool.exe"
    if (Test-Path -LiteralPath $javaHomeKeytool -PathType Leaf) {
        $keytoolPath = $javaHomeKeytool
    }
}

if ($null -eq $keytoolPath) {
    $keytoolCommand = Get-Command keytool.exe -ErrorAction SilentlyContinue
    if ($null -ne $keytoolCommand) {
        $keytoolPath = $keytoolCommand.Source
    }
}

if ($null -eq $keytoolPath) {
    throw "keytool.exe was not found. Install JDK 17 and set JAVA_HOME first."
}

$resolvedOutputDirectory = [System.IO.Path]::GetFullPath($OutputDirectory)
$keystorePath = Join-Path $resolvedOutputDirectory "teleframe-release.jks"
$metadataPath = Join-Path $resolvedOutputDirectory "KEY_METADATA.txt"

if ($CheckOnly) {
    Write-Host "Android release-key environment check passed."
    Write-Host "keytool: $keytoolPath"
    Write-Host "output:  $resolvedOutputDirectory"
    Write-Host "alias:   $KeyAlias"
    exit 0
}

if (Test-Path -LiteralPath $keystorePath) {
    throw "Refusing to overwrite the existing release keystore: $keystorePath"
}

New-Item -ItemType Directory -Path $resolvedOutputDirectory -Force | Out-Null

Write-Host "Generating the TeleFrame Android release keystore."
Write-Host "Output: $keystorePath"
Write-Host "Alias:  $KeyAlias"
Write-Host ""
Write-Host "keytool will ask for the keystore password. Use a strong password and save it in a password manager."
Write-Host "When asked for the key password, press Enter to reuse the keystore password."

$keytoolArguments = @(
    "-genkeypair",
    "-v",
    "-keystore", $keystorePath,
    "-storetype", "JKS",
    "-alias", $KeyAlias,
    "-keyalg", "RSA",
    "-keysize", "4096",
    "-sigalg", "SHA256withRSA",
    "-validity", $ValidityDays.ToString(),
    "-dname", $DistinguishedName
)

& $keytoolPath @keytoolArguments
if ($LASTEXITCODE -ne 0) {
    throw "keytool failed with exit code $LASTEXITCODE."
}

$keystoreHash = (Get-FileHash -LiteralPath $keystorePath -Algorithm SHA256).Hash
$createdAt = (Get-Date).ToString("o")
$metadata = @"
TeleFrame Android release key metadata

Created: $createdAt
Keystore: teleframe-release.jks
Alias: $KeyAlias
Validity days: $ValidityDays
Certificate DN: $DistinguishedName
Keystore SHA-256: $keystoreHash

This file does not contain passwords. Keep the keystore and passwords backed up separately.
Every public TeleFrame APK update must use the same application signing key.
"@
$metadata | Set-Content -LiteralPath $metadataPath -Encoding UTF8

Write-Host ""
Write-Host "Release keystore generated successfully."
Write-Host "Keystore SHA-256: $keystoreHash"
Write-Host "Metadata: $metadataPath"
Write-Warning "Back up the keystore and its passwords now. Losing the key prevents future APK upgrades."
