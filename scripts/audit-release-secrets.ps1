[CmdletBinding()]
param()

$ErrorActionPreference = "Stop"

$repositoryRoot = Split-Path -Parent $PSScriptRoot
$trackedFiles = @(& git -C $repositoryRoot ls-files --cached --others --exclude-standard)
if ($LASTEXITCODE -ne 0) {
    throw "Unable to enumerate tracked Git files."
}

$violations = New-Object System.Collections.Generic.List[string]
$forbiddenTrackedPatterns = @(
    '(?i)(^|/)(\.release-secrets|release-artifacts)(/|$)',
    '(?i)(^|/)(src-tauri/(target|gen))(/|$)',
    '(?i)(^|/)LOCAL_DEVELOPMENT_PLAN\.md$',
    '(?i)\.(jks|keystore|p12|pfx|pem|key|apk|aab|db|db-shm|db-wal)$'
)

foreach ($relativePath in $trackedFiles) {
    $normalizedPath = $relativePath.Replace('\', '/')
    foreach ($pattern in $forbiddenTrackedPatterns) {
        if ($normalizedPath -match $pattern) {
            $violations.Add("forbidden tracked artifact: $normalizedPath")
            break
        }
    }
}

$telegramTokenPattern = '(?<![A-Za-z0-9_-])\d{6,12}:[A-Za-z0-9_-]{30,}(?![A-Za-z0-9_-])'
$privateKeyPattern = '-----BEGIN (?:RSA |EC |OPENSSH )?PRIVATE KEY-----'
$scanExtensions = @(
    '.cmd', '.conf', '.css', '.csv', '.html', '.ini', '.js', '.json', '.jsx', '.kt',
    '.kts', '.lock', '.md', '.mjs', '.properties', '.ps1', '.rs', '.toml',
    '.ts', '.tsx', '.txt', '.yaml', '.yml'
)

foreach ($relativePath in $trackedFiles) {
    $absolutePath = Join-Path $repositoryRoot $relativePath
    if (-not (Test-Path -LiteralPath $absolutePath -PathType Leaf)) {
        continue
    }
    $extension = [System.IO.Path]::GetExtension($absolutePath).ToLowerInvariant()
    if ($scanExtensions -notcontains $extension) {
        continue
    }
    if ((Get-Item -LiteralPath $absolutePath).Length -gt 5MB) {
        continue
    }
    $content = [System.IO.File]::ReadAllText($absolutePath)
    if ([regex]::IsMatch($content, $telegramTokenPattern)) {
        $violations.Add("possible Telegram Bot token: $relativePath")
    }
    if ([regex]::IsMatch($content, $privateKeyPattern)) {
        $violations.Add("private-key material: $relativePath")
    }
}

$requiredIgnoredPaths = @(
    '.release-secrets/teleframe-release.jks',
    'release-artifacts/android/TeleFrame-release.apk',
    'LOCAL_DEVELOPMENT_PLAN.md',
    'src-tauri/target/release/example.exe',
    'src-tauri/gen/android/app-release.apk'
)

foreach ($path in $requiredIgnoredPaths) {
    & git -C $repositoryRoot check-ignore --quiet -- $path
    if ($LASTEXITCODE -ne 0) {
        $violations.Add("required ignore rule missing: $path")
    }
}

if ($violations.Count -gt 0) {
    Write-Error ("Release secret audit failed:`n - " + ($violations -join "`n - "))
    exit 1
}

Write-Host "Release secret audit passed."
Write-Host "Tracked and unignored candidate files checked: $($trackedFiles.Count)"
Write-Host "No tracked release keys, packages, databases, private-key blocks, or Telegram Bot tokens were detected."
