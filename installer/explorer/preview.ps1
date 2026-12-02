[CmdletBinding()]
param(
    [ValidateSet('Build', 'Install', 'Uninstall')]
    [string] $Action = 'Build',
    [string] $AtlasExe,
    [ValidateSet('x64', 'arm64')]
    [string] $TargetArchitecture,
    [string] $DistributionDir,
    [version] $Version,
    [string] $SigningPfx,
    [securestring] $SigningPassword,
    [ValidatePattern('^[a-fA-F0-9]{40}$')]
    [string] $LocalCertificateThumbprint
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'

function Invoke-Checked([string] $Program, [string[]] $Arguments) {
    & $Program @Arguments
    if ($LASTEXITCODE -ne 0) {
        throw "$(Split-Path $Program -Leaf) failed with exit code $LASTEXITCODE."
    }
}

function Get-ExecutableMachine([string] $Path) {
    $reader = [System.IO.BinaryReader]::new([System.IO.File]::OpenRead($Path))
    try {
        if ($reader.ReadUInt16() -ne 0x5a4d) { throw "Invalid Windows executable $Path" }
        $reader.BaseStream.Position = 0x3c
        $reader.BaseStream.Position = $reader.ReadUInt32()
        if ($reader.ReadUInt32() -ne 0x4550) { throw "Invalid PE header in $Path" }
        return $reader.ReadUInt16()
    } finally {
        $reader.Dispose()
    }
}

$repo = (Resolve-Path (Join-Path $PSScriptRoot '../..')).Path
[xml] $package = Get-Content -Raw (Join-Path $PSScriptRoot 'AppxManifest.xml')
$identity = $package.Package.Identity
$distribution = [bool]$DistributionDir
$localDistribution = [bool]$LocalCertificateThumbprint
if ($distribution) {
    if ($Action -ne 'Build' -or !$AtlasExe -or !$TargetArchitecture -or !$Version) {
        throw 'Distribution builds require AtlasExe, TargetArchitecture and Version.'
    }
    if ($localDistribution) {
        $identity.SetAttribute('Name', 'AtlasPlus.Explorer.Local')
        $identity.SetAttribute('Publisher', 'CN=Atlas Plus Explorer Local')
        $clsid = 'C599C479-349B-4A90-AAC5-CDE761D936C4'
        $fileClsid = 'B8483FA6-38C1-4F32-B069-69598F6878BE'
    } else {
        if (!$SigningPfx -or !$SigningPassword) { throw 'Release builds require a signing PFX and password.' }
        $identity.SetAttribute('Name', 'AtlasPlus.Explorer')
        $identity.SetAttribute('Publisher', 'CN=Atlas Plus Explorer Extension')
        $clsid = 'F05AEDCC-A71E-43BB-87E9-BBE959B49395'
        $fileClsid = '8AF6D957-020D-46ED-91DB-DFF209D574C5'
    }
    # Keep the package revision in sync with src/explorer_integration.rs.
    $identity.SetAttribute('Version', "$($Version.Major).$($Version.Minor).$($Version.Build).2")
    $package.Package.Properties.DisplayName = 'Atlas+ Explorer Extension'
    $classes = @{
        'D982643B-B588-41D9-9292-D00C485DE393' = $clsid
        '084F6C9C-03B2-4213-8DEE-C4E6C17B5894' = $fileClsid
    }
    foreach ($class in $package.SelectNodes('//*[local-name()="SurrogateServer"]/*[local-name()="Class"]')) {
        $class.SetAttribute('Id', $classes[$class.Id])
        $class.SetAttribute('Path', "Explorer\$($identity.Version)\atlas_explorer_command.dll")
    }
    foreach ($verb in $package.SelectNodes('//*[local-name()="Verb"]')) {
        $verb.SetAttribute('Clsid', $classes[$verb.Clsid])
    }
}
$publisher = $identity.Publisher
$name = $identity.Name

if (!$TargetArchitecture) {
    $TargetArchitecture = [System.Runtime.InteropServices.RuntimeInformation]::OSArchitecture.ToString()
}
switch ($TargetArchitecture) {
    'Arm64' { $arch = 'arm64'; $target = 'aarch64-pc-windows-msvc'; $machine = 0xaa64 }
    'X64'   { $arch = 'x64'; $target = 'x86_64-pc-windows-msvc'; $machine = 0x8664 }
    default { throw 'The Explorer preview supports x64 and ARM64 Windows 11.' }
}

$kind = if ($localDistribution) { 'explorer-local' } elseif ($distribution) { 'explorer-distribution' } else { 'explorer-preview' }
$output = Join-Path $repo "target/$kind/$arch"
$trustStore = 'Cert:\LocalMachine\TrustedPeople'
$trustRecord = Join-Path $output 'trusted-certificate.txt'

function Assert-Administrator {
    $user = [Security.Principal.WindowsIdentity]::GetCurrent()
    $principal = [Security.Principal.WindowsPrincipal]::new($user)
    if (!$principal.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)) {
        throw 'Run this action in an elevated PowerShell under the same Windows account.'
    }
}

