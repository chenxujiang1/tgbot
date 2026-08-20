@echo off
setlocal

rem Bypass applies only to this child PowerShell process. It does not change the
rem CurrentUser or LocalMachine execution policy.
"%SystemRoot%\System32\WindowsPowerShell\v1.0\powershell.exe" ^
  -NoLogo ^
  -NoProfile ^
  -ExecutionPolicy Bypass ^
  -File "%~dp0generate-android-release-key.ps1" %*

exit /b %ERRORLEVEL%
