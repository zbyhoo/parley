//! Only a manual terminal lookup may authenticate. Do not infer permanent
//! access from the duration of a successful lookup, or from a cache file.
use super::{Budget, MAX_BYTES, Reason};
use std::ffi::c_void;
use std::ptr::null;
use std::sync::mpsc;

type Ref = *const c_void;

#[link(name = "Security", kind = "framework")]
unsafe extern "C" {
    static kSecClass: Ref;
    static kSecClassGenericPassword: Ref;
    static kSecAttrAccount: Ref;
    static kSecAttrService: Ref;
    static kSecReturnData: Ref;
    static kSecUseAuthenticationUI: Ref;
    static kSecUseAuthenticationUIFail: Ref;
    fn SecItemCopyMatching(query: Ref, result: *mut Ref) -> i32;
}

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    static kCFBooleanTrue: Ref;
    static kCFTypeDictionaryKeyCallBacks: c_void;
    static kCFTypeDictionaryValueCallBacks: c_void;
    #[cfg(test)]
    fn CFDictionaryGetValue(dictionary: Ref, key: Ref) -> Ref;
    fn CFStringCreateWithBytes(
        allocator: Ref,
        bytes: *const u8,
        len: isize,
        encoding: u32,
        external: u8,
    ) -> Ref;
    fn CFDictionaryCreate(
        allocator: Ref,
        keys: *const Ref,
        values: *const Ref,
        count: isize,
        key_callbacks: Ref,
        value_callbacks: Ref,
    ) -> Ref;
    fn CFGetTypeID(value: Ref) -> usize;
    fn CFDataGetTypeID() -> usize;
    fn CFDataGetLength(data: Ref) -> isize;
    fn CFDataGetBytePtr(data: Ref) -> *const u8;
    fn CFRelease(value: Ref);
}

struct Owned(Ref);

impl Drop for Owned {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: Each owned reference comes from Create or Copy.
            unsafe { CFRelease(self.0) };
        }
    }
}

fn query(account: &str, interactive: bool) -> Result<Owned, Reason> {
    let string = |s: &str| {
        // SAFETY: CF copies the supplied UTF-8 bytes.
        Owned(unsafe {
            CFStringCreateWithBytes(null(), s.as_ptr(), s.len() as isize, 0x0800_0100, 0)
        })
    };
    let account = string(account);
    let service = string("Claude Code-credentials");
    if account.0.is_null() || service.0.is_null() {
        return Err(Reason::Failed);
    }
    // SAFETY: Both arrays have five elements. CFType callbacks retain
    // the two strings when the dictionary outlives the local references.
    unsafe {
        let keys = [
            kSecClass,
            kSecAttrService,
            kSecAttrAccount,
            kSecReturnData,
            kSecUseAuthenticationUI,
        ];
        let values = [
            kSecClassGenericPassword,
            service.0,
            account.0,
            kCFBooleanTrue,
            kSecUseAuthenticationUIFail,
        ];
        let count = if interactive { 4 } else { 5 };
        let dictionary = Owned(CFDictionaryCreate(
            null(),
            keys.as_ptr(),
            values.as_ptr(),
            count,
            &raw const kCFTypeDictionaryKeyCallBacks,
            &raw const kCFTypeDictionaryValueCallBacks,
        ));
        if dictionary.0.is_null() {
            return Err(Reason::Failed);
        }
        Ok(dictionary)
    }
}

#[test]
fn background_query_explicitly_forbids_authentication_ui() {
    // Construct dictionaries only. No Keychain operation in this test.
    let silent = query("fixture", false).unwrap();
    let manual = query("fixture", true).unwrap();
    // SAFETY: Both dictionaries are live. Keys are framework constants.
    unsafe {
        assert_eq!(
            CFDictionaryGetValue(silent.0, kSecUseAuthenticationUI),
            kSecUseAuthenticationUIFail
        );
        assert!(CFDictionaryGetValue(manual.0, kSecUseAuthenticationUI).is_null());
        assert_eq!(
            CFDictionaryGetValue(silent.0, kSecReturnData),
            kCFBooleanTrue
        );
    }
}

fn lookup_status(status: i32) -> Result<(), Reason> {
    match status {
        0 => Ok(()),
        -25300 => Err(Reason::NoLogin),        // errSecItemNotFound
        -128 | -25293 => Err(Reason::Consent), // errSecUserCanceled / errSecAuthFailed
        // A locked keychain can return errSecInteractionNotAllowed. A
        // failed silent read alone is insufficient to revoke prior consent.
        _ => Err(Reason::Failed),
    }
}

#[test]
fn temporary_keychain_errors_do_not_signal_revoked_consent() {
    for status in [-25308, -25315, -25291] {
        assert_eq!(lookup_status(status), Err(Reason::Failed));
    }
    assert_eq!(lookup_status(-25300), Err(Reason::NoLogin));
    assert_eq!(lookup_status(-128), Err(Reason::Consent));
    assert_eq!(lookup_status(-25293), Err(Reason::Consent));
}

fn lookup(account: &str, interactive: bool) -> Result<Vec<u8>, Reason> {
    let query = query(account, interactive)?;
    // SAFETY: The default match limit is one item. Check the returned
    // type before copying the bytes while the owned data is still live.
    unsafe {
        let mut data = Owned(null());
        lookup_status(SecItemCopyMatching(query.0, &mut data.0))?;
        if data.0.is_null() || CFGetTypeID(data.0) != CFDataGetTypeID() {
            return Err(Reason::InvalidFormat);
        }
        let len = CFDataGetLength(data.0);
        let bytes = CFDataGetBytePtr(data.0);
        if bytes.is_null() || !(1..=MAX_BYTES as isize).contains(&len) {
            return Err(Reason::InvalidFormat);
        }
        Ok(std::slice::from_raw_parts(bytes, len as usize).to_vec())
    }
}

// Only standalone quota helpers call this. A slow keychain must not hold
// the writer lock or the helper open beyond its cancellation budget.
pub(super) fn read(account: &str, interactive: bool, budget: Budget) -> Result<Vec<u8>, Reason> {
    budget.check().map_err(|_| Reason::Timeout)?;
    let account = account.to_owned();
    let (tx, rx) = mpsc::channel();
    std::thread::Builder::new()
        .spawn(move || {
            let _ = tx.send(lookup(&account, interactive));
        })
        .map_err(|_| Reason::Failed)?;
    loop {
        budget.check().map_err(|_| Reason::Timeout)?;
        match rx.recv_timeout(std::time::Duration::from_millis(50)) {
            Ok(result) => return result,
            Err(mpsc::RecvTimeoutError::Disconnected) => return Err(Reason::Failed),
            Err(mpsc::RecvTimeoutError::Timeout) => {}
        }
    }
}
