#![cfg(windows)]

use std::cell::{Cell, RefCell};
use std::ffi::{OsString, c_void};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::path::PathBuf;
use std::process::Command;
use std::ptr;
use std::rc::Rc;
use std::sync::atomic::{AtomicUsize, Ordering};

#[cfg(not(feature = "distribution"))]
use windows::Win32::Foundation::HMODULE;
use windows::Win32::Foundation::{
    CLASS_E_CLASSNOTAVAILABLE, CLASS_E_NOAGGREGATION, E_FAIL, E_INVALIDARG, E_NOTIMPL, E_POINTER,
    S_FALSE, S_OK,
};
#[cfg(feature = "distribution")]
use windows::Win32::Storage::Packaging::Appx::{
    GetCurrentPackagePath2, PackagePathType_EffectiveExternal,
};
use windows::Win32::System::Com::{
    CoTaskMemFree, IBindCtx, IClassFactory, IClassFactory_Impl, IServiceProvider,
};
#[cfg(not(feature = "distribution"))]
use windows::Win32::System::LibraryLoader::{
    GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS, GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
    GetModuleFileNameW, GetModuleHandleExW,
};
use windows::Win32::System::Ole::{IObjectWithSite, IObjectWithSite_Impl};
use windows::Win32::System::SystemServices::{SFGAO_FILESYSTEM, SFGAO_FOLDER};
use windows::Win32::UI::Shell::{
    ECF_DEFAULT, ECF_HASSUBCOMMANDS, ECS_ENABLED, ECS_HIDDEN, IEnumExplorerCommand,
    IEnumExplorerCommand_Impl, IExplorerCommand, IExplorerCommand_Impl, IFolderView,
    IPersistFolder2, IShellBrowser, IShellItem, IShellItemArray, SHCreateItemFromIDList, SHStrDupW,
    SID_STopLevelBrowser, SIGDN_FILESYSPATH,
};
use windows::core::{
    BOOL, Error, GUID, HRESULT, IUnknown, Interface, PCWSTR, PWSTR, Ref, Result, implement,
};

#[path = "../../../src/explorer_menu.rs"]
mod explorer_menu;
use explorer_menu::{Choice, DEFAULT_PROFILE_ID, PROFILE_ARGUMENT, Target};

// Keep these CLSIDs in sync with the preview and distribution manifests.
#[cfg(not(feature = "distribution"))]
const COMMAND_CLASS: GUID = GUID::from_u128(0xd982643b_b588_41d9_9292_d00c485de393);
#[cfg(all(feature = "distribution", not(feature = "local-distribution")))]
const COMMAND_CLASS: GUID = GUID::from_u128(0xf05aedcc_a71e_43bb_87e9_bbe959b49395);
#[cfg(feature = "local-distribution")]
const COMMAND_CLASS: GUID = GUID::from_u128(0xc599c479_349b_4a90_aac5_cde761d936c4);
#[cfg(not(feature = "distribution"))]
const FILE_COMMAND_CLASS: GUID = GUID::from_u128(0x084f6c9c_03b2_4213_8dee_c4e6c17b5894);
#[cfg(all(feature = "distribution", not(feature = "local-distribution")))]
const FILE_COMMAND_CLASS: GUID = GUID::from_u128(0x8af6d957_020d_46ed_91db_dff209d574c5);
#[cfg(feature = "local-distribution")]
const FILE_COMMAND_CLASS: GUID = GUID::from_u128(0xb8483fa6_38c1_4f32_b069_69598f6878be);
static SERVER_REFERENCES: AtomicUsize = AtomicUsize::new(0);

struct ServerReference;

impl ServerReference {
    fn new() -> Self {
        SERVER_REFERENCES.fetch_add(1, Ordering::Relaxed);
        Self
    }
}

impl Drop for ServerReference {
    fn drop(&mut self) {
        SERVER_REFERENCES.fetch_sub(1, Ordering::Relaxed);
    }
}

#[implement(IClassFactory)]
struct ClassFactory {
    _reference: ServerReference,
    target: Target,
    class: GUID,
}

