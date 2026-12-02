$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'
[Console]::OutputEncoding = [Text.UTF8Encoding]::new($false)
$identities = [ordered]@{
    'AtlasPlus.Explorer' = 'CN=Atlas Plus Explorer Extension'
    'AtlasPlus.Explorer.Local' = 'CN=Atlas Plus Explorer Local'
}
$certificate = if ($certificateData) {
    $cert = [Security.Cryptography.X509Certificates.X509Certificate2]::new(
        [Convert]::FromBase64String($certificateData)
    )
    if ($cert.Subject -cne $publisher) { throw 'The Explorer signing certificate has the wrong publisher.' }
    $cert
}

$ownershipPath = 'HKLM:\SOFTWARE\AtlasPlus\ExplorerTrust'
$cleanupPath = 'HKCU:\Software\AtlasPlus\ExplorerTrust'
$directory = [Text.Encoding]::Unicode.GetString([Convert]::FromBase64String($directoryData))
$package = Join-Path $directory 'AtlasExplorer.msix'
$stagedRoot = Join-Path $directory 'Explorer'

function Get-InstalledExplorerPackages {
    Get-AppxPackage -Name 'AtlasPlus.Explorer*' | Where-Object {
        $_.Name -cin $identities.Keys -and $_.Publisher -ceq $identities[$_.Name]
    }
}

function Test-ExplorerBundle {
    $null -ne $certificate -and (Test-Path -LiteralPath $package -PathType Leaf)
}

function Test-ExplorerTrust([string] $Thumbprint) {
    $store = [Security.Cryptography.X509Certificates.X509Store]::new('TrustedPeople', 'LocalMachine')
    try {
        $store.Open('ReadOnly')
        return $store.Certificates.Find('FindByThumbprint', $thumbprint, $false).Count -ne 0
    } finally {
        $store.Dispose()
    }
}

function Invoke-Trust([string] $Operation, $CertificateToManage, [string] $PackageName) {
    $certData = [Convert]::ToBase64String($CertificateToManage.RawData)
    $subject = $identities[$PackageName]
    $command = "`$certificateData = '$certData'`n`$name = '$PackageName'`n`$publisher = '$subject'`n`$trustAction = '$Operation'`n$trustScript"
    $encoded = [Convert]::ToBase64String([Text.Encoding]::Unicode.GetBytes($command))
    try {
        $process = Start-Process -FilePath (Join-Path ([Environment]::SystemDirectory) 'WindowsPowerShell\v1.0\powershell.exe') `
            -ArgumentList @('-NoLogo', '-NoProfile', '-NonInteractive', '-EncodedCommand', $encoded) `
            -Verb RunAs -Wait -PassThru -WindowStyle Hidden
    } catch {
        throw 'Administrator approval was canceled or is unavailable.'
    }
    if ($process.ExitCode -ne 0) { throw 'Windows could not change trust for the Atlas+ Explorer certificate.' }
}

function Register-ExplorerPackage([switch] $ReplaceInUse) {
    if (!(Test-ExplorerBundle)) { throw 'The Explorer package or certificate is missing from this Atlas+ installation.' }
    # Packaged COM resolves this path under ExternalLocation. Keep each version
    # separate so an upgrade can leave a DLL in use by Explorer alone.
    $dllName = 'atlas_explorer_command.dll'
    $dllDirectory = Join-Path $stagedRoot $version
    $dllPath = Join-Path $dllDirectory $dllName
    if (!(Test-Path -LiteralPath $dllPath -PathType Leaf)) {
        New-Item -ItemType Directory -Path $dllDirectory -Force | Out-Null
        Add-Type -AssemblyName System.IO.Compression.FileSystem
        $archive = [IO.Compression.ZipFile]::OpenRead($package)
        $temporaryDll = "$dllPath.$PID.tmp"
        try {
            $entry = $archive.GetEntry($dllName)
            if (!$entry) { throw 'The Atlas+ Explorer package has no command DLL.' }
            [IO.Compression.ZipFileExtensions]::ExtractToFile($entry, $temporaryDll, $true)
            [IO.File]::Move($temporaryDll, $dllPath)
        } finally {
            $archive.Dispose()
            Remove-Item -LiteralPath $temporaryDll -ErrorAction SilentlyContinue
        }
    }
    # The package owns the command surrogate. Atlas itself runs as an unpackaged app.
    Add-AppxPackage -Path $package -ExternalLocation $directory -ForceTargetApplicationShutdown:$ReplaceInUse
    if (!(Get-InstalledExplorerPackages | Where-Object Name -CEQ $name)) {
        throw 'Windows did not register the Atlas+ Explorer extension.'
    }
}

