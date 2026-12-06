@echo off
chcp 65001 >nul
echo === LanRetro Windows 防火墙一键放行工具 ===
echo 正在放行局域网发现 (UDP 45678)、控制/ROM拉取 (TCP 45679)、帧同步 (UDP 45680)...
echo.

netsh advfirewall firewall delete rule name="LanRetro LAN Discovery" >nul 2>&1
netsh advfirewall firewall delete rule name="LanRetro LAN Control" >nul 2>&1
netsh advfirewall firewall delete rule name="LanRetro LAN Netplay" >nul 2>&1
netsh advfirewall firewall delete rule name="LanRetro App" >nul 2>&1

netsh advfirewall firewall add rule name="LanRetro LAN Discovery" dir=in action=allow protocol=UDP localport=45678
netsh advfirewall firewall add rule name="LanRetro LAN Control" dir=in action=allow protocol=TCP localport=45679
netsh advfirewall firewall add rule name="LanRetro LAN Netplay" dir=in action=allow protocol=UDP localport=45680
if exist "%~dp0lanretro.exe" (
    netsh advfirewall firewall add rule name="LanRetro App" dir=in action=allow program="%~dp0lanretro.exe" enable=yes
)

if %errorlevel% equ 0 (
    echo.
    echo [成功] Windows 防火墙规则已添加！现在两台电脑局域网可以直接互相发现与联机。
) else (
    echo.
    echo [提示] 添加失败，请右键点击本文件选择「以管理员身份运行」！
)
echo.
pause