impl IClassFactory_Impl for ClassFactory_Impl {
    fn CreateInstance(
        &self,
        outer: Ref<'_, IUnknown>,
        iid: *const GUID,
        result: *mut *mut c_void,
    ) -> Result<()> {
        if result.is_null() {
            return Err(E_POINTER.into());
        }
        unsafe { *result = ptr::null_mut() };
        if outer.as_ref().is_some() {
            return Err(CLASS_E_NOAGGREGATION.into());
        }
        if iid.is_null() {
            return Err(E_POINTER.into());
        }

        let preferences = explorer_menu::path()
            .and_then(|path| explorer_menu::load(&path).ok())
            .unwrap_or_default();
        let command: IExplorerCommand = AtlasCommand {
            _reference: ServerReference::new(),
            site: Rc::default(),
            target: self.target,
            profiles: preferences.choices(self.target).to_vec(),
            canonical: self.class,
            subcommand: false,
        }
        .into();
        unsafe { command.query(iid, result).ok() }
    }

    fn LockServer(&self, lock: BOOL) -> Result<()> {
        if lock.as_bool() {
            SERVER_REFERENCES.fetch_add(1, Ordering::Relaxed);
        } else {
            SERVER_REFERENCES.fetch_sub(1, Ordering::Relaxed);
        }
        Ok(())
    }
}

#[implement(IExplorerCommand, IObjectWithSite)]
struct AtlasCommand {
    _reference: ServerReference,
    site: Rc<RefCell<Option<IUnknown>>>,
    target: Target,
    profiles: Vec<Choice>,
    canonical: GUID,
    subcommand: bool,
}

impl IExplorerCommand_Impl for AtlasCommand_Impl {
    fn GetTitle(&self, _: Ref<'_, IShellItemArray>) -> Result<PWSTR> {
        let label = match self.profiles.as_slice() {
            [profile] if self.subcommand => {
                if profile.id == DEFAULT_PROFILE_ID {
                    "Default profile".into()
                } else {
                    profile.title.clone()
                }
            }
            [profile] => format!("Open in {}", profile.title),
            _ => "Atlas+".into(),
        };
        let title: Vec<u16> = label.encode_utf16().chain([0]).collect();
        unsafe { SHStrDupW(PCWSTR(title.as_ptr())) }
    }

    fn GetIcon(&self, _: Ref<'_, IShellItemArray>) -> Result<PWSTR> {
        let mut icon = atlas_executable()?.into_os_string();
        icon.push(",0");
        let icon: Vec<u16> = icon.encode_wide().chain([0]).collect();
        unsafe { SHStrDupW(PCWSTR(icon.as_ptr())) }
    }

    fn GetToolTip(&self, _: Ref<'_, IShellItemArray>) -> Result<PWSTR> {
        Err(E_NOTIMPL.into())
    }

    fn GetCanonicalName(&self) -> Result<GUID> {
        Ok(self.canonical)
    }

    fn GetState(&self, items: Ref<'_, IShellItemArray>, _: BOOL) -> Result<u32> {
        if self.profiles.is_empty() || !matches_target(self.target, items.as_ref())? {
            return Ok(ECS_HIDDEN.0 as u32);
        }
        Ok(ECS_ENABLED.0 as u32)
    }

    fn Invoke(&self, items: Ref<'_, IShellItemArray>, _: Ref<'_, IBindCtx>) -> Result<()> {
        let [profile] = self.profiles.as_slice() else {
            return Err(E_NOTIMPL.into());
        };
        let site = self.site.borrow().clone();
        let (folder, file) = invocation_paths(self.target, items.as_ref(), site.as_ref())?;
        let mut command = Command::new(atlas_executable()?);
        command.arg(PROFILE_ARGUMENT).arg(&profile.id).arg(folder);
        if let Some(file) = file {
            command.arg(file);
        }
        command.spawn().map_err(|error| {
            Error::from_hresult(HRESULT::from_win32(
                error.raw_os_error().unwrap_or(31) as u32
            ))
        })?;
        Ok(())
    }

    fn GetFlags(&self) -> Result<u32> {
        Ok(if self.profiles.len() > 1 {
            ECF_HASSUBCOMMANDS
        } else {
            ECF_DEFAULT
        }
        .0 as u32)
    }

