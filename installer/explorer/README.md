# Windows 11 Explorer menu preview

The preview registers **Open in Atlas+** for single folders and folder backgrounds. It uses a dedicated development package identity and a portable Atlas layout under `target/explorer-preview`.

Run from the repository root on Windows 11 with Rust's native MSVC target and the Windows SDK installed. Use an elevated PowerShell under the same Windows account for `Install` and `Uninstall`.

```powershell
.\installer\explorer\preview.ps1 -Action Build
.\installer\explorer\preview.ps1 -Action Install
```

Pass `-AtlasExe <path>` to `Build` to reuse a native Atlas executable. The script stages a copy and embeds the preview identity in that copy. `Install` signs the package with a development certificate in the current user's personal store, trusts its public certificate in the machine Trusted People store, and registers the external app directory for the current user.

On Windows 11 builds with **Settings → Personalization → Context menu → App extensions**, turn on **Atlas+** to show it in the main menu. With that switch off, the command can appear in the app extensions submenu if the submenu is enabled.

Right-click a folder, then right-click blank space inside a folder. In each case, choosing **Open in Atlas+** should start the terminal in that directory. If Explorer is still showing the previous menu, reopen the Explorer window or sign out and back in.

```powershell
.\installer\explorer\preview.ps1 -Action Uninstall
```

`Uninstall` removes the preview package registration and the certificate trust added by the preview. The staged files and signing key are available for another install. Uninstall before rebuilding a registered preview and close any open Atlas preview windows and Explorer menus so Windows can release the files.

## Optional integration in released MSI installers

Local builds from `cargo msi --arm64` or `cargo msi --x64` include the optional extension. The build creates or reuses a dedicated signing certificate in the current user's personal certificate store. Local builds have their own package identity, and Windows asks for certificate trust when the user chooses **Install** in Atlas+.

The tag workflow builds the matching x64 or ARM64 extension when the repository has both `EXPLORER_SIGNING_PFX` and `EXPLORER_SIGNING_PASSWORD` secrets. Use a dedicated code-signing certificate whose subject is exactly `CN=Atlas Plus Explorer Extension`. The first secret is the base64-encoded PFX and the second is its password. Keep the same certificate across updates. Only the signed MSIX and the certificate's public bytes are included in Atlas+ installers.

Without the secrets, the workflow builds the standard MSI. The local development preview has its own package identity and signing certificate.

In Atlas+, open **Settings → General → Windows Integration** to install or uninstall the extension. On the first install, Windows asks for administrator approval to trust the certificate in the computer's **Trusted People** store. The Windows account running Atlas+ registers the extension. On newer Windows 11 releases, enable **Atlas+** in **Windows Settings → Personalization → Context menu → App extensions**.

Use **Uninstall** in Atlas+ to remove the registration and request cleanup of any certificate trust Atlas+ added. Trust is retained while another Windows user still has the extension installed. Removing Atlas+ through Windows Installer also removes the current user's registration, with certificate cleanup available from Atlas+ settings.

While the extension is registered, Atlas+ hides the original folder and folder-background entries to avoid duplicates. Uninstalling the extension restores those entries.

In **Settings → General → Windows Integration**, select profiles separately for the file and folder menus. A file launch starts in the containing folder and passes the file to the profile. Interactive shells also receive the path in `ATLAS_EXPLORER_FILE`. The folder choices also apply when right-clicking the folder background. One choice produces a direct command, several choices appear under **Atlas+**, and an empty selection hides the command. The initial configuration keeps **Open in Atlas+** for folders and leaves the file menu empty.

For release verification, install the MSI in each native architecture, enable the extension, and test both a folder and a folder background. Upgrade through the in-app MSI updater and check that the menu setting and directory launch behavior persist. Then remove the extension and verify certificate cleanup.
