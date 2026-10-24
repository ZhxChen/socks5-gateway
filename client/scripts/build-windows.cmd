@echo off
setlocal
set "ROOT=%~dp0.."
pushd "%ROOT%" || exit /b 1

rem Locate MSVC via Visual Studio Installer; fall back to BuildTools.
set "VSWHERE=%ProgramFiles(x86)%\Microsoft Visual Studio\Installer\vswhere.exe"
if not exist "%VSWHERE%" goto :fallback
for /f "usebackq tokens=*" %%i in (`"%VSWHERE%" -latest -products * -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationPath`) do call "%%i\VC\Auxiliary\Build\vcvars64.bat" >nul 2>&1

:fallback
if defined VCINSTALLDIR goto :run
if exist "C:\BuildTools\VC\Auxiliary\Build\vcvars64.bat" call "C:\BuildTools\VC\Auxiliary\Build\vcvars64.bat" >nul 2>&1

:run
cargo %*
set "EXITCODE=%ERRORLEVEL%"
popd
exit /b %EXITCODE%
