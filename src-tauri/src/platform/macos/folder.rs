//! What macOS remembers about a folder: a bookmark that finds it again after a move or a rename,
//! and the volume it is on.

use std::{
    ffi::CString,
    fs, io,
    os::unix::{ffi::OsStrExt as _, fs::MetadataExt as _},
    path::{Path, PathBuf},
    ptr,
};

use core_foundation::{
    array::CFArray,
    base::{CFType, TCFType},
    boolean::CFBoolean,
    data::CFData,
    dictionary::CFDictionary,
    string::CFString,
    url::CFURL,
};
use core_foundation_sys::{
    base::{Boolean, kCFAllocatorDefault},
    error::CFErrorRef,
    string::CFStringRef,
    url::{
        CFURLCopyResourcePropertiesForKeys, CFURLCreateBookmarkData,
        CFURLCreateByResolvingBookmarkData, kCFBookmarkResolutionWithoutMountingMask,
        kCFBookmarkResolutionWithoutUIMask, kCFURLIsUbiquitousItemKey, kCFURLVolumeNameKey,
        kCFURLVolumeUUIDStringKey,
    },
    url_enumerator::{
        CFURLEnumeratorCreateForMountedVolumes, CFURLEnumeratorGetNextURL,
        kCFURLEnumeratorDefaultBehavior, kCFURLEnumeratorSuccess,
    },
};
use objc2::rc::autoreleasepool;
use serde::{Deserialize, Serialize};

/// Stored beside the folder's path. Every part is None where the file system has none.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FolderIdentity {
    pub bookmark: Option<Vec<u8>>,
    pub volume_uuid: Option<String>,
    /// None on the startup disk, which needs no name to be found.
    pub volume_name: Option<String>,
}

impl FolderIdentity {
    pub fn of(folder: &Path) -> Self {
        Self {
            bookmark: create_bookmark(folder),
            volume_uuid: volume_uuid(folder),
            volume_name: external_volume_name(folder),
        }
    }

    /// Where the folder is now, and whether the bookmark should be made again. Asks the user
    /// nothing and mounts nothing.
    pub fn locate(&self) -> Option<(PathBuf, bool)> {
        let bookmark = self.bookmark.as_deref()?;
        autoreleasepool(|_| {
            let data = CFData::from_buffer(bookmark);
            let mut stale: Boolean = 0;
            let mut error: CFErrorRef = ptr::null_mut();
            // SAFETY: `data` outlives the call, the out-pointers are valid, and a returned URL or
            // error is owned by us and released by the wrapper.
            let url = unsafe {
                let url = CFURLCreateByResolvingBookmarkData(
                    kCFAllocatorDefault,
                    data.as_concrete_TypeRef(),
                    kCFBookmarkResolutionWithoutUIMask | kCFBookmarkResolutionWithoutMountingMask,
                    ptr::null(),
                    ptr::null(),
                    &raw mut stale,
                    &raw mut error,
                );
                release_error(error);
                (!url.is_null()).then(|| CFURL::wrap_under_create_rule(url))
            }?;
            Some((url.to_path()?, stale != 0))
        })
    }
}

fn create_bookmark(folder: &Path) -> Option<Vec<u8>> {
    autoreleasepool(|_| {
        let url = CFURL::from_path(folder, true)?;
        let mut error: CFErrorRef = ptr::null_mut();
        // SAFETY: `url` outlives the call, `error` is a valid out-pointer, and the returned data
        // or error is owned by us and released by the wrapper.
        unsafe {
            let data = CFURLCreateBookmarkData(
                kCFAllocatorDefault,
                url.as_concrete_TypeRef(),
                0,
                ptr::null(),
                ptr::null(),
                &raw mut error,
            );
            release_error(error);
            (!data.is_null()).then(|| CFData::wrap_under_create_rule(data).bytes().to_vec())
        }
    })
}

pub fn volume_uuid(path: &Path) -> Option<String> {
    autoreleasepool(|_| {
        // SAFETY: the key is a Core Foundation constant.
        let value = property(&CFURL::from_path(path, true)?, unsafe {
            kCFURLVolumeUUIDStringKey
        })?;
        Some(value.downcast::<CFString>()?.to_string())
    })
}

pub fn is_icloud_item(path: &Path) -> bool {
    autoreleasepool(|_| {
        // SAFETY: the key is a Core Foundation constant.
        CFURL::from_path(path, true)
            .and_then(|url| property(&url, unsafe { kCFURLIsUbiquitousItemKey }))
            .and_then(|value| value.downcast::<CFBoolean>())
            .is_some_and(bool::from)
    })
}

/// Whether files can be made in the folder, without making one.
pub fn check_write_access(folder: &Path) -> io::Result<()> {
    let path = CString::new(folder.as_os_str().as_bytes())?;
    // SAFETY: `path` is a NUL-terminated string that outlives the call.
    if unsafe { libc::access(path.as_ptr(), libc::W_OK | libc::X_OK) } == 0 {
        return Ok(());
    }
    Err(io::Error::last_os_error())
}

