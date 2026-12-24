# Stages a release BACUP.exe plus the resource tree it reads at runtime.
# Usage: powershell -File devtools/ship/ship_bacup.ps1 [-Build] [-BuildMods] [-Regen] [-Out dist-staging\BACUP] [-ModsRoot <repo>\mods]
# -BuildMods builds FusionFramework (which hosts the UI and the engine fixes) and FusionHUD before the other companions.
# -NoMods stages the exes and resources only (the public CI release; companion mods are private).
# -NoNexusMods leaves out the companions players download from Nexus (companions.toml); -BuildMods then only compiles
# their scripts and patches, which a conversion reads. Without -Out it stages the player download, named after the
# manifest's version: dist-staging\bacup_beta_1_0_0\BACUP, zipped beside it with BACUP as the only folder inside.
# -Regen also builds and ships bacup-regen.exe, the headless converter; BACUP.exe converts in-process without it.
# The exes are rebuilt on every run; -Build also forces the Unreal exporter rebuild.
param([switch]$Build, [string]$Out, [string]$ModsRoot, [switch]$BuildMods, [switch]$NoMods, [switch]$Regen, [switch]$NoNexusMods)

$ErrorActionPreference = 'Stop'
$repo = (Resolve-Path (Join-Path $PSScriptRoot '..\..')).Path
$download = $null
if ($NoNexusMods -and -not $Out) {
    $manifest = Get-Content -Raw (Join-Path $repo 'crates\bacup_driver\resources\conversion\upgrade_manifest.yaml')
    if ($manifest -notmatch "(?m)^current:\s*'?([a-z]*)([\d.]+)") { throw 'No current version in upgrade_manifest.yaml' }
    $download = Join-Path $repo "dist-staging\$((@('bacup', $Matches[1], $Matches[2].Replace('.', '_')) | Where-Object { $_ }) -join '_')"
    $Out = Join-Path $download 'BACUP'
}
if (-not $Out) { $Out = Join-Path $repo 'dist-staging\BACUP' }
if (-not $ModsRoot) { $ModsRoot = Join-Path $repo 'mods' }
$ModsRoot = [IO.Path]::GetFullPath($ModsRoot)
# modkit resolves mods\ relative to its working tree, so builds run from ModsRoot's parent to agree with the copy below.
$modkitTree = Split-Path $ModsRoot -Parent
$target = if ($env:CARGO_TARGET_DIR) { $env:CARGO_TARGET_DIR } else { Join-Path $repo 'target' }
$unrealExporter = Join-Path $target 'unreal-exporter'
# built exe -> shipped name
$exe = Join-Path $target 'ship\bacup_app.exe'
$regenExe = Join-Path $target 'ship\bacup-regen.exe'
$shippedExes = @($exe) + @($regenExe | Where-Object { $Regen })

. (Join-Path $PSScriptRoot 'companion_mods.ps1')

# Every run: cargo skips up-to-date work, and reusing an earlier build ships stale exes.
$cargoTargets = @('-p', 'bacup_app', '--bin', 'bacup_app')
if ($Regen) { $cargoTargets += '-p', 'bacup_driver', '--bin', 'bacup-regen' }
Set-TrimmedCargoPaths $repo
Push-Location $repo
try {
    cargo build -j 16 --profile ship @cargoTargets
    if ($LASTEXITCODE) { throw "cargo build failed ($LASTEXITCODE)" }
}
finally { Pop-Location }

$unrealFiles = 'BACUP.Unreal.exe', 'oblivionremastered.usmap', 'CUE4Parse-Natives.dll', 'CUE4Parse-Natives.LICENSE.txt', 'ACL.LICENSE.txt', 'RTM.LICENSE.txt'
if ($Build -or ($unrealFiles | Where-Object { -not (Test-Path (Join-Path $unrealExporter $_)) })) {
    Push-Location $repo
    try {
        dotnet publish devtools/bethesda_unreal/Extract.csproj -c Release -r win-x64 --self-contained true -o $unrealExporter
        if ($LASTEXITCODE) { throw "Unreal exporter publish failed ($LASTEXITCODE)" }
        pwsh -NoProfile -File devtools/bethesda_unreal/build-natives.ps1 -OutputDirectory $unrealExporter
        if ($LASTEXITCODE) { throw "Unreal native decoder build failed ($LASTEXITCODE)" }
    }
    finally { Pop-Location }
}