if ($Action -eq 'Uninstall') {
    if (Test-Path -LiteralPath $trustRecord) { Assert-Administrator }
    Get-AppxPackage -Name $name | Where-Object { $_.Publisher -eq $publisher } | Remove-AppxPackage
    if (Test-Path -LiteralPath $trustRecord) {
        $thumbprint = (Get-Content -Raw -LiteralPath $trustRecord).Trim()
        if ($thumbprint -match '^[0-9a-fA-F]{40}$') {
            $trusted = Get-Item -LiteralPath "$trustStore\$thumbprint" -ErrorAction SilentlyContinue
            if ($trusted -and $trusted.Subject -eq $publisher) {
                Remove-Item -LiteralPath $trusted.PSPath
            }
        }
        Remove-Item -LiteralPath $trustRecord
    }
    return
}

$sdkRoot = Join-Path ${env:ProgramFiles(x86)} 'Windows Kits/10/bin'
$hostArch = [System.Runtime.InteropServices.RuntimeInformation]::ProcessArchitecture.ToString().ToLowerInvariant()
$sdk = Get-ChildItem -LiteralPath $sdkRoot -Directory |
    Where-Object { $_.Name -match '^10\.\d+\.\d+\.\d+$' } |
    Sort-Object { [version] $_.Name } -Descending |
    ForEach-Object { Join-Path $_.FullName $hostArch } |
    Where-Object { Test-Path -LiteralPath (Join-Path $_ 'makeappx.exe') } |
    Select-Object -First 1
if (!$sdk) {
    throw 'Install the Windows SDK to get MakeAppx, SignTool, and MT.'
}

$appDir = Join-Path $output 'app'
$app = Join-Path $appDir 'atlas-terminal.exe'
$dll = Join-Path $appDir 'atlas_explorer_command.dll'
$msix = Join-Path $output 'AtlasExplorer.Identity.msix'

