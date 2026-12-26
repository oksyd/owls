#Requires -Version 5.1
#Requires -RunAsAdministrator
[CmdletBinding()]
param()

$ErrorActionPreference = 'Stop'
$name = 'Owls Service'
$directory = Join-Path ([Environment]::GetFolderPath('ProgramFiles')) 'Owls'
$binary = Join-Path $directory 'owls.exe'
$sc = Join-Path ([Environment]::SystemDirectory) 'sc.exe'

if (-not [Environment]::Is64BitProcess) { throw 'Use 64-bit PowerShell.' }
$servicePath = "HKLM:\SYSTEM\CurrentControlSet\Services\$name"
$image = Get-ItemPropertyValue -LiteralPath $servicePath -Name ImagePath
if ($image -ne ('"{0}" daemon --service' -f $binary)) { throw "Unexpected service path for $name." }
if ((Get-Item -LiteralPath $directory).Attributes -band [IO.FileAttributes]::ReparsePoint) {
    throw "Refusing to follow reparse point $directory."
}

$service = Get-Service -Name $name
try {
    if ($service.Status -ne 'Stopped') {
        $service.Stop()
        $service.WaitForStatus('Stopped', [TimeSpan]::FromSeconds(20))
    }
} finally {
    $service.Dispose()
}

& $sc delete $name
if ($LASTEXITCODE -ne 0) { throw 'Service registration could not be removed.' }
if (Test-Path -LiteralPath $binary) { Remove-Item -LiteralPath $binary }
foreach ($fileName in 'LICENSE', 'icons.LICENSE', 'fonts.LICENSE') {
    $notice = Join-Path $directory $fileName
    if (Test-Path -LiteralPath $notice -PathType Leaf) { Remove-Item -LiteralPath $notice }
}
if (-not (Get-ChildItem -LiteralPath $directory -Force)) { [IO.Directory]::Delete($directory) }
