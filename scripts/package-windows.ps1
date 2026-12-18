# Build and package frontierscan for Windows (x64).
#
#   pwsh scripts/package-windows.ps1
#
# Produces in dist/:
#   frontierscan-<version>-windows-x64.zip        portable (unzip and run)
#   frontierscan-<version>-windows-x64-setup.exe  installer (if Inno Setup 6 is installed)
#
# Needs the Rust MSVC toolchain and the Windows 10/11 SDK (GPUI compiles its
# DirectX shaders with the SDK's fxc.exe; set GPUI_FXC_PATH if it isn't found).
$ErrorActionPreference = "Stop"
Set-Location (Join-Path $PSScriptRoot "..")

$version = (Select-String -Path Cargo.toml -Pattern '^version\s*=\s*"([^"]+)"' | Select-Object -First 1).Matches[0].Groups[1].Value

if (-not $env:GPUI_FXC_PATH -and -not (Get-Command fxc.exe -ErrorAction SilentlyContinue)) {
    $fxc = Get-ChildItem "${env:ProgramFiles(x86)}\Windows Kits\10\bin\*\x64\fxc.exe" -ErrorAction SilentlyContinue |
        Sort-Object { [version]$_.Directory.Parent.Name } -Descending | Select-Object -First 1
    if ($fxc) {
        $env:GPUI_FXC_PATH = $fxc.FullName
        Write-Host "fxc: $($fxc.FullName)"
    } else {
        throw "fxc.exe not found (install the Windows 10/11 SDK or set GPUI_FXC_PATH)"
    }
}

Write-Host "Building frontierscan $version"
cargo build --release --bins
if ($LASTEXITCODE -ne 0) { throw "cargo build failed" }

$name = "frontierscan-$version-windows-x64"
$stage = Join-Path dist $name
Remove-Item $stage -Recurse -Force -ErrorAction SilentlyContinue
New-Item -ItemType Directory -Force $stage | Out-Null
Copy-Item target\release\frontierscan.exe, target\release\fscli.exe, README.md $stage
$zip = Join-Path dist "$name.zip"
Remove-Item $zip -Force -ErrorAction SilentlyContinue
Compress-Archive -Path "$stage\*" -DestinationPath $zip
Write-Host "Portable: $zip"

$iscc = Get-Command iscc.exe -ErrorAction SilentlyContinue
if (-not $iscc) {
    $iscc = @("${env:ProgramFiles(x86)}\Inno Setup 6\ISCC.exe", "$env:ProgramFiles\Inno Setup 6\ISCC.exe", "$env:LOCALAPPDATA\Programs\Inno Setup 6\ISCC.exe") |
        Where-Object { Test-Path $_ } | Select-Object -First 1
}
if ($iscc) {
    & $iscc "/DAppVersion=$version" scripts\windows\frontierscan.iss
    if ($LASTEXITCODE -ne 0) { throw "Inno Setup failed" }
    Write-Host "Installer: dist\$name-setup.exe"
} else {
    Write-Warning "Inno Setup 6 not found; skipped the installer (winget install JRSoftware.InnoSetup)"
}
