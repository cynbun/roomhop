# Builds everything for a GitHub release into dist\:
#   roomhop-<version>-setup.exe          installer
#   roomhop-<version>-portable.zip       unzip and run, settings stay in the folder
#   SHA256SUMS.txt                        checksums for both
# Usage: powershell -ExecutionPolicy Bypass -File installer\windows\release.ps1
# It doesn't upload anything.

$ErrorActionPreference = "Stop"
$root = Resolve-Path (Join-Path $PSScriptRoot "..\..")
Set-Location $root
$version = (Select-String -Path Cargo.toml -Pattern '^version\s*=\s*"([^"]+)"' | Select-Object -First 1).Matches[0].Groups[1].Value
Write-Host "Release $version"

# Installer (this also builds the release exe).
& (Join-Path $PSScriptRoot "build.ps1")
if ($LASTEXITCODE -ne 0) { throw "installer build failed" }

# Portable zip.
$stage = Join-Path $root "dist\portable-stage"
if (Test-Path $stage) { Remove-Item $stage -Recurse -Force }
New-Item -ItemType Directory -Force $stage | Out-Null
Copy-Item target\release\roomhop.exe $stage
Copy-Item target\release\roomhop-cli.exe (Join-Path $stage "roomhop.com")
Copy-Item README.md, LICENSE $stage
@"
This file switches Roomhop to portable mode.

While it sits next to roomhop.exe, all settings, profiles and paired
devices are kept in the roomhop-data folder here, not in your user profile. Move the whole folder anywhere (a USB stick works too).

Delete this file to use the normal locations instead.
"@ | Set-Content (Join-Path $stage "portable.txt") -Encoding utf8
$zip = Join-Path $root "dist\roomhop-$version-portable.zip"
if (Test-Path $zip) { Remove-Item $zip -Force }
Compress-Archive -Path (Join-Path $stage "*") -DestinationPath $zip
Remove-Item $stage -Recurse -Force

# Checksums.
$setup = Join-Path $root "dist\roomhop-$version-setup.exe"
$lines = foreach ($f in @($setup, $zip)) {
    $h = (Get-FileHash $f -Algorithm SHA256).Hash.ToLower()
    "$h  $(Split-Path $f -Leaf)"
}
# LF line endings, so sha256sum -c can read it on Linux.
[IO.File]::WriteAllText((Join-Path $root "dist\SHA256SUMS.txt"), (($lines -join "`n") + "`n"))
Get-ChildItem dist | Where-Object { $_.Name -like "*$version*" -or $_.Name -eq "SHA256SUMS.txt" } |
    Select-Object Name, @{ n = "MB"; e = { [math]::Round($_.Length / 1MB, 2) } }
