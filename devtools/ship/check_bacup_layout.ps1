# Verifies a staged BACUP tree, then runs the exe headlessly.
# Usage: powershell -File devtools/ship/check_bacup_layout.ps1 [-Dir dist-staging\BACUP] [-NoRun] [-Public]
# -Public: accepted for older callers; public and private releases now ship the same files.
param([string]$Dir, [switch]$NoRun, [switch]$Public)

$ErrorActionPreference = 'Stop'
$repo = (Resolve-Path (Join-Path $PSScriptRoot '..\..')).Path
if (-not $Dir) { $Dir = Join-Path $repo 'dist-staging\BACUP' }

$required = @(
    'BACUP.exe',
    'LICENSE',
    'THIRD_PARTY.md',
    'LICENSE-LGPL-2.1.txt',
    'resource\havok\resources\classxml',
    'resource\renderer\shaders',
    'resource\bacup_driver\resources\script_patches',
    'resource\bacup_driver\conversion\embedded\translation_maps\fo76_to_fo4.yaml',
    'resource\bacup_driver\conversion\fnv_legacy_scripting\data\fnv_to_fo4_actor_values.yaml',
    'resource\bacup_driver\conversion\phase\resources\face\fnv_to_fo4_correspondence_male.npz',
    'resource\catalog_schemas'
)
# Top level of resource\ is an allow-list: crate trees plus the files ship_bacup.ps1 copies.
$allowedTop = @('havok', 'renderer', 'bacup_driver', 'catalog_schemas', 'bethesda_unreal')

$bad = @()
foreach ($p in $required) {
    $full = Join-Path $Dir $p
    if (-not (Test-Path $full)) { $bad += "missing $p"; continue }
    if ((Get-Item $full).PSIsContainer -and -not (Get-ChildItem $full -Recurse -File | Select-Object -First 1)) { $bad += "empty $p" }
}
$resDir = Join-Path $Dir 'resource'
if (Test-Path $resDir) {
    Get-ChildItem $resDir -Force | Where-Object { $allowedTop -notcontains $_.Name } | ForEach-Object { $bad += "must not ship resource\$($_.Name)" }
}

$mods = Join-Path $Dir 'mods'
$staged = if (Test-Path $mods) { (Get-ChildItem $mods -Directory).Name } else { @() }
Write-Host "Staged mods: $(if ($staged) { $staged -join ', ' } else { '(none)' })"

if (-not $NoRun) {
    $exe = Join-Path $Dir 'BACUP.exe'
    $png = Join-Path ([IO.Path]::GetTempPath()) 'bacup_ship_check.png'
    Remove-Item $png -ErrorAction SilentlyContinue
    & $exe --fixture list | Out-Null
    if ($LASTEXITCODE) { $bad += "--fixture list exited $LASTEXITCODE" }
    & $exe --fixture catalog-editor-open --screenshot $png --frames 4 | Out-Null
    if ($LASTEXITCODE) { $bad += "screenshot run exited $LASTEXITCODE" }
    elseif (-not (Test-Path $png)) { $bad += 'screenshot not written' }
    Remove-Item $png -ErrorAction SilentlyContinue
}

if ($bad) { $bad | ForEach-Object { Write-Error $_ -ErrorAction Continue }; exit 1 }
Write-Host "OK: $Dir matches resource-paths.md"