foreach ($e in $shippedExes) { if (-not (Test-Path $e)) { throw "missing $e after build" } }
foreach ($name in $unrealFiles) {
    if (-not (Test-Path (Join-Path $unrealExporter $name))) { throw "missing Unreal exporter file $name after build" }
}

# checkout dir -> dir under <exe dir>\resource, mirroring resource-paths.md
$crateTrees = @(
    @('crates\havok\resources\classxml',       'havok\resources\classxml'),
    @('crates\renderer\shaders',               'renderer\shaders'),
    @('crates\bacup_driver\resources',         'bacup_driver\resources'),
    @('crates\conversion\src\embedded',        'bacup_driver\conversion\embedded'),
    @('crates\conv_fnv_scripting\src\data', 'bacup_driver\conversion\fnv_legacy_scripting\data'),
    @('crates\conversion\src\phase\resources\face',      'bacup_driver\conversion\phase\resources\face')
)

if (Test-Path $Out) { Remove-Item $Out -Recurse -Force }
New-Item $Out -ItemType Directory | Out-Null
Copy-Item $exe (Join-Path $Out 'BACUP.exe')
if ($Regen) { Copy-Item $regenExe $Out }
# BACUP has its own version here; public bacup has it at the root.
Copy-Item (@('bacup\VERSION', 'VERSION') | ForEach-Object { Join-Path $repo $_ } | Where-Object { Test-Path $_ } | Select-Object -First 1) $Out
Copy-Item (Join-Path $repo 'LICENSE') $Out
# Third-party notices live in creation-lib-rs: its submodule in public bacup, its sync overlay here.
foreach ($name in 'THIRD_PARTY.md', 'LICENSE-LGPL-2.1.txt') {
    $src = Join-Path $repo "creation-lib-rs\$name"
    if (-not (Test-Path $src)) { $src = Join-Path $repo "devtools\community\overlays\creation-lib-rs\$name" }
    if (-not (Test-Path $src)) { throw "missing third-party notice $name" }
    Copy-Item $src $Out
}

# Allow-list of repo resource/ entries BACUP.exe and bacup-regen.exe read at runtime (resource-paths.md).
# The exe icon and project art are compiled in; everything else in resource/ belongs to other tools.
$resourceEntries = @(
    'catalog_schemas'                                           # Tools > Catalog Editor
)
$res = Join-Path $Out 'resource'
New-Item $res -ItemType Directory | Out-Null
Copy-Item -LiteralPath $unrealExporter -Destination (Join-Path $res 'bethesda_unreal') -Recurse
foreach ($name in $resourceEntries) {
    $src = Join-Path $repo "resource\$name"
    if (-not (Test-Path $src)) { throw "missing $src" }
    Copy-Item $src $res -Recurse -Force
}

foreach ($t in $crateTrees) {
    $src = Join-Path $repo $t[0]
    # Public bacup takes the library crates (havok) from its creation-lib-rs submodule.
    if (-not (Test-Path $src)) { $src = Join-Path $repo "creation-lib-rs\$($t[0])" }
    if (-not (Test-Path $src)) { throw "missing $src" }
    $dst = Join-Path $res $t[1]
    New-Item (Split-Path $dst) -ItemType Directory -Force | Out-Null
    Copy-Item $src $dst -Recurse -Force
}

