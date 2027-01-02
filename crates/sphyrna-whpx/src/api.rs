//! The functions of the Windows Hypervisor Platform. They are looked up when they are needed: a program that is linked to them does not even start
//! where that part of Windows is switched off.
use std::ffi::{c_void, CStr};
use std::io::{Error, Result};
use std::sync::OnceLock;
use windows_sys::core::HRESULT;
use windows_sys::Win32::Foundation::HMODULE;
use windows_sys::Win32::System::Hypervisor::*;
use windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryExA, LOAD_LIBRARY_SEARCH_SYSTEM32};

macro_rules! functions {
    ($(#[$d:meta])* $t:ident in $file:literal: $($name:ident = $real:ident ( $($a:ty),* );)*) => {
        $(#[$d])*
        pub struct $t { $(pub $name: unsafe extern "system" fn($($a),*) -> HRESULT),* }
        impl $t {
            fn load() -> std::result::Result<$t, Option<&'static str>> {
                // SAFETY: a valid name, and a library of Windows itself. It stays loaded.
                let m = unsafe { LoadLibraryExA($file.as_ptr() as _, std::ptr::null_mut(), LOAD_LIBRARY_SEARCH_SYSTEM32) };
                if m.is_null() { return Err(None) }
                // SAFETY: the types are those of Windows' documentation.
                Ok($t { $($name: unsafe { std::mem::transmute::<*const c_void, unsafe extern "system" fn($($a),*) -> HRESULT>(
                    find(m, concat!(stringify!($real), "\0")).ok_or(Some(stringify!($real)))?) }),* })
            }
        }
    }
}
type Partition = WHV_PARTITION_HANDLE;
functions! {
    /// What runs processors.
    Api in c"WinHvPlatform.dll":
    capability = WHvGetCapability(WHV_CAPABILITY_CODE, *mut c_void, u32, *mut u32);
    create = WHvCreatePartition(*mut Partition);
    set_up = WHvSetupPartition(Partition);
    delete = WHvDeletePartition(Partition);
    property = WHvSetPartitionProperty(Partition, WHV_PARTITION_PROPERTY_CODE, *const c_void, u32);
    advise = WHvAdviseGpaRange(Partition, *const WHV_MEMORY_RANGE_ENTRY, u32, WHV_ADVISE_GPA_RANGE_CODE, *const c_void, u32);
    map = WHvMapGpaRange(Partition, *const c_void, u64, u64, WHV_MAP_GPA_RANGE_FLAGS);
    translate = WHvTranslateGva(Partition, u32, u64, WHV_TRANSLATE_GVA_FLAGS, *mut WHV_TRANSLATE_GVA_RESULT, *mut u64);
    create_processor = WHvCreateVirtualProcessor(Partition, u32, u32);
    delete_processor = WHvDeleteVirtualProcessor(Partition, u32);
    run = WHvRunVirtualProcessor(Partition, u32, *mut c_void, u32);
    cancel = WHvCancelRunVirtualProcessor(Partition, u32, u32);
    registers = WHvGetVirtualProcessorRegisters(Partition, u32, *const WHV_REGISTER_NAME, u32, *mut WHV_REGISTER_VALUE);
    set_registers = WHvSetVirtualProcessorRegisters(Partition, u32, *const WHV_REGISTER_NAME, u32, *const WHV_REGISTER_VALUE);
    interrupt = WHvRequestInterrupt(Partition, *const WHV_INTERRUPT_CONTROL, u32);
}
functions! {
    /// Microsoft's decoder of instructions, for those that ours leaves alone.
    Decoder in c"WinHvEmulation.dll":
    create = WHvEmulatorCreateEmulator(*const WHV_EMULATOR_CALLBACKS, *mut *mut c_void);
    memory = WHvEmulatorTryMmioEmulation(*const c_void, *const c_void, *const WHV_VP_EXIT_CONTEXT, *const WHV_MEMORY_ACCESS_CONTEXT, *mut WHV_EMULATOR_STATUS);
    port = WHvEmulatorTryIoEmulation(*const c_void, *const c_void, *const WHV_VP_EXIT_CONTEXT, *const WHV_X64_IO_PORT_ACCESS_CONTEXT, *mut WHV_EMULATOR_STATUS);
}
fn find(m: HMODULE, name: &str) -> Option<*const c_void> {
    let name = CStr::from_bytes_with_nul(name.as_bytes()).ok()?;
    // SAFETY: a library that is loaded, and a valid name.
    unsafe { GetProcAddress(m, name.as_ptr() as _) }.map(|f| f as *const c_void)
}

/// What a call answered, as an error if it is one.
pub fn check(what: &str, r: HRESULT) -> Result<()> { if r < 0 { Err(Error::other(format!("{what}: {:#010x}", r as u32))) } else { Ok(()) } }

pub fn get() -> Result<&'static Api> {
    static API: OnceLock<std::result::Result<Api, String>> = OnceLock::new();
    let api = API.get_or_init(|| {
        let a = match Api::load() {
            Ok(a) => a,
            Err(None) => return Err(trouble(false, false).unwrap()),
            Err(Some(name)) => return Err(format!("this Windows is too old: its hypervisor has no {name}")),
        };
        let (mut present, mut n) = (0u32, 0);
        // SAFETY: room for the answer, and its size.
        let r = unsafe { (a.capability)(WHvCapabilityCodeHypervisorPresent, &raw mut present as _, 4, &mut n) };
        match trouble(true, r >= 0 && present != 0) { Some(t) => Err(t), None => Ok(a) }
    });
    api.as_ref().map_err(|e| Error::other(e.clone()))
}
pub fn decoder() -> Result<&'static Decoder> {
    static DECODER: OnceLock<std::result::Result<Decoder, String>> = OnceLock::new();
    DECODER.get_or_init(|| Decoder::load().map_err(|e| format!("WinHvEmulation.dll: {}", e.unwrap_or("it is not there")))).as_ref().map_err(|e| Error::other(e.clone()))
}

/// Why there is no hypervisor for us, from whether its library and it itself are there.
fn trouble(dll: bool, present: bool) -> Option<String> {
    if !dll {
        return Some("Windows Hypervisor Platform is switched off. Switch it on as an administrator, and restart Windows:\n    dism /online /enable-feature /featurename:HypervisorPlatform /all".into())
    }
    (!present).then(|| "the hypervisor of Windows does not run. Virtualization may be switched off in the computer's firmware, or this is a machine in a machine that does not allow it. The Windows Hypervisor Platform may be off, too. To switch it on, run this as an administrator, and restart Windows:\n    dism /online /enable-feature /featurename:HypervisorPlatform /all".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn messages() {
        assert_eq!(trouble(true, true), None);
        assert!(trouble(false, false).unwrap().starts_with("Windows Hypervisor Platform is switched off. Switch it on as an administrator, and restart Windows:\n    dism /online /enable-feature /featurename:HypervisorPlatform /all"));
        assert_eq!(trouble(true, false).unwrap(), "the hypervisor of Windows does not run. Virtualization may be switched off in the computer's firmware, or this is a machine in a machine that does not allow it. The Windows Hypervisor Platform may be off, too. To switch it on, run this as an administrator, and restart Windows:\n    dism /online /enable-feature /featurename:HypervisorPlatform /all");
    }
}
