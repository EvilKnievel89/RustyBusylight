# Baut alles im Release-Modus und stellt in .\dist ein lauffähiges Paket zusammen:
#   dist\rustybusylight-tray.exe      Tray-Programm
#   dist\rustybusylight.exe           Kommandozeilen-Testprogramm
#   dist\plugins\*.dll                Module (werden beim Start automatisch geladen)
$ErrorActionPreference = 'Stop'
Set-Location $PSScriptRoot

cargo build --release --workspace
if ($LASTEXITCODE -ne 0) { throw "cargo build fehlgeschlagen" }

$dist = Join-Path $PSScriptRoot 'dist'
New-Item -ItemType Directory -Force (Join-Path $dist 'plugins') | Out-Null
Copy-Item target\release\rustybusylight-tray.exe, target\release\rustybusylight.exe $dist -Force
# Alle Modul-Crates heißen rustybusylight_<name>.dll.
Copy-Item target\release\rustybusylight_*.dll (Join-Path $dist 'plugins') -Force

Get-ChildItem $dist -Recurse -File | ForEach-Object { $_.FullName.Substring($dist.Length + 1) }