    fn EnumSubCommands(&self) -> Result<IEnumExplorerCommand> {
        if self.profiles.len() < 2 {
            return Err(E_NOTIMPL.into());
        }
        let commands = self
            .profiles
            .iter()
            .map(|profile| {
                let mut canonical = self.canonical;
                let mut hash = DefaultHasher::new();
                profile.id.hash(&mut hash);
                canonical.data4 = hash.finish().to_be_bytes();
                AtlasCommand {
                    _reference: ServerReference::new(),
                    site: Rc::clone(&self.site),
                    target: self.target,
                    profiles: vec![profile.clone()],
                    canonical,
                    subcommand: true,
                }
                .into()
            })
            .collect();
        Ok(CommandEnumerator::new(commands, 0))
    }
}

#[implement(IEnumExplorerCommand)]
struct CommandEnumerator {
    _reference: ServerReference,
    commands: Vec<IExplorerCommand>,
    position: Cell<usize>,
}

impl CommandEnumerator {
    fn new(commands: Vec<IExplorerCommand>, position: usize) -> IEnumExplorerCommand {
        Self {
            _reference: ServerReference::new(),
            commands,
            position: Cell::new(position),
        }
        .into()
    }
}

impl IEnumExplorerCommand_Impl for CommandEnumerator_Impl {
    fn Next(
        &self,
        count: u32,
        output: *mut Option<IExplorerCommand>,
        fetched: *mut u32,
    ) -> HRESULT {
        if !fetched.is_null() {
            unsafe { fetched.write(0) };
        }
        if (count > 0 && output.is_null()) || (count > 1 && fetched.is_null()) {
            return E_POINTER;
        }
        let start = self.position.get();
        let commands = self.commands[start..].iter().take(count as usize);
        let length = commands.len();
        for (index, command) in commands.enumerate() {
            unsafe { output.add(index).write(Some(command.clone())) };
        }
        if !fetched.is_null() {
            unsafe { fetched.write(length as u32) };
        }
        self.position.set(start + length);
        if length == count as usize {
            S_OK
        } else {
            S_FALSE
        }
    }

    fn Skip(&self, count: u32) -> Result<()> {
        let start = self.position.get();
        let skipped = (count as usize).min(self.commands.len() - start);
        self.position.set(start + skipped);
        if skipped == count as usize {
            Ok(())
        } else {
            Err(S_FALSE.into())
        }
    }

    fn Reset(&self) -> Result<()> {
        self.position.set(0);
        Ok(())
    }

    fn Clone(&self) -> Result<IEnumExplorerCommand> {
        Ok(CommandEnumerator::new(
            self.commands.clone(),
            self.position.get(),
        ))
    }
}

impl IObjectWithSite_Impl for AtlasCommand_Impl {
    fn SetSite(&self, site: Ref<'_, IUnknown>) -> Result<()> {
        self.site.replace(site.as_ref().cloned());
        Ok(())
    }

    fn GetSite(&self, iid: *const GUID, result: *mut *mut c_void) -> Result<()> {
        if result.is_null() {
            return Err(E_POINTER.into());
        }
        unsafe { *result = ptr::null_mut() };
        if iid.is_null() {
            return Err(E_POINTER.into());
        }
        let site = self.site.borrow().clone().ok_or(E_FAIL)?;
        unsafe { site.query(iid, result).ok() }
    }
}

fn selection_count(items: Option<&IShellItemArray>) -> Result<u32> {
    items.map_or(Ok(0), |items| unsafe { items.GetCount() })
}

fn matches_target(target: Target, items: Option<&IShellItemArray>) -> Result<bool> {
    match selection_count(items)? {
        0 => Ok(target == Target::Folders),
        1 => {
            let item = unsafe { items.ok_or(E_INVALIDARG)?.GetItemAt(0)? };
            item_matches_target(target, &item)
        }
        _ => Ok(false),
    }
}

fn item_matches_target(target: Target, item: &IShellItem) -> Result<bool> {
    let attributes = unsafe { item.GetAttributes(SFGAO_FILESYSTEM | SFGAO_FOLDER)? };
    Ok(attributes.contains(SFGAO_FILESYSTEM)
        && attributes.contains(SFGAO_FOLDER) == (target == Target::Folders))
}

