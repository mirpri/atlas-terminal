function Sync-ClassicExplorerMenu([bool] $ModernRegistered) {
    $hiddenValue = 'ProgrammaticAccessOnly'
    $ownerValue = 'AtlasPlusHidesClassicMenu'
    foreach ($target in 'Directory', 'Directory\Background') {
        $path = "Software\Classes\$target\shell\AtlasTerminal"
        $key = [Microsoft.Win32.Registry]::CurrentUser.OpenSubKey($path, $true)
        if (!$key) { continue }
        try {
            $hidden = $hiddenValue -in $key.GetValueNames()
            if ($ModernRegistered) {
                if (!$hidden) {
                    $key.SetValue($ownerValue, 1, [Microsoft.Win32.RegistryValueKind]::DWord)
                    $key.SetValue($hiddenValue, '', [Microsoft.Win32.RegistryValueKind]::String)
                }
            } elseif ($key.GetValue($ownerValue) -eq 1) {
                $key.DeleteValue($hiddenValue, $false)
                $key.DeleteValue($ownerValue, $false)
            }
        } finally {
            $key.Dispose()
        }
    }
}
