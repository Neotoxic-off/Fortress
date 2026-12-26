//! Hardening this process against the other programs of the same user, and against crash dumps.

use std::io;
use std::ptr;

use windows::Win32::Foundation::{HANDLE, HLOCAL, LocalFree, WIN32_ERROR};
use windows::Win32::Security::Authorization::{
    ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1, SE_KERNEL_OBJECT,
    SetSecurityInfo,
};
use windows::Win32::Security::{
    ACL, DACL_SECURITY_INFORMATION, GetSecurityDescriptorDacl, PROTECTED_DACL_SECURITY_INFORMATION,
    PSECURITY_DESCRIPTOR,
};
use windows::Win32::System::ErrorReporting::WerAddExcludedApplication;
use windows::Win32::System::LibraryLoader::{
    LOAD_LIBRARY_SEARCH_SYSTEM32, SetDefaultDllDirectories,
};
use windows::Win32::System::Threading::GetCurrentProcess;
use windows::core::{BOOL, HSTRING, PCWSTR, w};

/// A protected DACL with one entry: the owner, which is every program running as this user,
/// may only query basic information, wait for and end the process (`0x0010_1001`: what Task Manager
/// needs). Owner Rights also takes away the owner's implicit right to change this DACL back.
/// Reading or writing memory, injecting a thread, duplicating a handle or taking a dump are
/// refused; an administrator using the debug privilege is not stopped.
const OWNER_MAY_ONLY_QUERY_AND_END: PCWSTR = w!("D:P(A;;0x00101001;;;OW)");

/// From now on, Windows looks for every library loaded by name in System32 only, never in the
/// folder the program runs from, where a download may have dropped a fake one.
pub fn load_libraries_from_system_only() -> io::Result<()> {
    // SAFETY: the call takes a flag and only changes where this process looks for libraries.
    Ok(unsafe { SetDefaultDllDirectories(LOAD_LIBRARY_SEARCH_SYSTEM32) }?)
}

/// Refuses other programs of this user the rights to read this process's memory or dump it.
pub fn deny_memory_access() -> io::Result<()> {
    let mut descriptor: PSECURITY_DESCRIPTOR = PSECURITY_DESCRIPTOR::default();
    // SAFETY: the SDDL is a static wide string; `descriptor` is a valid place for the descriptor
    // the call allocates with LocalAlloc.
    unsafe {
        ConvertStringSecurityDescriptorToSecurityDescriptorW(
            OWNER_MAY_ONLY_QUERY_AND_END,
            SDDL_REVISION_1,
            &raw mut descriptor,
            None,
        )
    }?;
    let applied: io::Result<()> = apply_dacl(descriptor);
    // SAFETY: the descriptor came from LocalAlloc above, nothing points into it any more, and it
    // is freed once.
    unsafe { LocalFree(Some(HLOCAL(descriptor.0))) };
    applied
}

fn apply_dacl(descriptor: PSECURITY_DESCRIPTOR) -> io::Result<()> {
    let (mut present, mut defaulted): (BOOL, BOOL) = (BOOL::default(), BOOL::default());
    let mut dacl: *mut ACL = ptr::null_mut();
    // SAFETY: `descriptor` is a valid descriptor and every output is a valid place to write.
    unsafe {
        GetSecurityDescriptorDacl(
            descriptor,
            &raw mut present,
            &raw mut dacl,
            &raw mut defaulted,
        )
    }?;
    // SAFETY: GetCurrentProcess has no precondition; its pseudo handle needs no closing.
    let process: HANDLE = unsafe { GetCurrentProcess() };
    // SAFETY: `dacl` points into `descriptor`, which outlives the call; the process handle has
    // every right, WRITE_DAC included.
    let result: WIN32_ERROR = unsafe {
        SetSecurityInfo(
            process,
            SE_KERNEL_OBJECT,
            DACL_SECURITY_INFORMATION | PROTECTED_DACL_SECURITY_INFORMATION,
            None,
            None,
            Some(dacl),
            None,
        )
    };
    Ok(result.ok()?)
}

/// Keeps Windows Error Reporting from collecting a crash dump of `program` (an executable's
/// file name) for this user. The setting stays in the registry; repeating it changes nothing.
pub fn exclude_from_error_reports(program: &str) -> io::Result<()> {
    // SAFETY: the name is a valid wide string for the whole call; false keeps it to this user.
    unsafe { WerAddExcludedApplication(&HSTRING::from(program), false) }?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::Security::Authorization::{
        ConvertSecurityDescriptorToStringSecurityDescriptorW, GetSecurityInfo,
    };
    use windows::Win32::System::ErrorReporting::WerRemoveExcludedApplication;
    use windows::core::PWSTR;

    /// The DACL this process carries now, in SDDL. Reading it back, rather than trying to open the
    /// process, gives the same answer whether or not the test runs as an administrator, whom the
    /// DACL does not stop.
    fn current_dacl() -> io::Result<String> {
        let mut descriptor: PSECURITY_DESCRIPTOR = PSECURITY_DESCRIPTOR::default();
        // SAFETY: GetCurrentProcess has no precondition; its pseudo handle needs no closing.
        let process: HANDLE = unsafe { GetCurrentProcess() };
        // SAFETY: the process handle has every right, READ_CONTROL included; `descriptor` is a
        // valid place for the descriptor the call allocates with LocalAlloc.
        let result: WIN32_ERROR = unsafe {
            GetSecurityInfo(
                process,
                SE_KERNEL_OBJECT,
                DACL_SECURITY_INFORMATION,
                None,
                None,
                None,
                None,
                Some(&raw mut descriptor),
            )
        };
        result.ok()?;
        let mut text: PWSTR = PWSTR::null();
        // SAFETY: `descriptor` is the valid descriptor read above; `text` is a valid place for
        // the string the call allocates with LocalAlloc.
        let converted: windows::core::Result<()> = unsafe {
            ConvertSecurityDescriptorToStringSecurityDescriptorW(
                descriptor,
                SDDL_REVISION_1,
                DACL_SECURITY_INFORMATION,
                &raw mut text,
                None,
            )
        };
        let sddl: io::Result<String> = match converted {
            // SAFETY: the call succeeded, so `text` is the string it allocated, read before it is
            // freed below.
            Ok(()) => unsafe { text.to_string() }.map_err(io::Error::other),
            Err(error) => Err(error.into()),
        };
        // SAFETY: the string came from LocalAlloc above (or is null, which frees nothing), nothing
        // points into it any more, and it is freed once.
        unsafe { LocalFree(Some(HLOCAL(text.0.cast()))) };
        // SAFETY: the descriptor came from LocalAlloc above, nothing points into it any more, and
        // it is freed once.
        unsafe { LocalFree(Some(HLOCAL(descriptor.0))) };
        sddl
    }

    #[test]
    fn deny_memory_access_leaves_the_owner_only_query_wait_and_end() -> io::Result<()> {
        deny_memory_access()?;
        assert_eq!(current_dacl()?, "D:P(A;;0x101001;;;OW)");
        Ok(())
    }

    #[test]
    fn exclude_from_error_reports_records_the_program() -> io::Result<()> {
        const PROGRAM: &str = "fortress-win-test.exe";
        exclude_from_error_reports(PROGRAM)?;
        // SAFETY: the name is a valid wide string for the call.
        unsafe { WerRemoveExcludedApplication(&HSTRING::from(PROGRAM), false) }?;
        Ok(())
    }
}
