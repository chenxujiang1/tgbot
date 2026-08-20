[CmdletBinding()]
param(
    [string]$SdkRoot = $(if ($env:ANDROID_HOME) { $env:ANDROID_HOME } else { "D:\DevTools\Android\Sdk" }),
    [string]$AvdHome = $(if ($env:ANDROID_AVD_HOME) { $env:ANDROID_AVD_HOME } else { "D:\DevTools\Android\Avd" }),
    [string]$AvdName = "TeleFrame_API35",
    [string]$Serial = "emulator-5554",
    [string]$PackageName = "com.teleframe.inbox",
    [string]$ApkPath = "",
    [switch]$SkipInstall,
    [switch]$SkipNetworkToggle
)

$ErrorActionPreference = "Stop"
$ProgressPreference = "SilentlyContinue"

$adb = Join-Path $SdkRoot "platform-tools\adb.exe"
$emulator = Join-Path $SdkRoot "emulator\emulator.exe"
$repoRoot = Split-Path -Parent $PSScriptRoot
if (-not $ApkPath) {
    $ApkPath = Join-Path $repoRoot "src-tauri\gen\android\app\build\outputs\apk\x86_64\release\teleframe-0.1.0-x86_64-emulator-tested.apk"
}

function Assert-File([string]$Path, [string]$Label) {
    if (-not (Test-Path -LiteralPath $Path -PathType Leaf)) {
        throw "$Label not found: $Path"
    }
}

function Invoke-Adb {
    param(
        [Parameter(ValueFromRemainingArguments = $true)]
        [string[]]$Arguments,
        [switch]$AllowFailure
    )
    $previousPreference = $ErrorActionPreference
    $ErrorActionPreference = "Continue"
    try {
        $output = & $adb -s $Serial @Arguments 2>&1
        $exitCode = $LASTEXITCODE
    }
    finally {
        $ErrorActionPreference = $previousPreference
    }
    if (-not $AllowFailure -and $exitCode -ne 0) {
        throw "adb failed ($exitCode): adb -s $Serial $($Arguments -join ' ')`n$output"
    }
    return @($output)
}

function Get-PackageDump {
    return (Invoke-Adb shell dumpsys package $PackageName) -join "`n"
}

function Get-NotificationPermission([string]$Dump) {
    $match = [regex]::Match($Dump, "android\.permission\.POST_NOTIFICATIONS:\s+granted=(true|false)")
    if ($match.Success) { return $match.Groups[1].Value }
    return "unavailable"
}

function Get-AppPid {
    $value = (Invoke-Adb -AllowFailure shell pidof $PackageName) -join ""
    return $value.Trim()
}

function Start-App {
    Invoke-Adb -Arguments @("shell", "monkey", "-p", $PackageName, "-c", "android.intent.category.LAUNCHER", "1") | Out-Null
    $deadline = (Get-Date).AddSeconds(20)
    do {
        $pidValue = Get-AppPid
        if ($pidValue) { break }
        Start-Sleep -Seconds 1
    } while ((Get-Date) -lt $deadline)
    if (-not $pidValue) { throw "Application did not start: $PackageName" }
    return $pidValue
}

function Wait-ForBoot([int]$TimeoutSeconds = 180) {
    $deadline = (Get-Date).AddSeconds($TimeoutSeconds)
    do {
        $devices = & $adb devices 2>&1
        if (($devices -join "`n") -match "(?m)^$([regex]::Escape($Serial))\s+device") {
            $boot = (Invoke-Adb -AllowFailure shell getprop sys.boot_completed) -join ""
            if ($boot.Trim() -eq "1") { return }
        }
        Start-Sleep -Seconds 3
    } while ((Get-Date) -lt $deadline)
    throw "Emulator did not finish booting within $TimeoutSeconds seconds: $Serial"
}

function Wait-ForValidatedNetwork([int]$TimeoutSeconds = 60) {
    $deadline = (Get-Date).AddSeconds($TimeoutSeconds)
    do {
        $dump = (Invoke-Adb -AllowFailure shell dumpsys connectivity) -join "`n"
        if ($dump -match "WIFI CONNECTED" -and $dump -match "IS_VALIDATED") { return }
        Start-Sleep -Seconds 3
    } while ((Get-Date) -lt $deadline)
    throw "Emulator network did not become validated within $TimeoutSeconds seconds"
}

Assert-File $adb "adb"
Assert-File $emulator "Android emulator"

$deviceList = (& $adb devices 2>&1) -join "`n"
if ($deviceList -notmatch "(?m)^$([regex]::Escape($Serial))\s+device") {
    $avdConfig = Join-Path $AvdHome "$AvdName.avd\config.ini"
    Assert-File $avdConfig "AVD configuration"
    $env:ANDROID_AVD_HOME = $AvdHome
    $logDir = Join-Path ([System.IO.Path]::GetTempPath()) "teleframe-emulator"
    New-Item -ItemType Directory -Path $logDir -Force | Out-Null
    $stdout = Join-Path $logDir "stdout.log"
    $stderr = Join-Path $logDir "stderr.log"
    Start-Process -FilePath $emulator `
        -ArgumentList @("-avd", $AvdName, "-port", "5554", "-no-window", "-no-snapshot", "-no-boot-anim", "-no-audio") `
        -RedirectStandardOutput $stdout -RedirectStandardError $stderr -WindowStyle Hidden | Out-Null
}

