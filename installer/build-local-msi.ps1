param(
    [Parameter(Mandatory)]
    [ValidateSet('x64', 'arm64')]
    [string] $Architecture,
    [Parameter(Mandatory)]
    [string] $Target,
    [Parameter(Mandatory)]
    [version] $Version
)

$ErrorActionPreference = 'Stop'

$publisher = 'CN=Atlas Plus Explorer Local'
$store = [Security.Cryptography.X509Certificates.X509Store]::new('My', 'CurrentUser')
try {
    $store.Open('ReadOnly')
    $certificate = $store.Certificates.Find('FindByApplicationPolicy', '1.3.6.1.5.5.7.3.3', $false) |
        Where-Object { $_.Subject -ceq $publisher -and $_.HasPrivateKey -and $_.NotAfter -gt (Get-Date) } |
        Sort-Object NotAfter -Descending | Select-Object -First 1
} finally {
    $store.Dispose()
}
if (!$certificate) {
    $certificate = New-SelfSignedCertificate -Type CodeSigningCert -Subject $publisher `
        -FriendlyName 'Atlas+ Local Explorer Build' -CertStoreLocation 'Cert:\CurrentUser\My' `
        -KeyExportPolicy NonExportable -NotAfter (Get-Date).AddYears(5)
}
$env:ATLAS_EXPLORER_CERTIFICATE = [Convert]::ToBase64String($certificate.RawData)
$env:ATLAS_EXPLORER_LOCAL = '1'

Write-Output "==> Building release ($Architecture : $Target)..."
cargo build --release --locked --target $Target
if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }

$repo = (Resolve-Path (Join-Path $PSScriptRoot '..')).Path
$binDir = Join-Path $repo "target/$Target/release"
$explorerDir = Join-Path $repo "target/explorer-local-msi/$Architecture"
$app = Join-Path $binDir 'atlas-terminal.exe'
& (Join-Path $PSScriptRoot 'explorer/preview.ps1') -AtlasExe $app -TargetArchitecture $Architecture `
    -Version $Version -DistributionDir $explorerDir -LocalCertificateThumbprint $certificate.Thumbprint

$distDir = Join-Path $repo 'dist'
New-Item -ItemType Directory -Path $distDir -Force | Out-Null
$outMsi = Join-Path $distDir "AtlasTerminal-Setup-$Version-$Architecture.msi"
$wixSource = Join-Path $PSScriptRoot 'atlas-terminal.wxs'
Write-Output "==> Packaging $outMsi with the optional Explorer extension..."
wix build $wixSource -arch $Architecture -d "Version=$Version" -d "BinDir=$binDir" -d "ExplorerDir=$explorerDir" -o $outMsi
if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
Write-Output "==> Done: $outMsi"