fn invocation_paths(
    target: Target,
    items: Option<&IShellItemArray>,
    site: Option<&IUnknown>,
) -> Result<(PathBuf, Option<PathBuf>)> {
    let item = match selection_count(items)? {
        0 if target == Target::Folders => background_folder(site.ok_or(E_INVALIDARG)?)?,
        1 => unsafe { items.ok_or(E_INVALIDARG)?.GetItemAt(0)? },
        _ => return Err(E_INVALIDARG.into()),
    };

    if !item_matches_target(target, &item)? {
        return Err(E_INVALIDARG.into());
    }
    let path = unsafe {
        let path = item.GetDisplayName(SIGDN_FILESYSPATH)?;
        if path.is_null() {
            return Err(E_FAIL.into());
        }
        let filesystem_path = PathBuf::from(OsString::from_wide(path.as_wide()));
        CoTaskMemFree(Some(path.0.cast()));
        filesystem_path
    };
    match target {
        Target::Folders => Ok((path, None)),
        Target::Files => {
            let folder = path.parent().ok_or(E_INVALIDARG)?.to_owned();
            Ok((folder, Some(path)))
        }
    }
}

fn background_folder(site: &IUnknown) -> Result<IShellItem> {
    let services: IServiceProvider = site.cast()?;
    unsafe {
        let browser: IShellBrowser = services.QueryService(&SID_STopLevelBrowser)?;
        let view: IFolderView = browser.QueryActiveShellView()?.cast()?;
        let folder: IPersistFolder2 = view.GetFolder()?;
        let id_list = folder.GetCurFolder()?;
        if id_list.is_null() {
            return Err(E_FAIL.into());
        }
        let item = SHCreateItemFromIDList(id_list);
        CoTaskMemFree(Some(id_list.cast()));
        item
    }
}

#[cfg(feature = "distribution")]
fn atlas_executable() -> Result<PathBuf> {
    use windows::Win32::Foundation::ERROR_INSUFFICIENT_BUFFER;

    let mut len = 0;
    let status =
        unsafe { GetCurrentPackagePath2(PackagePathType_EffectiveExternal, &mut len, None) };
    if status != ERROR_INSUFFICIENT_BUFFER {
        return Err(Error::from_hresult(HRESULT::from_win32(status.0)));
    }
    let mut path = vec![0; len as usize];
    unsafe {
        GetCurrentPackagePath2(
            PackagePathType_EffectiveExternal,
            &mut len,
            Some(PWSTR(path.as_mut_ptr())),
        )
        .ok()?;
    }
    let end = path.iter().position(|&unit| unit == 0).ok_or(E_FAIL)?;
    Ok(PathBuf::from(OsString::from_wide(&path[..end])).join("atlas-terminal.exe"))
}

#[cfg(not(feature = "distribution"))]
fn atlas_executable() -> Result<PathBuf> {
    let mut module = HMODULE::default();
    unsafe {
        GetModuleHandleExW(
            GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS | GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
            PCWSTR(atlas_executable as *const () as *const u16),
            &mut module,
        )?;
    }

    let mut buffer = vec![0; 512];
    loop {
        let length = unsafe { GetModuleFileNameW(Some(module), &mut buffer) } as usize;
        if length == 0 {
            return Err(Error::from_win32());
        }
        if length < buffer.len() {
            let dll = PathBuf::from(OsString::from_wide(&buffer[..length]));
            return Ok(dll.with_file_name("atlas-terminal.exe"));
        }
        if buffer.len() >= 32_768 {
            return Err(E_FAIL.into());
        }
        buffer.resize(buffer.len() * 2, 0);
    }
}

/// # Safety
/// The Windows COM loader supplies valid GUID and output pointers.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn DllGetClassObject(
    class: *const GUID,
    iid: *const GUID,
    result: *mut *mut c_void,
) -> HRESULT {
    if result.is_null() {
        return E_POINTER;
    }
    unsafe { *result = ptr::null_mut() };
    if class.is_null() || iid.is_null() {
        return E_POINTER;
    }
    let class = unsafe { *class };
    let target = match class {
        COMMAND_CLASS => Target::Folders,
        FILE_COMMAND_CLASS => Target::Files,
        _ => return CLASS_E_CLASSNOTAVAILABLE,
    };

    let factory: IClassFactory = ClassFactory {
        _reference: ServerReference::new(),
        target,
        class,
    }
    .into();
    unsafe { factory.query(iid, result) }
}

