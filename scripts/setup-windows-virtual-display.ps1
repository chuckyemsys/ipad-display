<#
.SYNOPSIS
    Helper script to set up a Virtual Extended Display on Windows for iPad Display
    and allow port 8765 through Windows Defender Firewall.
.DESCRIPTION
    1. Opens Windows Firewall TCP port 8765 (Private & Public LAN/USB-C) so iPad can connect.
    2. Guides installation of the open-source Virtual Display Driver (VDD) so Windows creates
       a true second monitor matching your iPad's exact resolution and 60Hz/120Hz refresh rate.
#>

param(
    [int]$Port = 8765
)

Write-Host "==========================================================" -ForegroundColor Cyan
Write-Host "  iPad Display - Windows Virtual Display & Firewall Setup" -ForegroundColor Cyan
Write-Host "==========================================================" -ForegroundColor Cyan

# Check Administrator privilege for firewall rule
$isAdmin = ([Security.Principal.WindowsPrincipal][Security.Principal.WindowsIdentity]::GetCurrent()).IsInRole(
    [Security.Principal.WindowsBuiltInRole]::Administrator
)

if ($isAdmin) {
    $ruleName = "iPad Display Host (TCP $Port)"
    $existing = Get-NetFirewallRule -DisplayName $ruleName -ErrorAction SilentlyContinue
    if (-not $existing) {
        New-NetFirewallRule -DisplayName $ruleName -Direction Inbound -Protocol TCP -LocalPort $Port -Action Allow -Profile Private,Public | Out-Null
        Write-Host "[OK] Added Windows Firewall inbound rule for TCP port $Port." -ForegroundColor Green
    } else {
        Write-Host "[OK] Firewall rule '$ruleName' already exists." -ForegroundColor Green
    }
} else {
    Write-Host "[INFO] Run PowerShell as Administrator to automatically open Firewall TCP port $Port." -ForegroundColor Yellow
}

Write-Host ""
Write-Host "To create a TRUE Extended Display (Second Monitor) on Windows:" -ForegroundColor White
Write-Host "  1. Download Virtual Display Driver (open-source IDD):" -ForegroundColor Gray
Write-Host "     https://github.com/VirtualDrivers/Virtual-Display-Driver/releases" -ForegroundColor Cyan
Write-Host "  2. Install the latest VDD installer (supports 60Hz/120Hz & custom iPad resolutions)." -ForegroundColor Gray
Write-Host "  3. Recommended iPad native resolutions (sharp text, exact aspect ratio):" -ForegroundColor Gray
Write-Host "     - iPad Pro 11 / Air 11 : 2388x1668 @ 60Hz (or 1194x834 HiDPI)" -ForegroundColor White
Write-Host "     - iPad Air 10.9 / Gen10: 2360x1640 @ 60Hz (or 1180x820 HiDPI)" -ForegroundColor White
Write-Host "     - iPad Pro 12.9 / 13   : 2732x2048 @ 60Hz (or 1366x1024 HiDPI)" -ForegroundColor White
Write-Host "     - iPad Mini 6 / 7      : 2266x1488 @ 60Hz (or 1133x744 HiDPI)" -ForegroundColor White
Write-Host "  4. Press Win+P -> Select 'Extend' (ขยายหน้าจอ)." -ForegroundColor Gray
Write-Host "  5. Open http://localhost:$Port/host -> click 'ตรวจหาจอใหม่' and select the virtual display!" -ForegroundColor Green
Write-Host ""