function Remove-StagedExplorerLibraries([string[]] $KeepVersions) {
    if (!(Test-Path -LiteralPath $stagedRoot -PathType Container)) { return }
    if ((Get-Item -LiteralPath $stagedRoot).Attributes -band [IO.FileAttributes]::ReparsePoint) { return }
    Get-ChildItem -LiteralPath $stagedRoot -Directory | Where-Object {
        $_.Name -match '^\d+\.\d+\.\d+\.\d+$' -and $_.Name -notin $KeepVersions -and
            !($_.Attributes -band [IO.FileAttributes]::ReparsePoint)
    } | ForEach-Object {
        Remove-Item -LiteralPath (Join-Path $_.FullName 'atlas_explorer_command.dll') -ErrorAction SilentlyContinue
        if (!(Get-ChildItem -LiteralPath $_.FullName -Force)) {
            Remove-Item -LiteralPath $_.FullName -ErrorAction SilentlyContinue
        }
    }
    if (!(Get-ChildItem -LiteralPath $stagedRoot -Force)) {
        Remove-Item -LiteralPath $stagedRoot -ErrorAction SilentlyContinue
    }
}

function Set-CertificateCleanupPending([string] $Thumbprint) {
    if (!(Test-Path -LiteralPath $cleanupPath)) { New-Item -Path $cleanupPath -Force | Out-Null }
    New-ItemProperty -LiteralPath $cleanupPath -Name $thumbprint -Value 1 -PropertyType DWord -Force | Out-Null
}

function Clear-ExplorerTrust($CertificateToManage, [string] $PackageName) {
    $thumbprint = $CertificateToManage.Thumbprint
    if ((Get-ItemProperty -LiteralPath $ownershipPath -ErrorAction SilentlyContinue).$thumbprint -eq 1) {
        Set-CertificateCleanupPending $thumbprint
        Invoke-Trust 'remove' $CertificateToManage $PackageName
    }
    Remove-ItemProperty -LiteralPath $cleanupPath -Name $thumbprint -ErrorAction SilentlyContinue
}

function Get-TrackedExplorerCertificates([string] $Tracker, [string[]] $Publishers) {
    $entries = Get-ItemProperty -LiteralPath $Tracker -ErrorAction SilentlyContinue
    if (!$entries -or !$Publishers) { return }
    $store = [Security.Cryptography.X509Certificates.X509Store]::new('TrustedPeople', 'LocalMachine')
    try {
        $store.Open('ReadOnly')
        $store.Certificates | Where-Object {
            $_.Subject -cin $Publishers -and $entries.($_.Thumbprint) -eq 1
        }
    } finally {
        $store.Dispose()
    }
}

function Write-ExplorerStatus($Installed) {
    if ($Installed) { 'installed' }
    elseif (Get-TrackedExplorerCertificates $cleanupPath @($identities.Values)) { 'cleanup' }
    elseif (Test-ExplorerBundle) { 'available' }
}

