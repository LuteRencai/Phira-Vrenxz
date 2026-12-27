@echo off
rem 只给最终 exe 加 /NODEFAULTLIB:LIBCMT，让 ffmpeg(/MT) 与 Rust(/MD) 共用 MSVCRT 堆。
set "PATH=C:\Windows\System32;C:\Windows;C:\Users\Administrator\.cargo\bin;%PATH%"
set "TEMP=%~dp0..\tmp\buildtmp"
set "TMP=%~dp0..\tmp\buildtmp"
if not exist "%TEMP%" mkdir "%TEMP%"
call "C:\Program Files\Microsoft Visual Studio\2022\Community\VC\Auxiliary\Build\vcvars64.bat" >nul
set "PATH=C:\Users\Administrator\.cargo\bin;%PATH%"
cd /d "%~dp0.."
cargo rustc --release -p Phira-Vrenxz-main -- -C link-arg=/NODEFAULTLIB:LIBCMT
if errorlevel 1 exit /b 1
echo BUILD_OK
