@echo off
setlocal
if not exist "%~dp0arut.jar" (
    echo [ERROR] arut.jar not found.
    exit /b 1
)

call :find_java
if not defined JAVA_CMD (
    echo [ERROR] Java 17 or newer was not found.
    echo Install a JDK ^(e.g. Eclipse Temurin 17+^) or set JAVA_HOME, or use the Rust edition instead.
    exit /b 1
)

for %%A in (%*) do (
    if /i "%%~A"=="run" call :enable_vt
    if /i "%%~A"=="autorun" call :enable_vt
    if /i "%%~A"=="relay" call :enable_vt
)

"%JAVA_CMD%" -jar "%~dp0arut.jar" %*
exit /b %ERRORLEVEL%

:enable_vt
if defined ARUT_ANSI exit /b 0
if defined WT_SESSION (
    set "ARUT_ANSI=1"
    exit /b 0
)
if defined TERM_PROGRAM (
    set "ARUT_ANSI=1"
    exit /b 0
)
if defined TERM (
    if /i not "%TERM%"=="dumb" (
        set "ARUT_ANSI=1"
        exit /b 0
    )
)
powershell -NoProfile -ExecutionPolicy Bypass -Command "$q=[char]34; $def='[DllImport('+$q+'kernel32.dll'+$q+')] public static extern IntPtr GetStdHandle(int n); [DllImport('+$q+'kernel32.dll'+$q+')] public static extern bool GetConsoleMode(IntPtr h, out uint m); [DllImport('+$q+'kernel32.dll'+$q+')] public static extern bool SetConsoleMode(IntPtr h, uint m);'; Add-Type -Name C -Namespace W -MemberDefinition $def; $h=[W.C]::GetStdHandle(-11); $m=0; if ([W.C]::GetConsoleMode($h,[ref]$m) -and [W.C]::SetConsoleMode($h,($m -bor 4))) { exit 0 } else { exit 1 }" 2>nul
if %ERRORLEVEL% equ 0 set "ARUT_ANSI=1"
exit /b 0

:find_java
set "JAVA_CMD="
if defined JAVA_HOME (
    if exist "%JAVA_HOME%\bin\java.exe" (
        set "JAVA_CMD=%JAVA_HOME%\bin\java.exe"
        exit /b 0
    )
)
where java >nul 2>&1
if %ERRORLEVEL% equ 0 (
    set "JAVA_CMD=java"
    exit /b 0
)
if exist "%ProgramFiles%\Android\Android Studio\jbr\bin\java.exe" (
    set "JAVA_CMD=%ProgramFiles%\Android\Android Studio\jbr\bin\java.exe"
    exit /b 0
)
if exist "%LOCALAPPDATA%\Programs\Android Studio\jbr\bin\java.exe" (
    set "JAVA_CMD=%LOCALAPPDATA%\Programs\Android Studio\jbr\bin\java.exe"
    exit /b 0
)
for %%R in (
    "%ProgramFiles%\Eclipse Adoptium"
    "%ProgramFiles%\Java"
    "%ProgramFiles%\Microsoft"
    "%ProgramFiles%\Amazon Corretto"
    "%ProgramFiles%\Zulu"
) do (
    if exist %%R (
        for /d %%D in ("%%~R\*") do (
            if exist "%%~D\bin\java.exe" (
                set "JAVA_CMD=%%~D\bin\java.exe"
                exit /b 0
            )
        )
    )
)
exit /b 1