$locked = $false
$mutex = $null
try {
    $build = Get-ItemPropertyValue -LiteralPath 'HKLM:\SOFTWARE\Microsoft\Windows NT\CurrentVersion' -Name CurrentBuildNumber
    if ([int]$build -lt 22000) { exit 0 }
    if ($action -ne 'status') {
        $security = [Security.AccessControl.MutexSecurity]::new()
        $users = [Security.Principal.SecurityIdentifier]::new('S-1-5-11')
        $security.AddAccessRule([Security.AccessControl.MutexAccessRule]::new($users, 'FullControl', 'Allow'))
        $created = $false
        $mutex = [Threading.Mutex]::new($false, 'Global\AtlasPlus.ExplorerOperations', [ref]$created, $security)
        try { $locked = $mutex.WaitOne(30000) }
        catch [Threading.AbandonedMutexException] { $locked = $true }
        if (!$locked) { throw 'Another Atlas+ Explorer installation or removal is in progress.' }
    }
    $installed = @(Get-InstalledExplorerPackages)
    switch ($action) {
        'status' { Write-ExplorerStatus $installed }
        'install' {
            if (!$installed) {
                if (!(Test-ExplorerBundle)) { throw 'The Explorer package or certificate is missing from this Atlas+ installation.' }
                $thumbprint = $certificate.Thumbprint
                $addedTrust = !(Test-ExplorerTrust $thumbprint)
                if ($addedTrust) {
                    Set-CertificateCleanupPending $thumbprint
                    Invoke-Trust 'add' $certificate $name
                }
                try {
                    Register-ExplorerPackage
                } catch {
                    $registrationError = $_.Exception.Message
                    Remove-StagedExplorerLibraries @()
                    if ($addedTrust) {
                        try { Clear-ExplorerTrust $certificate $name }
                        catch { throw "$registrationError Certificate cleanup needs administrator approval." }
                    }
                    throw $registrationError
                }
                Remove-ItemProperty -LiteralPath $cleanupPath -Name $thumbprint -ErrorAction SilentlyContinue
            }
            Sync-ClassicExplorerMenu $true
            'installed'
        }
        'remove' {
            $certificates = @(
                Get-TrackedExplorerCertificates $ownershipPath @($installed.Publisher)
                Get-TrackedExplorerCertificates $cleanupPath @($identities.Values)
                if ($certificate) { $certificate }
            )
            try {
                $installed | Remove-AppxPackage
            } finally {
                Sync-ClassicExplorerMenu ([bool](Get-InstalledExplorerPackages))
            }
            Remove-StagedExplorerLibraries @()
            foreach ($candidate in ($certificates | Sort-Object Thumbprint -Unique)) {
                $packageName = $identities.Keys | Where-Object { $identities[$_] -ceq $candidate.Subject }
                Clear-ExplorerTrust $candidate $packageName
            }
            Write-ExplorerStatus @(Get-InstalledExplorerPackages)
        }
        'remove-for-msi' {
            $matching = $installed | Where-Object Name -CEQ $name
            if ($matching) { $matching | Remove-AppxPackage }
            $remaining = @(Get-InstalledExplorerPackages)
            Sync-ClassicExplorerMenu ([bool]$remaining)
            Remove-StagedExplorerLibraries @($remaining.Version | ForEach-Object { $_.ToString() })
            if ($matching -and $certificate) {
                $thumbprint = $certificate.Thumbprint
                if ((Get-ItemProperty -LiteralPath $ownershipPath -ErrorAction SilentlyContinue).$thumbprint -eq 1) {
                    Set-CertificateCleanupPending $thumbprint
                }
            }
        }
        'refresh' {
            try {
                $matching = $installed | Where-Object Name -CEQ $name
                if ($matching -and (Test-ExplorerBundle) -and [version]$matching.Version -lt [version]$version) {
                    Register-ExplorerPackage -ReplaceInUse
                    $installed = @(Get-InstalledExplorerPackages)
                    Remove-StagedExplorerLibraries @($installed.Version | ForEach-Object { $_.ToString() })
                }
            } finally {
                Sync-ClassicExplorerMenu ([bool](Get-InstalledExplorerPackages))
            }
            Write-ExplorerStatus $installed
        }
    }
} catch {
    [Console]::Error.WriteLine($_.Exception.Message)
    exit 1
} finally {
    if ($locked) { $mutex.ReleaseMutex() }
    if ($mutex) { $mutex.Dispose() }
}
