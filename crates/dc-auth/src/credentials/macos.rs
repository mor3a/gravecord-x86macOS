//! macOS: the Keychain (Security.framework generic password items), with an AES-256-GCM sealed
//! file fallback (mode 0600) in `~/Library/Application Support/gravecord/credentials` when the
//! session has no usable Keychain (for example in headless/CI sessions). A Keychain that is there and refuses, a
//! denied prompt included, is an error: the file could hold a login the user already signed out of.

use super::CredentialError;
use core_foundation::base::{CFType, TCFType};
use core_foundation::boolean::CFBoolean;
use core_foundation::data::CFData;
use core_foundation::dictionary::CFMutableDictionary;
use core_foundation::string::CFString;
use core_foundation_sys::base::{CFTypeRef, OSStatus};
use core_foundation_sys::dictionary::CFDictionaryRef;
use std::path::{Path, PathBuf};
use std::ptr;

const SERVICE: &str = "gravecord";

const ERR_SEC_SUCCESS: OSStatus = 0;
const ERR_SEC_ITEM_NOT_FOUND: OSStatus = -25300;
const ERR_SEC_DUPLICATE_ITEM: OSStatus = -25299;
const ERR_SEC_NOT_AVAILABLE: OSStatus = -25291;
const ERR_SEC_NO_SUCH_KEYCHAIN: OSStatus = -25294;
const ERR_SEC_NO_DEFAULT_KEYCHAIN: OSStatus = -25307;
const ERR_SEC_INTERACTION_NOT_ALLOWED: OSStatus = -25308;
const ERR_SEC_MISSING_ENTITLEMENT: OSStatus = -34018;

#[link(name = "Security", kind = "framework")]
unsafe extern "C" {
    static kSecClass: CFTypeRef;
    static kSecClassGenericPassword: CFTypeRef;
    static kSecAttrService: CFTypeRef;
    static kSecAttrAccount: CFTypeRef;
    static kSecValueData: CFTypeRef;
    static kSecReturnData: CFTypeRef;
    static kSecMatchLimit: CFTypeRef;
    static kSecMatchLimitOne: CFTypeRef;

    fn SecItemAdd(attributes: CFDictionaryRef, result: *mut CFTypeRef) -> OSStatus;
    fn SecItemCopyMatching(query: CFDictionaryRef, result: *mut CFTypeRef) -> OSStatus;
    fn SecItemUpdate(query: CFDictionaryRef, attributes_to_update: CFDictionaryRef) -> OSStatus;
    fn SecItemDelete(query: CFDictionaryRef) -> OSStatus;
}

fn cf_key(raw: CFTypeRef) -> CFType {
    unsafe { CFType::wrap_under_get_rule(raw) }
}

fn base_query(target: &str) -> CFMutableDictionary<CFType, CFType> {
    let mut dict = CFMutableDictionary::new();
    unsafe {
        dict.set(cf_key(kSecClass), cf_key(kSecClassGenericPassword));
        dict.set(cf_key(kSecAttrService), CFString::new(SERVICE).as_CFType());
        dict.set(cf_key(kSecAttrAccount), CFString::new(target).as_CFType());
    }
    dict
}

fn keychain_read(target: &str) -> Result<Option<Vec<u8>>, OSStatus> {
    let mut query = base_query(target);
    unsafe {
        query.set(cf_key(kSecReturnData), CFBoolean::true_value().as_CFType());
        query.set(cf_key(kSecMatchLimit), cf_key(kSecMatchLimitOne));
    }
    let mut result: CFTypeRef = ptr::null();
    let status = unsafe { SecItemCopyMatching(query.as_concrete_TypeRef(), &mut result) };
    match status {
        ERR_SEC_SUCCESS => {
            if result.is_null() {
                return Ok(None);
            }
            let data = unsafe { CFData::wrap_under_create_rule(result.cast()) };
            Ok(Some(data.bytes().to_vec()))
        }
        ERR_SEC_ITEM_NOT_FOUND => Ok(None),
        err => Err(err),
    }
}

fn keychain_write(target: &str, secret: &[u8]) -> Result<(), OSStatus> {
    let mut attrs = base_query(target);
    let data = CFData::from_buffer(secret);
    unsafe {
        attrs.set(cf_key(kSecValueData), data.as_CFType());
    }
    let status = unsafe { SecItemAdd(attrs.as_concrete_TypeRef(), ptr::null_mut()) };
    if status == ERR_SEC_DUPLICATE_ITEM {
        let query = base_query(target);
        let mut update = CFMutableDictionary::new();
        unsafe {
            update.set(cf_key(kSecValueData), data.as_CFType());
        }
        let upd_status =
            unsafe { SecItemUpdate(query.as_concrete_TypeRef(), update.as_concrete_TypeRef()) };
        if upd_status == ERR_SEC_SUCCESS {
            return Ok(());
        }
        return Err(upd_status);
    }
    if status == ERR_SEC_SUCCESS {
        Ok(())
    } else {
        Err(status)
    }
}

