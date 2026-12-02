$ErrorActionPreference = 'Stop'
$env:PSModulePath = "$PSHOME\Modules"
$ownershipPath = 'HKLM:\SOFTWARE\AtlasPlus\ExplorerTrust'
$mutex = [Threading.Mutex]::new($false, 'Global\AtlasPlus.ExplorerTrust')

try {
    try {
        $locked = $mutex.WaitOne(30000)
    } catch [Threading.AbandonedMutexException] {
        $locked = $true
    }
    if (!$locked) { exit 2 }

    $certificate = [Security.Cryptography.X509Certificates.X509Certificate2]::new(
        [Convert]::FromBase64String($certificateData)
    )
    if ($certificate.Subject -cne $publisher) { exit 2 }
    $thumbprint = $certificate.Thumbprint
    $store = [Security.Cryptography.X509Certificates.X509Store]::new('TrustedPeople', 'LocalMachine')

    if ($trustAction -eq 'add') {
        $store.Open('ReadWrite')
        if (!$store.Certificates.Find('FindByThumbprint', $thumbprint, $false).Count) {
            $store.Add($certificate)
            try {
                if (!(Test-Path -LiteralPath $ownershipPath)) { New-Item -Path $ownershipPath -Force | Out-Null }
                New-ItemProperty -LiteralPath $ownershipPath -Name $thumbprint -Value 1 -PropertyType DWord -Force | Out-Null
            } catch {
                $store.Remove($certificate)
                throw
            }
        }
    } elseif ($trustAction -eq 'remove') {
        $owned = (Get-ItemProperty -LiteralPath $ownershipPath -ErrorAction SilentlyContinue).$thumbprint
        if ($owned -eq 1) {
            $otherUsers = Get-AppxPackage -AllUsers -Name $name |
                Where-Object Publisher -CEQ $certificate.Subject |
                ForEach-Object PackageUserInformation |
                Where-Object { $_ -and $_.InstallState -eq 'Installed' }
            if (!$otherUsers) {
                $store.Open('ReadWrite')
                $store.Remove($certificate)
                Remove-ItemProperty -LiteralPath $ownershipPath -Name $thumbprint
            }
        }
    } else {
        exit 2
    }
    exit 0
} catch {
    exit 2
} finally {
    if ($store) { $store.Dispose() }
    if ($locked) { $mutex.ReleaseMutex() }
    $mutex.Dispose()
}