function Copy-ModTree([string]$srcDir, [string]$dstDir, [scriptblock]$skip) {
    foreach ($f in Get-ChildItem -LiteralPath $srcDir -Recurse -File) {
        $rel = $f.FullName.Substring($srcDir.Length).TrimStart('\')
        if ($skip -and (& $skip $rel)) { continue }
        $o = Join-Path $dstDir $rel
        New-Item (Split-Path $o) -ItemType Directory -Force | Out-Null
        Copy-Item $f.FullName $o -Force
    }
}

# Full PDBs name every source, object and library by local path. Ship the linker's
# /PDBSTRIPPED copy (public symbols name crash-log frames) with those paths cut to file names.
function Install-CleanPluginPdbs($Root) {
    $cleaner = Join-Path $PSScriptRoot "clean_pdb.py"
    foreach ($modDir in Get-ChildItem -LiteralPath (Join-Path $Root "mods") -Directory) {
        $pluginsDir = Join-Path $modDir.FullName "F4SE\Plugins"
        if (-not (Test-Path -LiteralPath $pluginsDir)) { continue }
        foreach ($dll in Get-ChildItem -LiteralPath $pluginsDir -Filter "*.dll" -File) {
            $pdb = [IO.Path]::ChangeExtension($dll.FullName, ".pdb")
            if (-not (Test-Path -LiteralPath $pdb -PathType Leaf)) { continue }
            # /PDBSTRIPPED writes to $(builddir): build\ or a session's build\<name>\.
            $mod = $allMods | Where-Object { $_.Name -eq $modDir.Name }
            $sourceName = if ($mod.Source) { $mod.Source } else { $modDir.Name }
            $buildRoot = Join-Path $ModsRoot "$sourceName\build"
            $strippedName = "$($dll.BaseName).stripped.pdb"
            $guid = (Get-DllPdbReference $dll.FullName).Guid
            $stripped = @(
                (Join-Path $buildRoot $strippedName)
                Get-ChildItem -LiteralPath $buildRoot -Directory -ErrorAction SilentlyContinue |
                    ForEach-Object { Join-Path $_.FullName $strippedName }
            ) | Where-Object { (Test-Path -LiteralPath $_ -PathType Leaf) -and (Get-PdbGuid $_) -eq $guid } |
                Select-Object -First 1
            if (-not $stripped) {
                throw "No stripped PDB matching $($dll.Name) under $buildRoot. Rebuild $($modDir.Name) (its link writes $strippedName via /PDBSTRIPPED)."
            }
            & uv run python $cleaner $stripped $pdb
            if ($LASTEXITCODE -ne 0) { throw "PDB cleaning failed for $stripped ($LASTEXITCODE)" }
        }
    }
}

# A shipped .pdb must be the one linked with its DLL;
# a stale one mis-symbolicates user crash reports.
function Assert-CleanPluginPdbs($Root) {
    $pluginDirs = Get-ChildItem -LiteralPath (Join-Path $Root "mods") -Directory |
        ForEach-Object { Join-Path $_.FullName "F4SE\Plugins" } |
        Where-Object { Test-Path -LiteralPath $_ }
    foreach ($pluginsDir in $pluginDirs) {
        foreach ($dll in Get-ChildItem -LiteralPath $pluginsDir -Filter "*.dll" -File) {
            $pdb = [IO.Path]::ChangeExtension($dll.FullName, ".pdb")
            if (-not (Test-Path -LiteralPath $pdb -PathType Leaf)) { continue }
            $reference = Get-DllPdbReference $dll.FullName
            if ($null -eq $reference) {
                throw "Shipped PDB has no CodeView record in its DLL: $($dll.FullName)"
            }
            $pdbName = Split-Path -Leaf $pdb
            if ($reference.Path -ne $pdbName) {
                throw "DLL embeds a build path instead of '$pdbName': $($dll.FullName) -> $($reference.Path)"
            }
            if ((Get-PdbGuid $pdb) -ne $reference.Guid) {
                throw "Shipped PDB does not match its DLL (stale build): $pdb. Rebuild $(Split-Path -Leaf (Split-Path -Parent (Split-Path -Parent $pluginsDir)))."
            }
        }
    }
}

function Get-Sha256Hex($Path) {
    $stream = [System.IO.File]::OpenRead($Path)
    $sha256 = [System.Security.Cryptography.SHA256]::Create()
    try {
        return ([System.BitConverter]::ToString($sha256.ComputeHash($stream))).Replace("-", "")
    } finally {
        $sha256.Dispose()
        $stream.Dispose()
    }
}

function Assert-CompanionPluginConfig($Root) {
    $pluginsDir = Join-Path $Root "mods\$tales\F4SE\Plugins"
    $stagedConfig = Join-Path $pluginsDir "$tales.toml"
    $sourceConfig = Join-Path $ModsRoot "$tales\$tales.toml"
    $rebuildHint = "Rebuild Tales first: run 'xmake build' in mods\$tales."

    if (-not (Test-Path -LiteralPath $stagedConfig -PathType Leaf)) {
        throw "Companion plugin TOML missing: $stagedConfig. $rebuildHint"
    }
    if ((Get-Sha256Hex $stagedConfig) -ne (Get-Sha256Hex $sourceConfig)) {
        throw "Companion plugin TOML is stale: $stagedConfig does not match $sourceConfig. $rebuildHint"
    }
    $obsolete = Get-ChildItem -LiteralPath $pluginsDir -Filter "$tales*.ini" -File -ErrorAction SilentlyContinue
    if ($obsolete) {
        throw "Companion plugin staging has obsolete INI(s): $($obsolete.Name -join ', '). $rebuildHint"
    }
}

function Copy-ConversionPatches($mod, $src, $dst) {
    foreach ($patch in $mod.Patches) {
        $plugin = Get-Item -LiteralPath (Join-Path $src "$patch.esp") -ErrorAction Stop
        if (-not $plugin.Length) { throw "Conversion patch is empty: $($plugin.FullName)" }
        New-Item $dst -ItemType Directory -Force | Out-Null
        Copy-Item -LiteralPath $plugin.FullName -Destination $dst -Force
    }
}

# A companion players get from Nexus still ships what a conversion reads: its compiled scripts (converted scripts are
# typed against them), FusionPapyrus's script source (an import root), the Configure Features TOML templates and what
# the Nexus copy leaves out for BACUP to install (converted\: B21_Challenges' sets for the converted games).
function Copy-NexusCompileInputs($mod) {
    $src = Join-Path $ModsRoot $(if ($mod.Source) { $mod.Source } else { $mod.Name })
    $dst = Join-Path $Out "mods\$($mod.Name)"
    Copy-ConversionPatches $mod $src $dst
    $dirs = @('data\Scripts', 'converted') + @($mod.Dirs | Where-Object { $_ -eq 'Scripts' })
    foreach ($d in $dirs | Where-Object { Test-Path -LiteralPath (Join-Path $src $_) }) {
        Copy-ModTree (Join-Path $src $d) (Join-Path $dst $d) $null
    }
    foreach ($f in @($mod.Files) | Where-Object { $_ -like '*.toml' }) {
        New-Item $dst -ItemType Directory -Force | Out-Null
        Copy-Item -LiteralPath (Join-Path $src $f) (Join-Path $dst $f) -Force
    }
}

function Copy-Mod($mod) {
    $name = $mod.Name
    $src = Join-Path $ModsRoot $(if ($mod.Source) { $mod.Source } else { $name })
    $dst = Join-Path $Out "mods\$name"
    $isTales = $name -eq $tales
    if (-not (Test-Path $src)) { throw $(if ($isTales) { "Companion mod not found: $src" } else { "Bundled mod not found: $src" }) }
    $dirs = if ($isTales) { @('data', 'F4SE', 'Strings') } else { $mod.Dirs }
    $files = @(); if ($isTales) { $files += "$name.esm" } elseif ($mod.Files) { $files += $mod.Files }
    foreach ($f in $files) {
        if (-not (Test-Path -LiteralPath (Join-Path $src $f) -PathType Leaf)) { throw $(if ($isTales) { "Companion mod file not found: $(Join-Path $src $f)" } else { "Bundled mod file not found: $(Join-Path $src $f)" }) }
    }
    foreach ($f in $files) {
        if ((Get-Item -LiteralPath (Join-Path $src $f)).Length -eq 0) { throw "$(if ($isTales) { 'Companion' } else { 'Bundled' }) mod file is empty: $(Join-Path $src $f)" }
    }
    foreach ($d in $dirs) {
        if (-not (Test-Path -LiteralPath (Join-Path $src $d))) { throw $(if ($isTales) { "Companion runtime dir not found: $(Join-Path $src $d)" } else { "Bundled mod runtime dir not found: $(Join-Path $src $d)" }) }
    }
    New-Item $dst -ItemType Directory -Force | Out-Null
    Copy-ConversionPatches $mod $src $dst
    foreach ($f in $files) {
        $o = Join-Path $dst $f
        New-Item (Split-Path $o) -ItemType Directory -Force | Out-Null
        Copy-Item (Join-Path $src $f) $o -Force
    }
    foreach ($d in $dirs) {
        $skip = {
            param($rel)
            # Old staging trees retain INIs after the same config moves to TOML.
            if ($d -eq 'F4SE' -and [IO.Path]::GetExtension($rel) -eq '.ini' -and
                (Test-Path -LiteralPath (Join-Path $src "$d\$([IO.Path]::ChangeExtension($rel, '.toml'))") -PathType Leaf)) { return $true }
            # BACUP generates the complete translation table in the converted mod; a companion copy would shadow it.
            return $isTales -and (($d -eq 'F4SE' -and $rel -like 'Plugins\B21_TalesFromAppalachia_*.txt') -or ($d -eq 'data' -and $rel -like 'Interface\Translations\B21_TalesFromAppalachia_*.txt'))
        }.GetNewClosure()
        Copy-ModTree (Join-Path $src $d) (Join-Path $dst $d) $skip
    }
    if ($mod.Source) {
        # Fusion HUD ships only its own art (the files tools/build_pipboy_assets.py writes, packed by Build-FusionHudArchive;
        # keep in step with tools/leak_check.py), the framework only its own plugin; any other game-format file would come
        # from an FO76 extraction or BACUP conversion.
        $ownBuilt = 'FusionHUD.esl', 'FusionHUD - Main.ba2', 'FusionFramework.esl'
        $gameFormats = '.nif', '.bgsm', '.bgem', '.hkx', '.wav', '.xwm', '.fuz', '.lip', '.swf', '.gfx', '.ba2', '.bsa', '.esm', '.esp', '.esl', '.strings', '.ilstrings', '.dlstrings', '.bk2'
        $leaked = Get-ChildItem -LiteralPath $dst -Recurse -File | Where-Object {
            $_.Extension.ToLowerInvariant() -in $gameFormats -and $_.FullName.Substring($dst.Length).TrimStart('\') -notin $ownBuilt }
        if ($leaked) { throw "$name ships game-format files: $($leaked.FullName -join ', ')" }
    }
    # Map images are generated/game assets and custom maps override a worldspace's default: templates only.
    $maps = Join-Path $dst "F4SE\Plugins\$name\maps"
    if (Test-Path $maps) {
        Get-ChildItem (Join-Path $maps 'custom') -Recurse -File -ErrorAction SilentlyContinue |
            Where-Object { $_.Extension.ToLowerInvariant() -in '.png', '.jpg', '.jpeg', '.webp', '.bmp', '.gif', '.dds' } | Remove-Item -Force
        Remove-Item (Join-Path $maps 'colorized\appalachia.dds') -Force -ErrorAction SilentlyContinue
    }
    foreach ($configRel in @($mod.TomlOverrides.Keys | Where-Object { $_ })) {
        $config = Join-Path $dst $configRel
        $text = [IO.File]::ReadAllText($config)
        foreach ($e in $mod.TomlOverrides[$configRel].GetEnumerator()) {
            $pattern = "(?m)^[ \t]*$([regex]::Escape($e.Key))[ \t]*=[^\r\n]*"
            if ([regex]::Matches($text, $pattern).Count -ne 1) { throw "TOML override key missing or ambiguous: $($e.Key) in $config" }
            $text = [regex]::Replace($text, $pattern, "$($e.Key) = $($e.Value)")
        }
        [IO.File]::WriteAllText($config, $text)
    }
}

if ($NoMods) {
    Assert-NoLocalPaths $Out
    Write-Host "Staged $Out (no companion mods)"
    return
}

if (-not (Test-Path $ModsRoot)) { throw "ModsRoot not found: $ModsRoot" }
$nexusMods = if ($NoNexusMods) { @(Get-NexusCompanionNames) } else { @() }
foreach ($mod in $allMods) {
    if (-not (Test-Path (Join-Path $ModsRoot $(if ($mod.Source) { $mod.Source } else { $mod.Name })))) { throw $(if ($mod.Name -eq $tales) { "Companion mod not found: $(Join-Path $ModsRoot $mod.Name)" } else { "Bundled mod not found: $(Join-Path $ModsRoot $mod.Name)" }) }
    $fromNexus = $mod.Name -in $nexusMods
    if ($BuildMods) {
        Write-Host "[$(Get-Date -Format HH:mm:ss)] Building $($mod.Name)"
        if ($fromNexus) { Build-NexusCompileInputs $mod } else { Build-Mod $mod }
    }
    if ($fromNexus) {
        Write-Host "[$(Get-Date -Format HH:mm:ss)] Staging conversion files for $($mod.Name) (on Nexus)"
        Copy-NexusCompileInputs $mod
        continue
    }
    Write-Host "[$(Get-Date -Format HH:mm:ss)] Staging $($mod.Name)"
    Copy-Mod $mod
    if ($mod.Name -eq $tales) { Assert-CompanionPluginConfig $Out }
}

Write-Host "[$(Get-Date -Format HH:mm:ss)] Cleaning plugin PDBs"
Install-CleanPluginPdbs $Out
Assert-CleanPluginPdbs $Out
Assert-NoLocalPaths $Out
if ($download) {
    & "$env:SystemRoot\System32\tar.exe" -a -cf "$download.zip" -C $download BACUP
    if ($LASTEXITCODE) { throw "Zipping $download failed ($LASTEXITCODE)" }
}

Write-Host "Staged $Out"
