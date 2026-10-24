@echo off
setlocal
if not defined VS_INSTALL set "VS_INSTALL=C:\BuildTools"
if "%VSCMD_ARG_TGT_ARCH%"=="" (
  call "%VS_INSTALL%\VC\Auxiliary\Build\vcvars64.bat" >nul
  if errorlevel 1 exit /b 1
)
set "CMAKE=%VS_INSTALL%\Common7\IDE\CommonExtensions\Microsoft\CMake\CMake\bin\cmake.exe"
if not exist "%CMAKE%" (
  echo CMake not found: %CMAKE%
  exit /b 1
)
"%CMAKE%" -S "%~dp0..\hook" -B "%~dp0..\build\hook" -G "Visual Studio 17 2022" -A x64
if errorlevel 1 exit /b 1
"%CMAKE%" --build "%~dp0..\build\hook" --config Release
exit /b %ERRORLEVEL%