if ($Action -eq 'Install') {
    if (!(Test-Path -LiteralPath $msix) -or !(Test-Path -LiteralPath $app) -or !(Test-Path -LiteralPath $dll)) {
        throw 'Build the Explorer preview before installing it.'
    }
    Assert-Administrator

    $certificate = Get-ChildItem Cert:\CurrentUser\My -CodeSigningCert |
        Where-Object { $_.Subject -eq $publisher -and $_.HasPrivateKey -and $_.NotAfter -gt (Get-Date) } |
        Sort-Object NotAfter -Descending | Select-Object -First 1
    if (!$certificate) {
        $certificate = New-SelfSignedCertificate -Type CodeSigningCert -Subject $publisher `
            -FriendlyName 'Atlas+ Explorer Preview' -CertStoreLocation 'Cert:\CurrentUser\My'
    }

    $signedMsix = Join-Path $output 'AtlasExplorer.Identity.Signed.msix'
    Copy-Item -LiteralPath $msix -Destination $signedMsix -Force
    Invoke-Checked (Join-Path $sdk 'signtool.exe') @('sign', '/fd', 'SHA256', '/sha1', $certificate.Thumbprint, $signedMsix)

    $trustedCert = "$trustStore\$($certificate.Thumbprint)"
    $wasTrusted = Test-Path -LiteralPath $trustedCert
    if (!$wasTrusted) {
        $publicCert = Join-Path $output 'AtlasExplorer.Dev.cer'
        Export-Certificate -Cert $certificate -FilePath $publicCert | Out-Null
        Import-Certificate -FilePath $publicCert -CertStoreLocation $trustStore | Out-Null
    }
    try {
        Add-AppxPackage -Path $signedMsix -ExternalLocation $appDir -ForceUpdateFromAnyVersion
    } catch {
        if (!$wasTrusted -and (Test-Path -LiteralPath $trustedCert)) {
            Remove-Item -LiteralPath $trustedCert
        }
        throw
    }
    if (!$wasTrusted) {
        Set-Content -LiteralPath $trustRecord -Value $certificate.Thumbprint
    }
    $registered = Get-AppxPackage -Name $name | Where-Object { $_.Publisher -eq $publisher }
    if (!$registered) {
        throw 'Windows did not report the Explorer preview as registered.'
    }
    $registered | Select-Object Name, PackageFullName, Status
    return
}

if (!$distribution -and (Get-AppxPackage -Name $name | Where-Object { $_.Publisher -eq $publisher })) {
    throw 'Uninstall the registered preview before rebuilding its external app directory.'
}

if ($AtlasExe) {
    $AtlasExe = (Resolve-Path -LiteralPath $AtlasExe).Path
} else {
    Invoke-Checked 'cargo' @('build', '--locked', '--manifest-path', (Join-Path $repo 'Cargo.toml'), '--bin', 'atlas-terminal', '--target', $target, '--target-dir', (Join-Path $repo 'target'))
    $AtlasExe = Join-Path $repo "target/$target/debug/atlas-terminal.exe"
}
if ((Get-ExecutableMachine $AtlasExe) -ne $machine) {
    throw "The Atlas executable must match the $arch Explorer architecture."
}

$buildDir = Join-Path $repo 'target/explorer-build'
$buildArgs = @('build', '--locked', '--release', '--manifest-path', (Join-Path $PSScriptRoot 'Cargo.toml'), '--target', $target, '--target-dir', $buildDir)
if ($localDistribution) { $buildArgs += @('--features', 'local-distribution') }
elseif ($distribution) { $buildArgs += @('--features', 'distribution') }
Invoke-Checked 'cargo' $buildArgs

$manifestDir = Join-Path $output 'manifest'
$assetDir = Join-Path $(if ($distribution) { $manifestDir } else { $appDir }) 'Assets'
New-Item -ItemType Directory -Force -Path $manifestDir, $assetDir | Out-Null
$dllDestination = if ($distribution) { Join-Path $manifestDir 'atlas_explorer_command.dll' } else { $dll }
Copy-Item -LiteralPath (Join-Path $buildDir "$target/release/atlas_explorer_command.dll") -Destination $dllDestination -Force
if (!$distribution) {
    Copy-Item -LiteralPath $AtlasExe -Destination $app -Force
    New-Item -ItemType File -Force -Path (Join-Path $appDir 'portable.txt') | Out-Null
}

Add-Type -AssemblyName System.Drawing
$image = [System.Drawing.Image]::FromFile((Join-Path $repo 'assets/app-icon.png'))
try {
    foreach ($size in 44, 50, 150) {
        $bitmap = [System.Drawing.Bitmap]::new($image, $size, $size)
        try {
            $bitmap.Save((Join-Path $assetDir "Logo$size.png"), [System.Drawing.Imaging.ImageFormat]::Png)
        } finally {
            $bitmap.Dispose()
        }
    }
} finally {
    $image.Dispose()
}

$identity.SetAttribute('ProcessorArchitecture', $arch)
$package.Save((Join-Path $manifestDir 'AppxManifest.xml'))

if (!$distribution) {
    $appManifest = Join-Path $output 'atlas-terminal.manifest'
    $mt = Join-Path $sdk 'mt.exe'
    & $mt '-nologo' "-inputresource:$app;#1" "-out:$appManifest"
    if ($LASTEXITCODE -eq 0) {
        [xml] $win32Manifest = Get-Content -Raw $appManifest
    } else {
        [xml] $win32Manifest = '<assembly xmlns="urn:schemas-microsoft-com:asm.v1" manifestVersion="1.0"><assemblyIdentity name="AtlasPlus" version="1.0.0.0" type="win32"/></assembly>'
    }
    $msixNamespace = 'urn:schemas-microsoft-com:msix.v1'
    $msixElement = $win32Manifest.DocumentElement.GetElementsByTagName('msix', $msixNamespace) | Select-Object -First 1
    if (!$msixElement) {
        $msixElement = $win32Manifest.CreateElement('msix', $msixNamespace)
        [void] $win32Manifest.DocumentElement.AppendChild($msixElement)
    }
    $msixElement.SetAttribute('packageName', $name)
    $msixElement.SetAttribute('publisher', $publisher)
    $msixElement.SetAttribute('applicationId', $package.Package.Applications.Application.Id)
    $win32Manifest.Save($appManifest)
    Invoke-Checked $mt @('-nologo', '-manifest', $appManifest, "-outputresource:$app;#1")
}

Invoke-Checked (Join-Path $sdk 'makeappx.exe') @('pack', '/o', '/nv', '/d', $manifestDir, '/p', $msix)
if ($localDistribution) {
    Invoke-Checked (Join-Path $sdk 'signtool.exe') @('sign', '/fd', 'SHA256', '/sha1', $LocalCertificateThumbprint, $msix)
} elseif ($distribution) {
    $pfx = Get-PfxData -FilePath $SigningPfx -Password $SigningPassword
    $signer = @($pfx.EndEntityCertificates)
    if ($signer.Count -ne 1 -or $signer[0].Subject -cne $publisher) {
        throw "The signing PFX must contain one leaf certificate with subject $publisher."
    }
    $personalCert = "Cert:\CurrentUser\My\$($signer[0].Thumbprint)"
    $alreadyImported = Test-Path -LiteralPath $personalCert
    try {
        Import-PfxCertificate -FilePath $SigningPfx -Password $SigningPassword -CertStoreLocation 'Cert:\CurrentUser\My' | Out-Null
        Invoke-Checked (Join-Path $sdk 'signtool.exe') @('sign', '/fd', 'SHA256', '/sha1', $signer[0].Thumbprint, $msix)
    } finally {
        if (!$alreadyImported -and (Test-Path -LiteralPath $personalCert)) {
            Remove-Item -LiteralPath $personalCert -DeleteKey
        }
    }
}
if ($distribution) {
    New-Item -ItemType Directory -Force -Path $DistributionDir | Out-Null
    Copy-Item -LiteralPath $msix -Destination (Join-Path $DistributionDir 'AtlasExplorer.msix') -Force
}
Get-Item -LiteralPath $msix | Select-Object FullName, Length
