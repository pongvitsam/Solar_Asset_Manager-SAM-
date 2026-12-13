@echo off
chcp 65001 >nul
rem ติดตั้ง SAM เป็น Windows Service (เปิดเองเมื่อเปิดเครื่อง + อัปเดตเองอัตโนมัติ)
net session >nul 2>&1
if %errorlevel% neq 0 (
  echo กำลังขอสิทธิ์ Administrator...
  powershell -NoProfile -Command "Start-Process -FilePath '%~f0' -Verb RunAs"
  exit /b
)
cd /d "%~dp0"
if not exist server.env copy server.env.example server.env >nul
sam-server.exe install-service
echo.
pause
