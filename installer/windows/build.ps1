# Builds the release exe and the setup installer into dist\.
# Usage (from anywhere):  powershell -ExecutionPolicy Bypass -File installer\windows\build.ps1

$ErrorActionPreference = "Stop"
$root = Resolve-Path (Join-Path $PSScriptRoot "..\..")
Set-Location $root

$version = (Select-String -Path Cargo.toml -Pattern '^version\s*=\s*"([^"]+)"' | Select-Object -First 1).Matches[0].Groups[1].Value
Write-Host "Building version $version"

# Keep this PC's paths (and with them the user name) out of the exe.
$cargoHome = if ($env:CARGO_HOME) { $env:CARGO_HOME } else { Join-Path $env:USERPROFILE ".cargo" }
$rustup = if ($env:RUSTUP_HOME) { $env:RUSTUP_HOME } else { Join-Path $env:USERPROFILE ".rustup" }
$env:CARGO_ENCODED_RUSTFLAGS = @(
    "--remap-path-prefix=$cargoHome=cargo"
    "--remap-path-prefix=$rustup=rustup"
    "--remap-path-prefix=$root=src"
) -join [char]0x1f
cargo build --release
if ($LASTEXITCODE -ne 0) { throw "cargo build failed" }
foreach ($exe in Get-ChildItem target\release\*.exe) {
    $text = [Text.Encoding]::GetEncoding(28591).GetString([IO.File]::ReadAllBytes($exe.FullName))
    if ($text.Contains($env:USERPROFILE)) { throw "$($exe.Name) contains a path from this PC" }
}

$candidates = @(
    "$env:LOCALAPPDATA\Programs\Inno Setup 6\ISCC.exe",
    "${env:ProgramFiles(x86)}\Inno Setup 6\ISCC.exe",
    "$env:ProgramFiles\Inno Setup 6\ISCC.exe"
)
$iscc = $candidates | Where-Object { Test-Path $_ } | Select-Object -First 1
if (-not $iscc) {
    $cmd = Get-Command ISCC.exe -ErrorAction SilentlyContinue
    if ($cmd) { $iscc = $cmd.Source }
}
if (-not $iscc) {
    throw "Inno Setup not found. Install it with: winget install JRSoftware.InnoSetup"
}

& $iscc "/DAppVersion=$version" "installer\windows\roomhop.iss"
if ($LASTEXITCODE -ne 0) { throw "ISCC failed" }
Get-ChildItem dist\*setup.exe | Select-Object Name, @{n = "KB"; e = { [math]::Round($_.Length / 1KB) } }