Wait-ForBoot
Wait-ForValidatedNetwork

$packageBefore = (Invoke-Adb -AllowFailure shell dumpsys package $PackageName) -join "`n"
$permissionBefore = Get-NotificationPermission $packageBefore
$firstInstallBefore = [regex]::Match($packageBefore, "firstInstallTime=([^\r\n]+)").Groups[1].Value.Trim()

if (-not $SkipInstall) {
    Assert-File $ApkPath "APK"
    $previousPreference = $ErrorActionPreference
    $ErrorActionPreference = "Continue"
    try {
        $installOutput = & $adb -s $Serial install -r $ApkPath 2>&1
        $installExitCode = $LASTEXITCODE
    }
    finally {
        $ErrorActionPreference = $previousPreference
    }
    if ($installExitCode -ne 0 -or ($installOutput -join "`n") -notmatch "Success") {
        throw "APK upgrade install failed:`n$installOutput"
    }
}

$packageAfter = Get-PackageDump
$permissionAfter = Get-NotificationPermission $packageAfter
$firstInstallAfter = [regex]::Match($packageAfter, "firstInstallTime=([^\r\n]+)").Groups[1].Value.Trim()
if ($firstInstallBefore -and $firstInstallAfter -and $firstInstallBefore -ne $firstInstallAfter) {
    throw "Upgrade install replaced application data (firstInstallTime changed)"
}
if ($permissionBefore -ne "unavailable" -and $permissionBefore -ne $permissionAfter) {
    throw "Notification permission changed during upgrade: $permissionBefore -> $permissionAfter"
}

Invoke-Adb -Arguments @("logcat", "-c") | Out-Null
$initialPid = Start-App
Invoke-Adb shell input keyevent KEYCODE_HOME | Out-Null
Start-Sleep -Seconds 2
$homePid = Get-AppPid
if ($homePid -ne $initialPid) { throw "Application process changed after Home: $initialPid -> $homePid" }
$resumePid = Start-App
if ($resumePid -ne $initialPid) { throw "Application process changed after resume: $initialPid -> $resumePid" }

Invoke-Adb shell am force-stop $PackageName | Out-Null
Start-Sleep -Seconds 1
if (Get-AppPid) { throw "Application process survived force-stop" }
$restartPid = Start-App

if (-not $SkipNetworkToggle) {
    try {
        Invoke-Adb shell svc wifi disable | Out-Null
        Invoke-Adb shell svc data disable | Out-Null
        Start-Sleep -Seconds 3
        if (-not (Get-AppPid)) { throw "Application exited while network was disabled" }
    }
    finally {
        Invoke-Adb -AllowFailure shell svc data enable | Out-Null
        Invoke-Adb -AllowFailure shell svc wifi enable | Out-Null
    }
    Wait-ForValidatedNetwork
}

# This validates that the system document provider needed by Android Content URI
# selection is available. Reading a selected URI through TeleFrame still requires
# an actual conversation and is part of the token-backed end-to-end matrix.
Invoke-Adb -Arguments @(
    "shell", "am", "start",
    "-n", "com.google.android.documentsui/com.android.documentsui.picker.PickActivity",
    "-a", "android.intent.action.OPEN_DOCUMENT",
    "-c", "android.intent.category.OPENABLE",
    "-t", "application/octet-stream"
) | Out-Null
Start-Sleep -Seconds 2
$windowDump = (Invoke-Adb shell dumpsys window) -join "`n"
$documentProviderAvailable = $windowDump -match "DocumentsActivity|documentsui"
Invoke-Adb shell input keyevent KEYCODE_BACK | Out-Null
if (-not $documentProviderAvailable) { throw "Android system document provider did not open" }

$crashLog = (Invoke-Adb -Arguments @("logcat", "-d", "-v", "brief")) -join "`n"
$crashPattern = "FATAL EXCEPTION|Fatal signal|SIGABRT|Rust panicked|Failed to setup app|Process $([regex]::Escape($PackageName)).*has died"
if ($crashLog -match $crashPattern) {
    $matches = $crashLog -split "`r?`n" | Select-String -Pattern $crashPattern
    throw "Crash signature found in logcat:`n$($matches -join "`n")"
}

[pscustomobject]@{
    Result = "PASS"
    Serial = $Serial
    Avd = $AvdName
    Package = $PackageName
    UpgradeDataPreserved = [bool]($firstInstallBefore -and $firstInstallBefore -eq $firstInstallAfter)
    NotificationPermission = $permissionAfter
    HomeResumePidStable = $true
    ForceStopRestartPid = $restartPid
    NetworkValidated = $true
    DocumentProviderAvailable = $documentProviderAvailable
    TokenBackedContentUriTest = "NOT_RUN"
}
