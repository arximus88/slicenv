# Windows: портативний .zip (slicenv.exe, slicenv-mcp.exe, ліцензії) і, якщо є Inno Setup
# (iscc), інсталятор .exe — у dist\. Без підпису (див. packaging\README.md).
# Нічого не публікує й не встановлює. CI: .github/workflows/package-cross.yml.
#   pwsh tools/package-windows.ps1              # cargo build --release + пакування
#   $env:SLICENV_SKIP_BUILD=1; pwsh tools/package-windows.ps1
$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest

$Root = Resolve-Path (Join-Path $PSScriptRoot '..')
$Dist = if ($env:DIST) { $env:DIST } else { Join-Path $Root 'dist' }
$TargetDir = if ($env:CARGO_TARGET_DIR) { $env:CARGO_TARGET_DIR } else { Join-Path $Root 'target' }
$Version = (Select-String -Path (Join-Path $Root 'Cargo.toml') -Pattern '^version = "(.+)"' |
    Select-Object -First 1).Matches[0].Groups[1].Value
$Arch = if ($env:PROCESSOR_ARCHITECTURE -eq 'ARM64') { 'aarch64' } else { 'x86_64' }
$Base = "slicenv-$Version-$Arch-windows"

if (-not $env:SLICENV_SKIP_BUILD) {
    Write-Host '==> cargo build --release (slicenv, slicenv-mcp)'
    Push-Location $Root
    cargo build --release --locked -p app -p mcp
    if ($LASTEXITCODE -ne 0) { throw "cargo build: $LASTEXITCODE" }
    Pop-Location
}
$Bin = Join-Path $TargetDir 'release'
foreach ($b in 'slicenv.exe', 'slicenv-mcp.exe') {
    if (-not (Test-Path (Join-Path $Bin $b))) { throw "немає $Bin\$b" }
}

$Stage = Join-Path $Dist $Base
if (Test-Path $Stage) { Remove-Item -Recurse -Force $Stage }
New-Item -ItemType Directory -Force -Path $Stage | Out-Null
Copy-Item (Join-Path $Bin 'slicenv.exe'), (Join-Path $Bin 'slicenv-mcp.exe') $Stage
# VC++ runtime поруч з exe: без встановленого Redistributable обидві програми не стартують
# (0xC0000135, docs/research/winget-validation.md). Статичний CRT не підходить: купа мусить бути
# спільною з плагіном Bambu (crates/cloud/build.rs). Береться найновіший зі встановлених.
$CrtArch = if ($Arch -eq 'aarch64') { 'arm64' } else { 'x64' }
$CrtDlls = 'msvcp140.dll', 'msvcp140_1.dll', 'vcruntime140.dll', 'vcruntime140_1.dll'
$VsWhere = Join-Path ${env:ProgramFiles(x86)} 'Microsoft Visual Studio\Installer\vswhere.exe'
$Crt = & $VsWhere -products * -property installationPath |
    ForEach-Object { Get-ChildItem (Join-Path $_ "VC\Redist\MSVC\*\$CrtArch\Microsoft.VC*.CRT\msvcp140.dll") -ErrorAction SilentlyContinue } |
    Sort-Object { [version]$_.VersionInfo.FileVersionRaw } | Select-Object -Last 1
if (-not $Crt) { throw "немає VC\Redist\MSVC\*\$CrtArch\Microsoft.VC*.CRT у Visual Studio / Build Tools" }
Write-Host "==> VC++ runtime $($Crt.VersionInfo.FileVersionRaw) з $($Crt.DirectoryName)"
foreach ($d in $CrtDlls) { Copy-Item (Join-Path $Crt.DirectoryName $d) $Stage }
# Нова залежність C++ може додати ще одну DLL: тоді пакунок не збирається, доки її немає в $CrtDlls.
foreach ($b in 'slicenv.exe', 'slicenv-mcp.exe') {
    $Text = [Text.Encoding]::ASCII.GetString([IO.File]::ReadAllBytes((Join-Path $Stage $b)))
    foreach ($m in [regex]::Matches($Text, '(?i)(msvcp|vcruntime|concrt|vccorlib|vcomp)\d+\w*\.dll')) {
        if ($CrtDlls -notcontains $m.Value) { throw "$b імпортує $($m.Value), якої немає в пакунку" }
    }
}

Copy-Item (Join-Path $Root 'LICENSE') (Join-Path $Stage 'LICENSE.txt')
Copy-Item (Join-Path $Root 'THIRD-PARTY-NOTICES.md') $Stage
Copy-Item (Join-Path $Root 'crates\app\assets\app\slicenv.svg') $Stage
@"
Slicenv $Version (портативна збірка, без підпису)

slicenv.exe      — застосунок
slicenv-mcp.exe  — MCP-сервер (stdio)

Налаштування: %APPDATA%\slicenv, дані й кеш: %LOCALAPPDATA%\slicenv.
Рушій: встановіть Bambu Studio або OrcaSlicer звичайним інсталятором — Slicenv
знайде його в Program Files або в PATH; інакше задайте BAMBU_STUDIO / ORCA_SLICER.
SmartScreen попередить про невідомого видавця: «Докладніше» → «Однаково запустити».
"@ | Set-Content -Encoding utf8 (Join-Path $Stage 'README.txt')

$Zip = Join-Path $Dist "$Base.zip"
if (Test-Path $Zip) { Remove-Item -Force $Zip }
Write-Host "==> zip → $Zip"
Compress-Archive -Path $Stage -DestinationPath $Zip
(Get-FileHash -Algorithm SHA256 $Zip).Hash.ToLower() + "  $Base.zip" |
    Set-Content -Encoding ascii "$Zip.sha256"

# Inno Setup (є на образах windows-latest GitHub Actions). Без нього — лише zip.
$Iscc = Get-Command iscc -ErrorAction SilentlyContinue
if (-not $Iscc) {
    $Candidate = Join-Path ${env:ProgramFiles(x86)} 'Inno Setup 6\ISCC.exe'
    if (Test-Path $Candidate) { $Iscc = Get-Item $Candidate }
}
if ($Iscc) {
    Write-Host '==> Inno Setup → інсталятор'
    & $Iscc.Source "/DAppVersion=$Version" "/DSourceDir=$Stage" "/DOutputDir=$Dist" `
        "/DOutputBase=$Base-setup" (Join-Path $Root 'packaging\windows\slicenv.iss')
    if ($LASTEXITCODE -ne 0) { throw "iscc: $LASTEXITCODE" }
    $Setup = Join-Path $Dist "$Base-setup.exe"
    (Get-FileHash -Algorithm SHA256 $Setup).Hash.ToLower() + "  $Base-setup.exe" |
        Set-Content -Encoding ascii "$Setup.sha256"
} else {
    Write-Host 'попередження: Inno Setup не знайдено — лише портативний zip'
}
Write-Host "==> готово: $Dist"