/// Whether a volume with this UUID is mounted, under whatever name.
pub fn volume_is_mounted(uuid: &str) -> bool {
    autoreleasepool(|_| {
        // SAFETY: the enumerator is owned by us and outlives the loop. Each URL it hands out is
        // borrowed, so the wrapper retains it.
        unsafe {
            let enumerator = CFURLEnumeratorCreateForMountedVolumes(
                kCFAllocatorDefault,
                kCFURLEnumeratorDefaultBehavior,
                ptr::null(),
            );
            if enumerator.is_null() {
                return false;
            }
            let _enumerator = CFType::wrap_under_create_rule(enumerator.cast());
            let mut url = ptr::null();
            while CFURLEnumeratorGetNextURL(enumerator, &raw mut url, ptr::null_mut())
                == kCFURLEnumeratorSuccess.cast_signed()
            {
                let volume = CFURL::wrap_under_get_rule(url);
                if property(&volume, kCFURLVolumeUUIDStringKey)
                    .and_then(|value| value.downcast::<CFString>())
                    .is_some_and(|value| value == uuid)
                {
                    return true;
                }
            }
            false
        }
    })
}

pub fn is_on_startup_disk(folder: &Path) -> bool {
    let device = |path: &Path| fs::metadata(path).ok().map(|metadata| metadata.dev());
    device(folder).is_some_and(|folder| {
        ["/", "/System/Volumes/Data"]
            .iter()
            .any(|startup| device(Path::new(startup)) == Some(folder))
    })
}

pub fn external_volume_name(folder: &Path) -> Option<String> {
    if is_on_startup_disk(folder) {
        return None;
    }
    autoreleasepool(|_| {
        // SAFETY: the key is a Core Foundation constant.
        let value = property(&CFURL::from_path(folder, true)?, unsafe {
            kCFURLVolumeNameKey
        })?;
        Some(value.downcast::<CFString>()?.to_string())
    })
}

fn property(url: &CFURL, key: CFStringRef) -> Option<CFType> {
    let mut error: CFErrorRef = ptr::null_mut();
    // SAFETY: `key` is a Core Foundation constant, `url` and the array outlive the call, and the
    // returned dictionary or error is owned by us and released by the wrapper.
    unsafe {
        let key = CFString::wrap_under_get_rule(key);
        let keys = CFArray::from_CFTypes(std::slice::from_ref(&key));
        let values = CFURLCopyResourcePropertiesForKeys(
            url.as_concrete_TypeRef(),
            keys.as_concrete_TypeRef(),
            &raw mut error,
        );
        release_error(error);
        if values.is_null() {
            return None;
        }
        CFDictionary::<CFString, CFType>::wrap_under_create_rule(values)
            .find(&key)
            .map(|value| value.clone())
    }
}

/// # Safety
/// `error` is null or owned by the caller, who does not use it again.
unsafe fn release_error(error: CFErrorRef) {
    if !error.is_null() {
        // SAFETY: guaranteed by the caller.
        drop(unsafe { core_foundation::error::CFError::wrap_under_create_rule(error) });
    }
}

#[cfg(test)]
mod tests {
    use tempfile::tempdir;

    use super::*;

    #[test]
    fn a_bookmark_finds_a_folder_after_a_rename_and_a_move() {
        let parent = tempdir().unwrap();
        let root = fs::canonicalize(parent.path()).unwrap();
        let original = root.join("Backup Mic");
        fs::create_dir(&original).unwrap();
        let identity = FolderIdentity::of(&original);
        assert_eq!(identity.locate(), Some((original.clone(), false)));

        let renamed = root.join("Recordings");
        fs::rename(&original, &renamed).unwrap();
        assert_eq!(identity.locate().unwrap().0, renamed);

        let moved = root.join("Archive/2026");
        fs::create_dir_all(&moved).unwrap();
        let moved = moved.join("Recordings");
        fs::rename(&renamed, &moved).unwrap();
        assert_eq!(identity.locate().unwrap().0, moved);

        fs::remove_dir(&moved).unwrap();
        assert_eq!(identity.locate(), None);
    }

    #[test]
    fn a_volume_is_known_by_its_uuid_and_the_startup_disk_has_no_name() {
        let folder = tempdir().unwrap();
        let identity = FolderIdentity::of(folder.path());
        let uuid = identity.volume_uuid.as_deref().unwrap();

        assert_eq!(identity.volume_name, None);
        assert!(is_on_startup_disk(folder.path()));
        assert!(!is_on_startup_disk(Path::new("/dev")));
        assert_eq!(volume_uuid(folder.path()).as_deref(), Some(uuid));
        assert!(volume_is_mounted(uuid));
        assert!(!volume_is_mounted("00000000-0000-0000-0000-000000000000"));
        assert_eq!(volume_uuid(&folder.path().join("missing")), None);
        assert!(!is_icloud_item(folder.path()));
    }
}
