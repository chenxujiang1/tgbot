@echo off
setlocal

rem Bypass applies only to this child process and does not modify system policy.
"%SystemRoot%\System32\WindowsPowerShell\v1.0\powershell.exe" ^
  -NoLogo ^
  -NoProfile ^
  -ExecutionPolicy Bypass ^
  -File "%~dp0sign-android-release.ps1" %*

exit /b %ERRORLEVEL%
