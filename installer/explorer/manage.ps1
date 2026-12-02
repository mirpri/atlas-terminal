$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'
[Console]::OutputEncoding = [Text.UTF8Encoding]::new($false)
$certificate = [Security.Cryptography.X509Certificates.X509Certificate2]::new(
    [Convert]::FromBase64String($certificateData)
)
if ($certificate.Subject -cne $publisher) { throw 'The Explorer signing certificate has the wrong publisher.' }

$thumbprint = $certificate.Thumbprint
$ownershipPath = 'HKLM:\SOFTWARE\AtlasPlus\ExplorerTrust'
$cleanupPath = 'HKCU:\Software\AtlasPlus\ExplorerTrust'
$directory = [Text.Encoding]::Unicode.GetString([Convert]::FromBase64String($directoryData))
$package = Join-Path $directory 'AtlasExplorer.msix'
$stagedRoot = Join-Path $directory 'Explorer'

function Get-ExplorerPackage {
    Get-AppxPackage -Name $name | Where-Object Publisher -CEQ $publisher
}

function Test-ExplorerTrust {
    $store = [Security.Cryptography.X509Certificates.X509Store]::new('TrustedPeople', 'LocalMachine')
    try {
        $store.Open('ReadOnly')
        return $store.Certificates.Find('FindByThumbprint', $thumbprint, $false).Count -ne 0
    } finally {
        $store.Dispose()
    }
}

function Invoke-Trust([string] $Operation) {
    $command = "`$certificateData = '$certificateData'`n`$name = '$name'`n`$publisher = '$publisher'`n`$trustAction = '$Operation'`n$trustScript"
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
    if (!(Test-Path -LiteralPath $package -PathType Leaf)) { throw 'The Explorer package is missing from this Atlas+ installation.' }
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
    if (!(Get-ExplorerPackage)) { throw 'Windows did not register the Atlas+ Explorer extension.' }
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

function Set-CertificateCleanupPending {
    if (!(Test-Path -LiteralPath $cleanupPath)) { New-Item -Path $cleanupPath -Force | Out-Null }
    New-ItemProperty -LiteralPath $cleanupPath -Name $thumbprint -Value 1 -PropertyType DWord -Force | Out-Null
}

function Clear-ExplorerTrust {
    if ((Get-ItemProperty -LiteralPath $ownershipPath -ErrorAction SilentlyContinue).$thumbprint -eq 1) {
        Set-CertificateCleanupPending
        Invoke-Trust 'remove'
    }
    Remove-ItemProperty -LiteralPath $cleanupPath -Name $thumbprint -ErrorAction SilentlyContinue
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
    $installed = Get-ExplorerPackage
    switch ($action) {
        'status' {
            if ($installed) { 'installed' }
            elseif ((Get-ItemProperty -LiteralPath $cleanupPath -ErrorAction SilentlyContinue).$thumbprint -eq 1 -and
                (Test-ExplorerTrust)) { 'cleanup' }
            elseif (Test-Path -LiteralPath $package -PathType Leaf) { 'available' }
        }
        'install' {
            if (!$installed) {
                $addedTrust = !(Test-ExplorerTrust)
                if ($addedTrust) {
                    Set-CertificateCleanupPending
                    Invoke-Trust 'add'
                }
                try {
                    Register-ExplorerPackage
                } catch {
                    $registrationError = $_.Exception.Message
                    Remove-StagedExplorerLibraries @()
                    if ($addedTrust) {
                        try { Clear-ExplorerTrust }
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
            $installed | Remove-AppxPackage
            Sync-ClassicExplorerMenu $false
            Remove-StagedExplorerLibraries @()
            Clear-ExplorerTrust
            'available'
        }
        'remove-for-msi' {
            $installed | Remove-AppxPackage
            Sync-ClassicExplorerMenu $false
            Remove-StagedExplorerLibraries @()
            if ($installed -and (Get-ItemProperty -LiteralPath $ownershipPath -ErrorAction SilentlyContinue).$thumbprint -eq 1) {
                Set-CertificateCleanupPending
            }
        }
        'refresh' {
            try {
                if ($installed -and [version]$installed.Version -lt [version]$version) {
                    Register-ExplorerPackage -ReplaceInUse
                }
                if ($installed) { Remove-StagedExplorerLibraries @($version, (Get-ExplorerPackage).Version.ToString()) }
            } finally {
                Sync-ClassicExplorerMenu ([bool](Get-ExplorerPackage))
            }
        }
    }
} catch {
    [Console]::Error.WriteLine($_.Exception.Message)
    exit 1
} finally {
    if ($locked) { $mutex.ReleaseMutex() }
    if ($mutex) { $mutex.Dispose() }
}
