param(
    [string] $BinDir = 'target/release',
    [Parameter(Mandatory)] [string] $Destination
)

$ErrorActionPreference = 'Stop'
$binary = Join-Path $BinDir 'owls.exe'
$directory = Split-Path -Parent $Destination
if ($directory) {
    New-Item -ItemType Directory -Path $directory -Force | Out-Null
}

$stage = [IO.Directory]::CreateTempSubdirectory('owls-').FullName
try {
    Copy-Item -LiteralPath $binary, 'LICENSE', "$PSScriptRoot/README.md",
        "$PSScriptRoot/install.ps1", "$PSScriptRoot/uninstall.ps1" -Destination $stage
    Copy-Item src/ui/assets/icons/LICENSE "$stage/icons.LICENSE"
    Copy-Item src/ui/assets/fonts/LICENSE "$stage/fonts.LICENSE"
    Compress-Archive -Path "$stage/*" -DestinationPath "$Destination.zip" -Force
    Copy-Item -LiteralPath $binary -Destination "$Destination.exe"
} finally {
    Remove-Item -LiteralPath $stage -Recurse -Force
}
