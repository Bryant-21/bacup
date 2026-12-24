# The companion mod manifest and the build steps shared by ship_bacup.ps1 and preflight_regen.ps1.
# Dot-source it; Build-Mod reads $ModsRoot and $modkitTree from the caller.

# Tales is the companion mod; all of them are required.
$tales = 'B21_TalesFromAppalachia'
$bundled = @(
    # The standalone framework build stages FusionFramework.dll (which hosts the UI and the engine fixes) and FusionUI's assets; its
    # alternate-start Papyrus and the shared FusionFramework.toml feed the Fusion Framework settings page. FusionFramework.esl
    # holds the stash and power armor records.
    @{ Name = 'fusion-framework-fo4'; Source = 'fusion-framework-fo4'; Target = 'FusionFramework'; Dirs = @('F4SE', 'data'); Files = @('FusionFramework.toml', 'FusionFramework.esl') },
    # Its Pip-Boy movies and Quick-Boy screen ship packed beside an empty FusionHUD.esl: loose copies went missing from installs.
    @{ Name = 'fusion-hud-fo4'; Source = 'fusion-hud-fo4'; Target = 'FusionHUD'; NativeOnly = $true; Dirs = @('F4SE'); Files = @('FusionHUD.esl', 'FusionHUD - Main.ba2') },
    # FusionPapyrus.dll and its namespaced scripts (Fusion:Geck ...): converted scripts call them; installed with the framework.
    # FusionPapyrus.toml (Papyrus engine fixes) feeds the Fusion Papyrus settings page.
    @{ Name = 'fusion-papyrus-fo4'; Source = 'fusion-papyrus-fo4'; Target = 'FusionPapyrus'; Dirs = @('F4SE', 'data', 'Scripts'); Files = @('FusionPapyrus.toml') },
    @{ Name = 'fusion-map-fo4'; Source = 'fusion-map-fo4'; Target = 'FusionMap'; Dirs = @('F4SE'); Files = @('data\Scripts\FusionMap.pex') },
    # Dev probes hook engine call sites and freeze the game, so the shipped config forces them off.
    @{ Name = 'fusion-tools-fo4'; Target = 'FusionTools'; NativeOnly = $true; Dirs = @('F4SE'); TomlOverrides = @{
        'F4SE\Plugins\FusionTools.toml' = [ordered]@{
            DumpConsoleSelectionToLog = 'false'; LogAnimationEvents = 'false'; LogAttackData = 'false'
            LogWeaponGraphs = 'false'; LogLocomotion = 'false'; PumpShotgunRangeProbe = 'false'
            LogCatalogRequests = 'false'
        } } },
    @{ Name = 'fusion-shaders-fo4'; Target = 'F4FS'; NativeOnly = $true; Dirs = @('F4SE') },
    @{ Name = 'B21_LegendsOfTheWasteland'; Dirs = @('F4SE'); Files = @('B21_LegendsOfTheWasteland.esp', 'B21_LegendsOfTheWasteland - Main.ba2') },
    @{ Name = 'B21_NorthernFables'; Dirs = @('F4SE'); Files = @('B21_NorthernFables.esp', 'B21_NorthernFables - Main.ba2') },
    @{ Name = 'B21_ImperialCity'; Dirs = @('F4SE'); Files = @('B21_ImperialCity.esp', 'B21_ImperialCity - Main.ba2') },
    @{ Name = 'B21_ToTheStars'; Dirs = @('F4SE'); Files = @('B21_ToTheStars.esp', 'B21_ToTheStars - Main.ba2') },
    @{ Name = 'B21_LondonImmigration'; Dirs = @('F4SE'); Files = @('B21_LondonImmigration.esp', 'B21_LondonImmigration - Main.ba2') },
    # The Commonwealth vertibird hub every conversion installs; the companions above hold each world's landing pad.
    # No native build: its picker is FusionFramework's. Ships data/ packed.
    @{ Name = 'B21_VertibirdTravel'; PluginOnly = $true; Dirs = @(); Files = @('B21_VertibirdTravel.esp', 'B21_VertibirdTravel - Main.ba2') },
    # Standalone mods split out of Tales; BACUP installs the ones the player picks. The TOML feeds
    # their Configure Features page. A mod with a plugin ships data/ packed; B21_DualWield has none, and the game only
    # loads an archive beside its plugin, so it ships loose.
    @{ Name = 'B21_CND'; Dirs = @('F4SE'); Files = @('B21_CND.esp', 'B21_CND.toml') }
    @{ Name = 'B21_Legendary'; Dirs = @('F4SE'); Files = @('B21_Legendary.esp', 'B21_Legendary.toml', 'B21_Legendary - Main.ba2') }
    @{ Name = 'B21_Respawn'; Dirs = @('F4SE'); Files = @('B21_Respawn.esp', 'B21_Respawn.toml', 'B21_Respawn - Main.ba2') }
    @{ Name = 'B21_Teams'; Dirs = @('F4SE'); Files = @('B21_Teams.esp', 'B21_Teams.toml', 'B21_Teams - Main.ba2') }
    @{ Name = 'B21_Challenges'; Dirs = @('F4SE'); Files = @('B21_Challenges.esp', 'B21_Challenges.toml', 'B21_Challenges - Main.ba2') }
    @{ Name = 'B21_FoodSpoilage'; NativeOnly = $true; Dirs = @('F4SE'); Files = @('B21_FoodSpoilage.toml') }
    @{ Name = 'B21_ItemLevels'; Dirs = @('F4SE'); Files = @('B21_ItemLevels.esp', 'B21_ItemLevels.toml') }
    @{ Name = 'B21_Transmog'; NativeOnly = $true; Dirs = @('F4SE'); Files = @('B21_Transmog.toml') }
    # Standalone feature mods for every game; a Starfield conversion needs B21_Vehicles for the vehicles it ships.
    # B21_Vehicles ships data/ packed only: its horns' licence forbids loose sound files (Build-Mod packs the BA2).
    # Conversion patches stay in BACUP even when players download the base mod separately.
    @{ Name = 'B21_Vehicles'; Dirs = @('F4SE'); Files = @('B21_Vehicles.esp', 'B21_Vehicles.toml', 'B21_Vehicles - Main.ba2', 'B21_Vehicles - Textures.ba2')
       Patches = @('B21_Vehicles76', 'B21_VehiclesNV', 'B21_VehiclesLondon') }
    @{ Name = 'B21_Trains'; PatchesOnly = $true; Patches = @('B21_Trains76') }
    @{ Name = 'B21_DualWield'; Dirs = @('F4SE', 'data'); Files = @('B21_DualWield.toml') }
    @{ Name = 'B21_Holsters'; NativeOnly = $true; Dirs = @('F4SE'); Files = @('B21_Holsters.toml') }
    # Its F4SE folder holds runtime.json; each conversion regen writes its own pieces, plugin and catalog beside its ESM.
    @{ Name = 'B21_DestructibleWorld'; Dirs = @('F4SE'); Files = @('B21_DestructibleWorld.esp', 'B21_DestructibleWorld.toml', 'B21_DestructibleWorld - Main.ba2') }
)
$allMods = $bundled + @(@{ Name = $tales })

