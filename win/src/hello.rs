//! Windows Hello: asking the user to confirm it is them, by face, fingerprint or PIN, in a
//! prompt Windows draws over a window of this app. The answer comes from Windows, not from a page.

use std::ffi::c_void;
use std::io;
use std::ptr;

use windows::Security::Credentials::UI::{
    UserConsentVerificationResult, UserConsentVerifier, UserConsentVerifierAvailability,
};
use windows::Win32::Foundation::HWND;
use windows::Win32::System::WinRT::IUserConsentVerifierInterop;
use windows::core::{HSTRING, factory};
use windows_future::IAsyncOperation;

/// True when Windows Hello is set up for this user and its device is present.
pub fn available() -> io::Result<bool> {
    let availability: UserConsentVerifierAvailability =
        UserConsentVerifier::CheckAvailabilityAsync()?.join()?;
    Ok(availability == UserConsentVerifierAvailability::Available)
}

/// Shows the Windows Hello prompt with `message` over `window` (a window handle of this
/// process, as tao gives it) and waits for the answer: true only once Windows verified the user.
/// Call it off the window's own thread, which must keep running for the prompt to show.
pub fn verify(window: isize, message: &str) -> io::Result<bool> {
    let interop: IUserConsentVerifierInterop =
        factory::<UserConsentVerifier, IUserConsentVerifierInterop>()?;
    let owner: HWND = HWND(ptr::with_exposed_provenance_mut::<c_void>(
        window.cast_unsigned(),
    ));
    // SAFETY: Windows checks the window handle itself and fails on one that is not a window;
    // the message is a valid string for the whole call.
    let asked: IAsyncOperation<UserConsentVerificationResult> =
        unsafe { interop.RequestVerificationForWindowAsync(owner, &HSTRING::from(message)) }?;
    Ok(asked.join()? == UserConsentVerificationResult::Verified)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Whatever this PC has, Windows answers; the prompt itself needs a person and is not tested.
    #[test]
    fn available_gets_an_answer_from_windows() {
        assert!(available().is_ok());
    }
}