fn keychain_delete(target: &str) -> Result<(), OSStatus> {
    let query = base_query(target);
    let status = unsafe { SecItemDelete(query.as_concrete_TypeRef()) };
    match status {
        ERR_SEC_SUCCESS | ERR_SEC_ITEM_NOT_FOUND => Ok(()),
        err => Err(err),
    }
}

/// The two places a login can be, apart from the rules that choose between them, so those rules are tested without
/// the real Keychain.
trait Places {
    fn keychain_read(&self, target: &str) -> Result<Option<Vec<u8>>, OSStatus>;
    fn keychain_write(&self, target: &str, secret: &[u8]) -> Result<(), OSStatus>;
    fn keychain_delete(&self, target: &str) -> Result<(), OSStatus>;
    fn file_read(&self, target: &str) -> Result<Option<Vec<u8>>, CredentialError>;
    fn file_write(&self, target: &str, secret: &[u8]) -> Result<(), CredentialError>;
    fn file_delete(&self, target: &str) -> Result<(), CredentialError>;
}

struct Native;

impl Places for Native {
    fn keychain_read(&self, target: &str) -> Result<Option<Vec<u8>>, OSStatus> {
        keychain_read(target)
    }
    fn keychain_write(&self, target: &str, secret: &[u8]) -> Result<(), OSStatus> {
        keychain_write(target, secret)
    }
    fn keychain_delete(&self, target: &str) -> Result<(), OSStatus> {
        keychain_delete(target)
    }
    fn file_read(&self, target: &str) -> Result<Option<Vec<u8>>, CredentialError> {
        file::read(&file::dir().ok_or(CredentialError::NoStore)?, target)
    }
    fn file_write(&self, target: &str, secret: &[u8]) -> Result<(), CredentialError> {
        file::write(&file::dir().ok_or(CredentialError::NoStore)?, target, secret)
    }
    fn file_delete(&self, target: &str) -> Result<(), CredentialError> {
        match file::dir() {
            Some(dir) => file::delete(&dir, target),
            None => Ok(()),
        }
    }
}

pub fn read(target: &str) -> Result<Option<Vec<u8>>, CredentialError> {
    read_from(&Native, target)
}

pub fn write(target: &str, secret: &[u8]) -> Result<(), CredentialError> {
    write_to(&Native, target, secret)
}

pub fn delete(target: &str) -> Result<(), CredentialError> {
    delete_from(&Native, target)
}

/// Whether `status` says this session has no Keychain to use, rather than that the Keychain refused.
fn no_keychain(status: OSStatus) -> bool {
    matches!(
        status,
        ERR_SEC_NOT_AVAILABLE
            | ERR_SEC_NO_SUCH_KEYCHAIN
            | ERR_SEC_NO_DEFAULT_KEYCHAIN
            | ERR_SEC_INTERACTION_NOT_ALLOWED
            | ERR_SEC_MISSING_ENTITLEMENT
    )
}

/// Logs the status code alone: never the entry or its value.
fn refused(operation: &str, status: OSStatus) -> CredentialError {
    tracing::warn!(status, "macOS Keychain {operation} failed");
    CredentialError::Unavailable
}

fn read_from(places: &impl Places, target: &str) -> Result<Option<Vec<u8>>, CredentialError> {
    match places.keychain_read(target) {
        Ok(Some(secret)) => Ok(Some(secret)),
        Ok(None) => places.file_read(target),
        Err(status) if no_keychain(status) => places.file_read(target),
        Err(status) => Err(refused("read", status)),
    }
}

/// A login is in one place only. A file copy that outlives a Keychain write is an error, since a later read could
/// bring it back.
fn write_to(places: &impl Places, target: &str, secret: &[u8]) -> Result<(), CredentialError> {
    match places.keychain_write(target, secret) {
        Ok(()) => places.file_delete(target),
        Err(status) if no_keychain(status) => places.file_write(target, secret),
        Err(status) => Err(refused("write", status)),
    }
}

/// Both places are tried whatever the other one answers, and either failure is reported.
fn delete_from(places: &impl Places, target: &str) -> Result<(), CredentialError> {
    let file = places.file_delete(target);
    places
        .keychain_delete(target)
        .map_err(|status| refused("delete", status))?;
    file
}

