@echo off
rem LemonTea Video Tool GPU check 2 (DirectX 12 pictures). Runs tools\check_fx.ps1 and writes RESULT_FX.txt in this folder.
cd /d "%~dp0"
"%SystemRoot%\System32\WindowsPowerShell\v1.0\powershell.exe" -NoProfile -ExecutionPolicy Bypass -File "%~dp0tools\check_fx.ps1" %*
echo.
echo Done. Please send RESULT_FX.txt (and RESULT_FX_images.zip if it exists) in this folder.
pause