#[unsafe(no_mangle)]
pub extern "system" fn DllCanUnloadNow() -> HRESULT {
    if SERVER_REFERENCES.load(Ordering::Relaxed) == 0 {
        S_OK
    } else {
        S_FALSE
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx, CoUninitialize};
    use windows::Win32::UI::Shell::{
        SHCreateItemFromParsingName, SHCreateShellItemArrayFromShellItem,
    };

    #[test]
    fn com_factory_creates_the_context_menu_command() {
        for class in [COMMAND_CLASS, FILE_COMMAND_CLASS] {
            let mut result = ptr::null_mut();
            unsafe {
                DllGetClassObject(&class, &IClassFactory::IID, &mut result)
                    .ok()
                    .unwrap();
                let factory = IClassFactory::from_raw(result);
                let command: IExplorerCommand = factory.CreateInstance(None).unwrap();
                assert_eq!(command.GetCanonicalName().unwrap(), class);
                assert!(command.cast::<IObjectWithSite>().is_ok());
            }
        }
    }

    #[test]
    fn selected_file_preserves_its_path_and_containing_directory() {
        let directory = std::env::temp_dir().join(format!("Atlas 菜单测试 {}", std::process::id()));
        let file = directory.join("文件 example.txt");
        std::fs::create_dir(&directory).unwrap();
        std::fs::write(&file, "").unwrap();
        unsafe {
            CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok().unwrap();
            for (target, other, path) in [
                (Target::Folders, Target::Files, &directory),
                (Target::Files, Target::Folders, &file),
            ] {
                let path: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
                let item: IShellItem =
                    SHCreateItemFromParsingName(PCWSTR(path.as_ptr()), None).unwrap();
                let selection = SHCreateShellItemArrayFromShellItem(&item).unwrap();
                assert!(matches_target(target, Some(&selection)).unwrap());
                assert!(!matches_target(other, Some(&selection)).unwrap());
                let (folder, selected_file) =
                    invocation_paths(target, Some(&selection), None).unwrap();
                assert_eq!(folder, directory);
                assert_eq!(
                    selected_file.as_ref(),
                    (target == Target::Files).then_some(&file)
                );
            }
            CoUninitialize();
        }

        std::fs::remove_file(file).unwrap();
        std::fs::remove_dir(&directory).unwrap();
        assert!(invocation_paths(Target::Folders, None, None).is_err());
    }

    #[test]
    fn menu_hides_or_cascades_according_to_the_number_of_profiles() {
        let command = |profiles| -> IExplorerCommand {
            AtlasCommand {
                _reference: ServerReference::new(),
                site: Rc::default(),
                target: Target::Folders,
                profiles,
                canonical: COMMAND_CLASS,
                subcommand: false,
            }
            .into()
        };
        let label = |command: &IExplorerCommand| unsafe {
            let text = command.GetTitle(None).unwrap();
            let label = text.to_string().unwrap();
            CoTaskMemFree(Some(text.0.cast()));
            label
        };
        let empty = command(Vec::new());
        assert_eq!(
            unsafe { empty.GetState(None, false) }.unwrap(),
            ECS_HIDDEN.0 as u32
        );
        let single = command(vec![Choice::default()]);
        assert_eq!(label(&single), "Open in Atlas+");
        assert_eq!(unsafe { single.GetFlags() }.unwrap(), ECF_DEFAULT.0 as u32);
        let multiple = command(vec![
            Choice {
                id: "cmd".into(),
                title: "Command Prompt".into(),
            },
            Choice {
                id: "pwsh".into(),
                title: "PowerShell".into(),
            },
        ]);
        assert_eq!(label(&multiple), "Atlas+");
        assert_eq!(
            unsafe { multiple.GetFlags() }.unwrap(),
            ECF_HASSUBCOMMANDS.0 as u32
        );
        let commands = unsafe { multiple.EnumSubCommands() }.unwrap();
        let mut output = [None, None, None];
        let mut fetched = 0;
        assert_eq!(
            unsafe { commands.Next(&mut output, Some(&mut fetched)) },
            S_FALSE
        );
        assert_eq!(fetched, 2);
        assert_eq!(label(output[0].as_ref().unwrap()), "Command Prompt");
        assert_eq!(label(output[1].as_ref().unwrap()), "PowerShell");
        assert_ne!(
            unsafe { output[0].as_ref().unwrap().GetCanonicalName() }.unwrap(),
            unsafe { output[1].as_ref().unwrap().GetCanonicalName() }.unwrap()
        );
    }
}