# The companions players download from Nexus (crates/bacup_driver/resources/companions.toml: nexus is a link, not "zip").
function Get-NexusCompanionNames([string]$Manifest = (Join-Path $PSScriptRoot '..\..\crates\bacup_driver\resources\companions.toml')) {
    $text = [IO.File]::ReadAllText($Manifest)
    foreach ($entry in $text -split '\[\[companion\]\]' | Select-Object -Skip 1) {
        if ($entry -match '(?m)^nexus\s*=\s*"https?://') { [regex]::Match($entry, '(?m)^name\s*=\s*"([^"]+)"').Groups[1].Value }
    }
}

function Invoke-Checked([string]$what, [scriptblock]$cmd) {
    & $cmd
    if ($LASTEXITCODE) { throw "$what failed ($LASTEXITCODE)" }
}

# Throws when a DLL, EXE or PDB in $paths names a folder of this machine (crates/mk_build/src/local_paths.rs).
function Assert-NoLocalPaths([string[]]$paths) {
    $manifest = Join-Path $PSScriptRoot '..\..\Cargo.toml'
    Invoke-Checked 'Local path check' { cargo run -q --release --manifest-path $manifest -p mk_build --bin refuse_local_paths -- @paths }
}

# What tools/xmake/sccache.lua sets for the plugins, for the shipped Rust programs and the C++ their crates compile.
function Set-TrimmedCargoPaths([string]$repo) {
    $roots = @($repo, $env:USERPROFILE | Where-Object { $_ -and $_ -notmatch ' ' } | ForEach-Object { $_.TrimEnd('\') })
    $env:_CL_ = ($roots | ForEach-Object { "/d1trimfile:$_\" }) -join ' '
    $env:CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_RUSTFLAGS = ($roots | ForEach-Object { "--remap-path-prefix=$_=." }) -join ' '
    $env:SCCACHE_C_CUSTOM_CACHE_BUSTER = 'b21-trimmed'
    $env:B21_SHIP = '1' # dev_manifest_dir! in crates/mk_core/src/paths.rs
}

# A no-op build leaves no fresh DLL to stage, so it gets a relink (DLL + stripped PDB with matching GUIDs);
# a build that just linked already wrote both, and relinking it again costs a whole link (minutes for F4FS).
function Invoke-BuildAndRelink([string]$name, [string]$target, [string]$stripped) {
    $before = (Get-Item -LiteralPath $stripped -ErrorAction SilentlyContinue).LastWriteTimeUtc
    Invoke-Checked "xmake build $name" { xmake build -y -j 16 $target }
    $after = (Get-Item -LiteralPath $stripped -ErrorAction SilentlyContinue).LastWriteTimeUtc
    if ($after -and $after -ne $before) { return }
    Write-Host "[$(Get-Date -Format HH:mm:ss)] $name up to date: relinking to restage it"
    Invoke-Checked "xmake relink $name" { xmake build --linkonly -y $target }
}

# Builds the mod's plugin (and archives, unless --esp-only) in its folder. A deploy names them from yaml/plugin.yaml;
# `esp build-mod` and `build pack` would use the folder name.
function Build-NamedPlugin([string]$sourceName, [string[]]$options) {
    $stage = Join-Path ([IO.Path]::GetTempPath()) "$sourceName-pack-$([guid]::NewGuid())"
    Push-Location $modkitTree
    try { Invoke-Checked "plugin build $sourceName" { modkit mod deploy $sourceName --data-dir $stage @options } }
    finally {
        Pop-Location
        Remove-Item -Recurse -Force -LiteralPath $stage -ErrorAction SilentlyContinue
    }
}

# Builds data/ (the xmake hook only warns when that fails), then FusionHUD.esl and an OG-readable (v1) "FusionHUD - Main.ba2".
function Build-FusionHudArchive([string]$sourceName) {
    Invoke-Checked "Pip-Boy assets $sourceName" { uv run python tools/build_pipboy_assets.py }
    Build-NamedPlugin $sourceName @('--skip-compile', '--ba2-target', 'og')
}

function Build-Mod($mod) {
    if (-not $mod.PatchesOnly) { Build-BaseMod $mod }
    foreach ($patch in $mod.Patches) {
        Push-Location $modkitTree
        try { Invoke-Checked "patch build $patch" { modkit esp build-mod $mod.Name --patch $patch } }
        finally { Pop-Location }
    }
}

# A companion from Nexus only stages its scripts, settings and patches (Copy-NexusCompileInputs), so its DLL,
# plugin and archives are not built.
function Build-NexusCompileInputs($mod) {
    $inputs = $mod.Clone()
    $inputs[$(if ($mod.NativeOnly) { 'PatchesOnly' } else { 'PapyrusOnly' })] = $true
    Build-Mod $inputs
}

function Build-BaseMod($mod) {
    $name = $mod.Name
    $sourceName = if ($mod.Source) { $mod.Source } else { $name }
    $target = if ($mod.Target) { $mod.Target } else { $name }
    if ($mod.PapyrusOnly) {
        # Compiled as `modkit mod release` does it: these stand in for the scripts of the mod's Nexus copy.
        Push-Location $modkitTree
        try { Invoke-Checked "papyrus compile $name" { modkit mod compile $sourceName } } finally { Pop-Location }
        return
    }
    if ($mod.PluginOnly) {
        Push-Location $modkitTree
        try {
            Invoke-Checked "papyrus compile $name" { modkit mod compile $sourceName --verify-stock }
            Invoke-Checked "plugin build $name" { modkit esp build-mod $name }
            if (Test-Path (Join-Path $ModsRoot "$name\data")) { Invoke-Checked "ba2 pack $name" { modkit build pack $name --pc --ba2-target og } }
        } finally { Pop-Location }
        return
    }
    Remove-Item Env:\XSE_FO4_MODS_PATH, Env:\XSE_FO4_GAME_PATH -ErrorAction SilentlyContinue  # would install into the game's Data
    # fusion-shaders otherwise builds against its public framework submodule, which lags the private checkout every other mod uses.
    $env:FUSIONFRAMEWORK_DIR = Join-Path $ModsRoot 'fusion-framework-fo4'
    # A previous build's DLLs or removed scripts must not survive into the staged copy.
    if ($name -ne $tales) {
        foreach ($stagedDir in @('F4SE', 'PrismaUI_F4')) { Remove-Item -Recurse -Force -LiteralPath (Join-Path $ModsRoot "$sourceName\$stagedDir") -ErrorAction SilentlyContinue }
        # A native-only build never recompiles scripts, so its committed pex must stay.
        $scriptsDir = Join-Path $ModsRoot "$sourceName\data\Scripts"
        if (-not $mod.NativeOnly -and (Test-Path -LiteralPath $scriptsDir)) { Get-ChildItem -LiteralPath $scriptsDir -Filter '*.pex' -File | Remove-Item -Force }
    }
    Push-Location (Join-Path $ModsRoot $sourceName)
    try {
        if ($name -eq $tales) {
            $stripped = Join-Path $ModsRoot "$name\build\bacup\$name.stripped.pdb"
            Invoke-Checked "xmake configure $name" { xmake f -m releasedbg -o build\bacup -y }
            Invoke-BuildAndRelink $name $name $stripped
            $dll = Join-Path $ModsRoot "$name\F4SE\Plugins\$name.dll"
            if ((Get-PdbGuid $stripped) -ne (Get-DllPdbReference $dll).Guid) { throw "Rebuilt $name DLL does not match its stripped PDB." }
            return
        }
        Invoke-Checked "xmake configure $name" { xmake f -m releasedbg -y }
        Invoke-BuildAndRelink $name $target (Join-Path $ModsRoot "$sourceName\build\$target.stripped.pdb")
        # These standalone builds stage their fresh DLLs and assets in after_build. Install runs after the relink:
        # a target without after_build staging (F4FS) would otherwise ship the pre-relink DLL, whose PDB GUID matches
        # no stripped PDB.
        if ($target -notin 'FusionFramework', 'FusionHUD') { Invoke-Checked "xmake install $name" { xmake install -y $target } }
        # Every later consumer links this import library instead of compiling the framework again (fusionframework_use).
        $frameworkLibDir = Join-Path (Get-Location) 'build\windows\x64\releasedbg'
        if ($target -eq 'FusionFramework' -and (Test-Path -LiteralPath (Join-Path $frameworkLibDir 'FusionFramework.lib'))) {
            $env:FUSIONFRAMEWORK_LIBDIR = $frameworkLibDir
        }
        if ($target -eq 'FusionHUD') { Build-FusionHudArchive $sourceName }
        if ($target -eq 'FusionFramework') { Build-NamedPlugin $sourceName @('--esp-only') }
        if ($mod.NativeOnly) { return }
        Push-Location $modkitTree
        try {
            Invoke-Checked "papyrus compile $name" { modkit mod compile $sourceName --verify-stock }
            if (Test-Path (Join-Path $ModsRoot "$name\yaml\plugin.yaml")) {
                Invoke-Checked "plugin build $name" { modkit esp build-mod $name }
                if (Test-Path (Join-Path $ModsRoot "$name\data")) { Invoke-Checked "ba2 pack $name" { modkit build pack $name --pc --ba2-target og } }
            }
        } finally { Pop-Location }
    } finally { Pop-Location }
}

function Get-DllPdbReference($DllPath) {
    $reader = New-Object System.IO.BinaryReader([System.IO.File]::OpenRead($DllPath))
    try {
        $stream = $reader.BaseStream
        $stream.Position = 0x3C
        $coff = $reader.ReadInt32() + 4
        $stream.Position = $coff + 2
        $sectionCount = $reader.ReadUInt16()
        $stream.Position = $coff + 16
        $optionalSize = $reader.ReadUInt16()
        $optional = $coff + 20
        # PE32+ only: the debug data directory is entry 6 of the table at +112.
        $stream.Position = $optional + 112 + 6 * 8
        $debugRva = $reader.ReadUInt32()
        $debugSize = $reader.ReadUInt32()
        $debugOffset = $null
        for ($i = 0; $i -lt $sectionCount; $i++) {
            $stream.Position = $optional + $optionalSize + $i * 40 + 8
            $virtualSize = $reader.ReadUInt32()
            $virtualAddress = $reader.ReadUInt32()
            $null = $reader.ReadUInt32()
            $rawPointer = $reader.ReadUInt32()
            if ($debugRva -ge $virtualAddress -and $debugRva -lt $virtualAddress + $virtualSize) {
                $debugOffset = $debugRva - $virtualAddress + $rawPointer
            }
        }
        if ($null -eq $debugOffset) { return $null }
        for ($entry = 0; $entry -lt [int]($debugSize / 28); $entry++) {
            $stream.Position = $debugOffset + $entry * 28 + 12
            if ($reader.ReadUInt32() -ne 2) { continue }
            $dataSize = $reader.ReadUInt32()
            $null = $reader.ReadUInt32()
            $stream.Position = $reader.ReadUInt32()
            if ([Text.Encoding]::ASCII.GetString($reader.ReadBytes(4)) -ne "RSDS") { continue }
            $guid = [BitConverter]::ToString($reader.ReadBytes(16))
            $null = $reader.ReadUInt32()
            $path = [Text.Encoding]::UTF8.GetString($reader.ReadBytes($dataSize - 24)).TrimEnd([char]0)
            return @{ Guid = $guid; Path = $path }
        }
        return $null
    } finally {
        $reader.Dispose()
    }
}

function Get-PdbGuid($PdbPath) {
    $reader = New-Object System.IO.BinaryReader([System.IO.File]::OpenRead($PdbPath))
    try {
        $stream = $reader.BaseStream
        if ([Text.Encoding]::ASCII.GetString($reader.ReadBytes(24)) -ne "Microsoft C/C++ MSF 7.00") {
            throw "Not an MSF 7.00 PDB: $PdbPath"
        }
        $stream.Position = 32
        $blockSize = $reader.ReadUInt32()
        $stream.Position = 44
        $directoryBytes = $reader.ReadUInt32()
        $stream.Position = 52
        $blockMap = $reader.ReadUInt32()
        $directoryBlockCount = [int][Math]::Ceiling($directoryBytes / $blockSize)
        $stream.Position = [int64]$blockMap * $blockSize
        $directoryBlocks = @(for ($i = 0; $i -lt $directoryBlockCount; $i++) { $reader.ReadUInt32() })
        $directory = New-Object System.IO.MemoryStream
        foreach ($block in $directoryBlocks) {
            $stream.Position = [int64]$block * $blockSize
            $chunk = $reader.ReadBytes([int]$blockSize)
            $directory.Write($chunk, 0, $chunk.Length)
        }
        $directory.Position = 0
        $dir = New-Object System.IO.BinaryReader($directory)
        $streamCount = $dir.ReadUInt32()
        $streamZeroSize = $dir.ReadUInt32()
        $streamZeroBlocks = if ($streamZeroSize -eq [uint32]::MaxValue) { 0 } else { [int][Math]::Ceiling($streamZeroSize / $blockSize) }
        # The PDB info stream (1) starts after the remaining sizes and stream 0's block list.
        $directory.Position = 4 + 4 * $streamCount + 4 * $streamZeroBlocks
        $infoBlock = $dir.ReadUInt32()
        $stream.Position = [int64]$infoBlock * $blockSize + 12
        return [BitConverter]::ToString($reader.ReadBytes(16))
    } finally {
        $reader.Dispose()
    }
}