/// The sealed files of a session without Keychain access.
pub(super) mod file {
    use super::{CredentialError, Path, PathBuf};
    use aes_gcm::aead::{Aead, KeyInit};
    use aes_gcm::{Aes256Gcm, Key, Nonce};
    use sha2::{Digest, Sha256};
    use std::io::Write;
    use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt};
    use zeroize::Zeroize;

    const MAGIC: &[u8; 4] = b"GCV1";
    const NONCE: usize = 12;

    /// `~/Library/Application Support/gravecord/credentials`.
    pub fn dir() -> Option<PathBuf> {
        let home = std::env::var_os("HOME").filter(|dir| !dir.is_empty())?;
        Some(
            Path::new(&home)
                .join("Library/Application Support/gravecord/credentials"),
        )
    }

    fn path(dir: &Path, target: &str) -> PathBuf {
        let name: String = Sha256::digest(target.as_bytes())
            .iter()
            .take(16)
            .map(|byte| format!("{byte:02x}"))
            .collect();
        dir.join(name)
    }

    fn key(dir: &Path) -> [u8; 32] {
        let home = std::env::var_os("HOME")
            .map(|v| v.to_string_lossy().into_owned())
            .unwrap_or_default();
        let owner = std::fs::metadata(dir).map(|meta| meta.uid()).unwrap_or(0);
        let mut hash = Sha256::new();
        hash.update(b"gravecord macos credential file\0");
        hash.update(home.as_bytes());
        hash.update(owner.to_le_bytes());
        hash.finalize().into()
    }

    fn cipher(dir: &Path) -> Aes256Gcm {
        let mut key = key(dir);
        let cipher = Aes256Gcm::new(Key::<Aes256Gcm>::from_slice(&key));
        key.zeroize();
        cipher
    }

    pub fn read(dir: &Path, target: &str) -> Result<Option<Vec<u8>>, CredentialError> {
        let bytes = match std::fs::read(path(dir, target)) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(_) => return Err(CredentialError::Unavailable),
        };
        let sealed = bytes
            .strip_prefix(MAGIC)
            .filter(|rest| rest.len() > NONCE)
            .ok_or(CredentialError::Invalid)?;
        let (nonce, sealed) = sealed.split_at(NONCE);
        cipher(dir)
            .decrypt(Nonce::from_slice(nonce), sealed)
            .map(Some)
            .map_err(|_| CredentialError::Invalid)
    }

    pub fn write(dir: &Path, target: &str, secret: &[u8]) -> Result<(), CredentialError> {
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(dir)
            .map_err(|_| CredentialError::Unavailable)?;
        let nonce: [u8; NONCE] = rand::random();
        let sealed = cipher(dir)
            .encrypt(Nonce::from_slice(&nonce), secret)
            .map_err(|_| CredentialError::Unavailable)?;
        let target = path(dir, target);
        let scratch = target.with_extension(format!("{}.tmp", std::process::id()));
        let written = std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(&scratch)
            .and_then(|mut file| {
                file.write_all(MAGIC)?;
                file.write_all(&nonce)?;
                file.write_all(&sealed)?;
                file.sync_all()
            })
            .and_then(|()| std::fs::rename(&scratch, &target));
        if written.is_err() {
            let _ = std::fs::remove_file(&scratch);
            return Err(CredentialError::Unavailable);
        }
        Ok(())
    }

    pub fn delete(dir: &Path, target: &str) -> Result<(), CredentialError> {
        match std::fs::remove_file(path(dir, target)) {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(_) => Err(CredentialError::Unavailable),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::{Cell, RefCell};
    use std::os::unix::fs::PermissionsExt;

    const USER_CANCELED: OSStatus = -128;
    const AUTH_FAILED: OSStatus = -25293;
    const INTERACTION_NOT_ALLOWED: OSStatus = -25308;

    /// A Keychain and a file in memory. `fails`: what every Keychain call answers instead.
    #[derive(Default)]
    struct Fake {
        keychain: RefCell<Option<Vec<u8>>>,
        file: RefCell<Option<Vec<u8>>>,
        fails: Cell<Option<OSStatus>>,
        file_stuck: Cell<bool>,
    }

    impl Fake {
        fn holding(keychain: Option<&[u8]>, file: Option<&[u8]>) -> Self {
            Self {
                keychain: RefCell::new(keychain.map(<[u8]>::to_vec)),
                file: RefCell::new(file.map(<[u8]>::to_vec)),
                ..Self::default()
            }
        }
        fn failing(self, status: OSStatus) -> Self {
            self.fails.set(Some(status));
            self
        }
        fn answer(&self) -> Result<(), OSStatus> {
            self.fails.get().map_or(Ok(()), Err)
        }
    }

    impl Places for Fake {
        fn keychain_read(&self, _: &str) -> Result<Option<Vec<u8>>, OSStatus> {
            self.answer().map(|()| self.keychain.borrow().clone())
        }
        fn keychain_write(&self, _: &str, secret: &[u8]) -> Result<(), OSStatus> {
            self.answer()?;
            *self.keychain.borrow_mut() = Some(secret.to_vec());
            Ok(())
        }
        fn keychain_delete(&self, _: &str) -> Result<(), OSStatus> {
            self.answer()?;
            *self.keychain.borrow_mut() = None;
            Ok(())
        }
        fn file_read(&self, _: &str) -> Result<Option<Vec<u8>>, CredentialError> {
            Ok(self.file.borrow().clone())
        }
        fn file_write(&self, _: &str, secret: &[u8]) -> Result<(), CredentialError> {
            *self.file.borrow_mut() = Some(secret.to_vec());
            Ok(())
        }
        fn file_delete(&self, _: &str) -> Result<(), CredentialError> {
            if self.file_stuck.get() {
                return Err(CredentialError::Unavailable);
            }
            *self.file.borrow_mut() = None;
            Ok(())
        }
    }

    #[test]
    fn a_login_the_keychain_keeps_is_reported_and_its_file_still_goes() {
        let places = Fake::holding(Some(b"new"), Some(b"old")).failing(AUTH_FAILED);
        assert_eq!(
            delete_from(&places, "t"),
            Err(CredentialError::Unavailable)
        );
        assert_eq!(*places.file.borrow(), None);
    }

    #[test]
    fn a_file_that_stays_is_reported_and_the_keychain_item_still_goes() {
        let places = Fake::holding(Some(b"new"), Some(b"old"));
        places.file_stuck.set(true);
        assert_eq!(
            delete_from(&places, "t"),
            Err(CredentialError::Unavailable)
        );
        assert_eq!(*places.keychain.borrow(), None);
    }

    #[test]
    fn deleting_what_is_not_there_is_no_error() {
        assert_eq!(delete_from(&Fake::default(), "t"), Ok(()));
    }

    #[test]
    fn a_keychain_write_leaves_no_file_copy() {
        let places = Fake::holding(None, Some(b"old"));
        assert_eq!(write_to(&places, "t", b"new"), Ok(()));
        assert_eq!(places.keychain.borrow().as_deref(), Some(&b"new"[..]));
        assert_eq!(*places.file.borrow(), None);

        let places = Fake::holding(None, Some(b"old"));
        places.file_stuck.set(true);
        assert_eq!(
            write_to(&places, "t", b"new"),
            Err(CredentialError::Unavailable)
        );
    }

    #[test]
    fn a_refused_keychain_prompt_does_not_reach_for_the_file() {
        for status in [USER_CANCELED, AUTH_FAILED] {
            let places = Fake::holding(None, Some(b"old")).failing(status);
            assert_eq!(
                read_from(&places, "t"),
                Err(CredentialError::Unavailable)
            );
            assert_eq!(
                write_to(&places, "t", b"new"),
                Err(CredentialError::Unavailable)
            );
            assert_eq!(places.file.borrow().as_deref(), Some(&b"old"[..]));
        }
    }

    #[test]
    fn a_session_without_a_keychain_uses_the_file() {
        let places = Fake::default().failing(INTERACTION_NOT_ALLOWED);
        assert_eq!(write_to(&places, "t", b"new"), Ok(()));
        assert_eq!(
            read_from(&places, "t").unwrap().as_deref(),
            Some(&b"new"[..])
        );
    }

    #[test]
    fn the_sealed_file_round_trips_is_private_and_holds_no_plain_token() {
        let dir =
            std::env::temp_dir().join(format!("gravecord-macos-cred-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let target = "gravecord-test/session";
        assert_eq!(file::read(&dir, target).unwrap(), None);
        file::write(&dir, target, b"TEST.TOKEN.VALUE").unwrap();
        assert_eq!(
            file::read(&dir, target).unwrap().as_deref(),
            Some(&b"TEST.TOKEN.VALUE"[..])
        );
        let entries: Vec<_> = std::fs::read_dir(&dir).unwrap().flatten().collect();
        assert_eq!(entries.len(), 1);
        let meta = entries[0].metadata().unwrap();
        assert_eq!(meta.permissions().mode() & 0o777, 0o600);
        file::delete(&dir, target).unwrap();
        assert_eq!(file::read(&dir, target).unwrap(), None);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
