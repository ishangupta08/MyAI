# Builds dist\MyAI-Setup.exe. Run it from anywhere: powershell -File package\build.ps1
# Needs Rust, the Visual Studio build tools and Inno Setup 6 (https://jrsoftware.org/isinfo.php).
$ErrorActionPreference = 'Stop'
$root = Split-Path $PSScriptRoot
Set-Location $root

cargo build --release --bins
if ($LASTEXITCODE) { throw 'The build failed.' }

# Gather what goes into the installer.
$files = "$PSScriptRoot\files"
if (Test-Path $files) { Remove-Item $files -Recurse -Force }
New-Item -ItemType Directory "$files\runtime" | Out-Null
Copy-Item target\release\myai-window.exe "$files\MyAI.exe"
# The terminal program. The window uses it to check computers without an NVIDIA card.
Copy-Item target\release\myai.exe "$files\myai-terminal.exe"
Copy-Item catalogue.json, LICENSE, data\NOTICE.md $files

# Microsoft files the engine needs. A fresh Windows lacks them.
$programs = ${env:ProgramFiles(x86)}, $env:ProgramFiles
$crt = $programs | ForEach-Object { Get-ChildItem "$_\Microsoft Visual Studio\*\*\VC\Redist\MSVC\*\x64\Microsoft.VC*.CRT" -ErrorAction SilentlyContinue } |
    Sort-Object { [version]$_.Parent.Parent.Name } | Select-Object -Last 1
if (-not $crt) { throw 'The Visual C++ runtime files were not found. Install the Visual Studio build tools.' }
Copy-Item "$($crt.FullName)\msvcp140.dll", "$($crt.FullName)\vcruntime140.dll", "$($crt.FullName)\vcruntime140_1.dll" "$files\runtime"

# Find Inno Setup and make the installer.
$places = "$PSScriptRoot\inno", "${env:ProgramFiles(x86)}\Inno Setup 6", "$env:LOCALAPPDATA\Programs\Inno Setup 6"
$inno = $places | ForEach-Object { "$_\ISCC.exe" } | Where-Object { Test-Path $_ } | Select-Object -First 1
if (-not $inno) { throw 'Inno Setup 6 was not found.' }
$version = [regex]::Match((Get-Content Cargo.toml -Raw), '(?m)^version = "(.+?)"').Groups[1].Value
& $inno /Qp "/DVersion=$version" "$PSScriptRoot\MyAI.iss"
if ($LASTEXITCODE) { throw 'The installer could not be made.' }
$made = Get-Item dist\MyAI-Setup.exe
"Ready: $($made.FullName) ({0:N1} MB)" -f ($made.Length / 1MB)
