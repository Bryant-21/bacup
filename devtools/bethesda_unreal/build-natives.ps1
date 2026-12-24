#Requires -Version 7.0
[CmdletBinding()]
param(
    [string]$OutputDirectory = "$PSScriptRoot/bin/Debug/net10.0"
)

$ErrorActionPreference = 'Stop'
$PSNativeCommandUseErrorActionPreference = $true
if (-not $IsWindows -or -not [Environment]::Is64BitProcess) {
    throw 'The Unreal reader native decoder requires Windows x64 PowerShell.'
}

$repoRoot = Split-Path (Split-Path $PSScriptRoot)
$workRoot = Join-Path $repoRoot 'tmp/imperialcity/cue-native'
$source = Join-Path $workRoot 'source'
$build = Join-Path $workRoot 'build'
$cueCommit = '1e3293d4b3ecaf6ef3d73641b9ffe47fa4cf1562'
$aclCommit = '414689d5cff4286a7898487a46dc5e48005d38da'
$rtmCommit = 'd7982f2b2524feeb322f424b29cf43df30b5d5b7'
$aclPath = 'CUE4Parse-Natives/ACL/external/acl'
$rtmPath = 'external/rtm'

New-Item -ItemType Directory -Force $workRoot | Out-Null
if (-not (Test-Path "$source/.git")) {
    git clone --no-checkout https://github.com/FabianFG/CUE4Parse.git $source
    git -C $source checkout --detach $cueCommit
}
if ((git -C $source rev-parse HEAD) -ne $cueCommit) {
    throw "CUE4Parse checkout must be pinned to $cueCommit."
}
git -C $source diff --exit-code --ignore-submodules=dirty HEAD -- CUE4Parse-Natives
git -C $source submodule update --init -- $aclPath
$acl = Join-Path $source $aclPath
git -C $acl submodule update --init -- $rtmPath
$rtm = Join-Path $acl $rtmPath
foreach ($dependency in @(@($acl, $aclCommit), @($rtm, $rtmCommit))) {
    if ((git -C $dependency[0] rev-parse HEAD) -ne $dependency[1]) {
        throw "Unexpected dependency revision: $($dependency[0])."
    }
    git -C $dependency[0] diff --exit-code --ignore-submodules=dirty HEAD
}
if (Test-Path "$source/CUE4Parse-Natives/Oodle/external/oodle2/core") {
    throw 'Use a clean source checkout without optional proprietary Oodle sources.'
}

cmake -S "$source/CUE4Parse-Natives" -B $build -A x64
cmake --build $build --config Release --parallel 4
$dll = Join-Path $build 'Release/CUE4Parse-Natives.dll'
$handle = [Runtime.InteropServices.NativeLibrary]::Load($dll)
try {
    foreach ($symbol in @('IsFeatureAvailable', 'nAllocate', 'nDeallocate',
        'nCompressedTracks_IsValid', 'nTracksHeader_SetDefaultScale', 'nReadACLData', 'nReadCurveACLData')) {
        [void][Runtime.InteropServices.NativeLibrary]::GetExport($handle, $symbol)
    }
}
finally {
    [Runtime.InteropServices.NativeLibrary]::Free($handle)
}

New-Item -ItemType Directory -Force $OutputDirectory | Out-Null
Copy-Item -LiteralPath $dll -Destination $OutputDirectory
Copy-Item -LiteralPath "$source/LICENSE" -Destination "$OutputDirectory/CUE4Parse-Natives.LICENSE.txt"
Copy-Item -LiteralPath "$acl/LICENSE" -Destination "$OutputDirectory/ACL.LICENSE.txt"
Copy-Item -LiteralPath "$rtm/LICENSE" -Destination "$OutputDirectory/RTM.LICENSE.txt"
Get-FileHash -Algorithm SHA256 (Join-Path $OutputDirectory 'CUE4Parse-Natives.dll')
