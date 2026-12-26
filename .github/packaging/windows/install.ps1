#Requires -Version 5.1
#Requires -RunAsAdministrator
[CmdletBinding()]
param([string] $SourceDirectory = $PSScriptRoot)

$ErrorActionPreference = 'Stop'
$name = 'Owls Service'
$source = Join-Path $SourceDirectory 'owls.exe'
$directory = Join-Path ([Environment]::GetFolderPath('ProgramFiles')) 'Owls'
$binary = Join-Path $directory 'owls.exe'
$image = '"{0}" daemon --service' -f $binary
$state = Join-Path ([Environment]::GetFolderPath('CommonApplicationData')) 'Owls'
$sc = Join-Path ([Environment]::SystemDirectory) 'sc.exe'
$licenses = @{
    'LICENSE' = '..\..\..\LICENSE'
    'icons.LICENSE' = '..\..\..\src\ui\assets\icons\LICENSE'
    'fonts.LICENSE' = '..\..\..\src\ui\assets\fonts\LICENSE'
}

if (-not [Environment]::Is64BitProcess) { throw 'Use 64-bit PowerShell.' }
if (-not (Test-Path -LiteralPath $source -PathType Leaf)) { throw "Missing $source" }
if (Get-Service -Name $name -ErrorAction SilentlyContinue) { throw "$name is already installed." }
if (Test-Path -LiteralPath $directory) { throw "Refusing to overwrite $directory." }

function Initialize-OwlsDirectory {
    param([string] $Path, [switch] $AllowUserRead)

    # Keep configuration private. Grant Users only read/execute on the shared application.
    $sddl = 'O:BAD:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)'
    $expected = @{
        'S-1-5-18' = [Security.AccessControl.FileSystemRights]::FullControl
        'S-1-5-32-544' = [Security.AccessControl.FileSystemRights]::FullControl
    }
    if ($AllowUserRead) {
        $sddl += '(A;OICI;0x1200a9;;;BU)'
        $expected['S-1-5-32-545'] = [Security.AccessControl.FileSystemRights]::ReadAndExecute -bor [Security.AccessControl.FileSystemRights]::Synchronize
    }
    if (Test-Path -LiteralPath $Path) {
        if ($AllowUserRead) { throw "Refusing to reuse $Path." }
        # Existing state is verified below, never re-permissioned.
    } else {
        $permissions = [Security.AccessControl.DirectorySecurity]::new()
        $permissions.SetSecurityDescriptorSddlForm($sddl)
        $folder = [IO.DirectoryInfo]::new($Path)
        if ($PSVersionTable.PSEdition -eq 'Desktop') {
            $folder.Create($permissions)
        } else {
            [IO.FileSystemAclExtensions]::Create($folder, $permissions)
        }
    }
    $item = Get-Item -LiteralPath $Path
    if (-not $item.PSIsContainer -or ($item.Attributes -band [IO.FileAttributes]::ReparsePoint)) {
        throw "Expected a regular directory at $Path."
    }
    $actual = Get-Acl -LiteralPath $Path
    $sidType = [Security.Principal.SecurityIdentifier]
    $rules = @($actual.GetAccessRules($true, $true, $sidType))
    if (-not $actual.AreAccessRulesProtected -or $actual.GetOwner($sidType).Value -ne 'S-1-5-32-544' -or $rules.Count -ne $expected.Count) {
        throw "Unexpected owner or access rules at $Path."
    }
    foreach ($rule in $rules) {
        $sid = $rule.IdentityReference.Value
        if (-not $expected.ContainsKey($sid) -or $rule.AccessControlType -ne 'Allow' -or
            $rule.FileSystemRights -ne $expected[$sid] -or
            $rule.InheritanceFlags -ne 'ContainerInherit, ObjectInherit' -or $rule.PropagationFlags -ne 'None') {
            throw "Unexpected permissions at $Path. Inspect the directory before installation."
        }
        $expected.Remove($sid)
    }
}

function Copy-NewOwlsFile {
    param([string] $SourcePath, [string] $Destination)

    # Create the file under the protected ACL without inheriting the source file's ACL.
    $item = Get-Item -LiteralPath $SourcePath
    if ($item.Attributes -band [IO.FileAttributes]::ReparsePoint) {
        throw "Expected a regular file at $SourcePath."
    }
    $reader = [IO.File]::OpenRead($item.FullName)
    try {
        $writer = [IO.File]::Open($Destination, [IO.FileMode]::CreateNew, [IO.FileAccess]::Write)
        try {
            $created.Add($Destination)
            $reader.CopyTo($writer)
        } finally {
            $writer.Dispose()
        }
    } finally {
        $reader.Dispose()
    }
}

Initialize-OwlsDirectory -Path $state
Initialize-OwlsDirectory -Path $directory -AllowUserRead
$created = [Collections.Generic.List[string]]::new()
try {
    Copy-NewOwlsFile -SourcePath $source -Destination $binary
    foreach ($fileName in $licenses.Keys) {
        $license = Join-Path $SourceDirectory $fileName
        if (-not (Test-Path -LiteralPath $license -PathType Leaf)) {
            $license = Join-Path $PSScriptRoot ($licenses[$fileName])
        }
        if (Test-Path -LiteralPath $license -PathType Leaf) {
            Copy-NewOwlsFile -SourcePath $license -Destination (Join-Path $directory $fileName)
        }
    }
    # New-Service defaults to LocalSystem without credentials. Verify before starting.
    New-Service -Name $name -DisplayName $name -StartupType Automatic `
        -BinaryPathName $image `
        -Description 'Local Owls hardware monitoring service' | Out-Null
} catch {
    foreach ($file in $created) { Remove-Item -LiteralPath $file }
    if (-not (Get-ChildItem -LiteralPath $directory -Force)) { [IO.Directory]::Delete($directory) }
    throw
}

try {
    $registration = Get-ItemProperty -LiteralPath "HKLM:\SYSTEM\CurrentControlSet\Services\$name"
    if ($registration.ImagePath -ne $image -or $registration.ObjectName -ne 'LocalSystem') {
        throw 'Unexpected Owls service image or account.'
    }
    & $sc failure $name reset= 86400 actions= restart/10000/restart/60000/restart/3600000
    if ($LASTEXITCODE -ne 0) { throw 'Could not configure service recovery.' }
    & $sc failureflag $name 1
    if ($LASTEXITCODE -ne 0) { throw 'Could not enable service recovery.' }
    Start-Service -Name $name
} catch {
    & (Join-Path $PSScriptRoot 'uninstall.ps1')
    throw
}
