#![cfg(windows)]

use std::cell::RefCell;
use std::ffi::{OsString, c_void};
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::path::PathBuf;
use std::process::Command;
use std::ptr;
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
    ECF_DEFAULT, ECS_ENABLED, ECS_HIDDEN, IEnumExplorerCommand, IExplorerCommand,
    IExplorerCommand_Impl, IFolderView, IPersistFolder2, IShellBrowser, IShellItem,
    IShellItemArray, SHCreateItemFromIDList, SHStrDupW, SID_STopLevelBrowser, SIGDN_FILESYSPATH,
};
use windows::core::{
    BOOL, Error, GUID, HRESULT, IUnknown, Interface, PCWSTR, PWSTR, Ref, Result, implement, w,
};

// Keep these CLSIDs in sync with the preview and distribution manifests.
#[cfg(not(feature = "distribution"))]
const COMMAND_CLASS: GUID = GUID::from_u128(0xd982643b_b588_41d9_9292_d00c485de393);
#[cfg(all(feature = "distribution", not(feature = "local-distribution")))]
const COMMAND_CLASS: GUID = GUID::from_u128(0xf05aedcc_a71e_43bb_87e9_bbe959b49395);
#[cfg(feature = "local-distribution")]
const COMMAND_CLASS: GUID = GUID::from_u128(0xc599c479_349b_4a90_aac5_cde761d936c4);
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

        let command: IExplorerCommand = AtlasCommand {
            _reference: ServerReference::new(),
            site: RefCell::new(None),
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
    site: RefCell<Option<IUnknown>>,
}

impl IExplorerCommand_Impl for AtlasCommand_Impl {
    fn GetTitle(&self, _: Ref<'_, IShellItemArray>) -> Result<PWSTR> {
        unsafe { SHStrDupW(w!("Open in Atlas+")) }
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
        Ok(COMMAND_CLASS)
    }

    fn GetState(&self, items: Ref<'_, IShellItemArray>, _: BOOL) -> Result<u32> {
        if selection_count(items.as_ref())? > 1 {
            return Ok(ECS_HIDDEN.0 as u32);
        }
        Ok(ECS_ENABLED.0 as u32)
    }

    fn Invoke(&self, items: Ref<'_, IShellItemArray>, _: Ref<'_, IBindCtx>) -> Result<()> {
        let site = self.site.borrow().clone();
        let folder = invocation_folder(items.as_ref(), site.as_ref())?;
        Command::new(atlas_executable()?)
            .arg(folder)
            .spawn()
            .map_err(|error| {
                Error::from_hresult(HRESULT::from_win32(
                    error.raw_os_error().unwrap_or(31) as u32
                ))
            })?;
        Ok(())
    }

    fn GetFlags(&self) -> Result<u32> {
        Ok(ECF_DEFAULT.0 as u32)
    }

    fn EnumSubCommands(&self) -> Result<IEnumExplorerCommand> {
        Err(E_NOTIMPL.into())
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

fn invocation_folder(items: Option<&IShellItemArray>, site: Option<&IUnknown>) -> Result<PathBuf> {
    let item = match selection_count(items)? {
        0 => background_folder(site.ok_or(E_INVALIDARG)?)?,
        1 => unsafe { items.ok_or(E_INVALIDARG)?.GetItemAt(0)? },
        _ => return Err(E_INVALIDARG.into()),
    };

    unsafe {
        let required = SFGAO_FILESYSTEM | SFGAO_FOLDER;
        if item.GetAttributes(required)? != required {
            return Err(E_INVALIDARG.into());
        }
        let path = item.GetDisplayName(SIGDN_FILESYSPATH)?;
        if path.is_null() {
            return Err(E_FAIL.into());
        }
        let directory = PathBuf::from(OsString::from_wide(path.as_wide()));
        CoTaskMemFree(Some(path.0.cast()));
        Ok(directory)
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
    if unsafe { *class } != COMMAND_CLASS {
        return CLASS_E_CLASSNOTAVAILABLE;
    }

    let factory: IClassFactory = ClassFactory {
        _reference: ServerReference::new(),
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
        let mut result = ptr::null_mut();
        unsafe {
            DllGetClassObject(&COMMAND_CLASS, &IClassFactory::IID, &mut result)
                .ok()
                .unwrap();
            let factory = IClassFactory::from_raw(result);
            let command: IExplorerCommand = factory.CreateInstance(None).unwrap();
            let title = command.GetTitle(None).unwrap();
            let label = title.to_string().unwrap();
            CoTaskMemFree(Some(title.0.cast()));

            assert_eq!(label, "Open in Atlas+");
            assert_eq!(command.GetCanonicalName().unwrap(), COMMAND_CLASS);
            assert_eq!(command.GetState(None, false).unwrap(), ECS_ENABLED.0 as u32);
            assert!(command.cast::<IObjectWithSite>().is_ok());
        }
    }

    #[test]
    fn selected_directory_preserves_unicode_and_spaces() {
        let directory = std::env::temp_dir().join(format!("Atlas 菜单测试 {}", std::process::id()));
        std::fs::create_dir(&directory).unwrap();
        let path: Vec<u16> = directory.as_os_str().encode_wide().chain([0]).collect();
        let resolved = unsafe {
            CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok().unwrap();
            let result = (|| {
                let item: IShellItem = SHCreateItemFromParsingName(PCWSTR(path.as_ptr()), None)?;
                let selection: IShellItemArray = SHCreateShellItemArrayFromShellItem(&item)?;
                invocation_folder(Some(&selection), None)
            })();
            CoUninitialize();
            result
        };

        std::fs::remove_dir(&directory).unwrap();
        assert_eq!(resolved.unwrap(), directory);
        assert!(invocation_folder(None, None).is_err());
    }
}
