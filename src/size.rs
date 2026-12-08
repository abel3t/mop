//! Disk usage that matches `du`: allocated blocks, hard links counted once, symlinks not followed.

use rayon::prelude::*;
use std::collections::HashSet;
use std::fs;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::SystemTime;

#[derive(Default)]
pub struct Seen(Mutex<HashSet<(u64, u64)>>);

impl Seen {
    fn first_time(&self, dev: u64, ino: u64) -> bool {
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert((dev, ino))
    }
}

pub fn size_of(path: &Path) -> u64 {
    let seen = Seen::default();
    measure(path, &seen)
}

fn measure(path: &Path, seen: &Seen) -> u64 {
    let Ok(md) = fs::symlink_metadata(path) else {
        return 0;
    };
    let own = md.blocks() * 512;
    // In the cloud only: listing it would download it.
    if !md.is_dir() || crate::util::is_dataless(&md) {
        if md.nlink() > 1 && !md.is_symlink() && !seen.first_time(md.dev(), md.ino()) {
            return 0;
        }
        return own;
    }
    let Ok(rd) = fs::read_dir(path) else {
        return own;
    };
    let children: Vec<PathBuf> = rd.filter_map(|e| e.ok().map(|e| e.path())).collect();
    own + children.par_iter().map(|c| measure(c, seen)).sum::<u64>()
}

/// (allocated, private) bytes of `path`, in one walk. Allocated is what `du` counts; private is
/// what deleting it would actually free. On APFS a clone (pnpm installs node_modules as clones of
/// its store) shares its blocks with the original, so only each file's unshared ("private") bytes
/// go.
pub fn size_and_private(path: &Path) -> (u64, u64) {
    let seen = Seen::default();
    measure_private(path, &seen)
}

fn measure_private(path: &Path, seen: &Seen) -> (u64, u64) {
    let Ok(md) = fs::symlink_metadata(path) else {
        return (0, 0);
    };
    let own = md.blocks() * 512;
    if !md.is_dir() {
        if md.nlink() > 1 && !md.is_symlink() && !seen.first_time(md.dev(), md.ino()) {
            return (0, 0);
        }
        if md.is_file() {
            return (own, private_bytes(path).unwrap_or(own));
        }
        return (own, own);
    }
    if crate::util::is_dataless(&md) {
        return (own, own);
    }
    let Ok(rd) = fs::read_dir(path) else {
        return (own, own);
    };
    let children: Vec<PathBuf> = rd.filter_map(|e| e.ok().map(|e| e.path())).collect();
    let (all, private) = children
        .par_iter()
        .map(|c| measure_private(c, seen))
        .reduce(|| (0, 0), |a, b| (a.0 + b.0, a.1 + b.1));
    (own + all, own + private)
}

/// APFS `ATTR_CMNEXT_PRIVATESIZE`: bytes of this file not shared with a clone.
fn private_bytes(path: &Path) -> Option<u64> {
    use std::os::unix::ffi::OsStrExt;
    let c = std::ffi::CString::new(path.as_os_str().as_bytes()).ok()?;
    let mut al = libc::attrlist {
        bitmapcount: libc::ATTR_BIT_MAP_COUNT,
        reserved: 0,
        commonattr: 0,
        volattr: 0,
        dirattr: 0,
        fileattr: 0,
        forkattr: libc::ATTR_CMNEXT_PRIVATESIZE,
    };
    // u32 length, then the off_t value (packed, at offset 4).
    let mut buf = [0u8; 32];
    // SAFETY: valid C string, attrlist and buffer of the stated size.
    let r = unsafe {
        libc::getattrlist(
            c.as_ptr(),
            (&mut al as *mut libc::attrlist).cast(),
            buf.as_mut_ptr().cast(),
            buf.len(),
            libc::FSOPT_NOFOLLOW | libc::FSOPT_ATTR_CMN_EXTENDED,
        )
    };
    if r != 0 || u32::from_ne_bytes(buf[0..4].try_into().ok()?) < 12 {
        return None;
    }
    let v = i64::from_ne_bytes(buf[4..12].try_into().ok()?);
    u64::try_from(v).ok()
}

pub fn modified(path: &Path) -> Option<SystemTime> {
    fs::symlink_metadata(path).ok()?.modified().ok()
}

/// A cheap stand-in for "last time something here was touched".
pub fn recent_activity(path: &Path) -> Option<SystemTime> {
    let mut newest = modified(path)?;
    if let Ok(rd) = fs::read_dir(path) {
        for e in rd.flatten() {
            if let Ok(t) = e.metadata().and_then(|m| m.modified()) {
                newest = newest.max(t);
            }
        }
    }
    Some(newest)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn counts_files_and_hardlinks_once() {
        let _tmp_dir = crate::testutil::TempDir::new("size");
        let dir = _tmp_dir.0.clone();
        fs::create_dir_all(dir.join("a/b")).unwrap();
        let mut f = fs::File::create(dir.join("a/b/f")).unwrap();
        f.write_all(&vec![1u8; 100_000]).unwrap();
        drop(f);
        let one = size_of(&dir);
        fs::hard_link(dir.join("a/b/f"), dir.join("a/link")).unwrap();
        let two = size_of(&dir);
        assert!(one >= 100_000);
        assert!(
            two - one < 10_000,
            "hardlink double counted: {one} vs {two}"
        );
    }

    #[test]
    fn clones_share_their_bytes() {
        let _tmp_d = crate::testutil::TempDir::new("clone");
        let d = _tmp_d.0.clone();
        fs::create_dir_all(d.join("store")).unwrap();
        fs::create_dir_all(d.join("node_modules")).unwrap();
        let data: Vec<u8> = (0..4_000_000u32).map(|i| (i * 7 % 251) as u8).collect();
        fs::write(d.join("store/pkg.js"), &data).unwrap();
        fs::write(d.join("node_modules/own.js"), &data).unwrap();
        // `cp -c` makes an APFS clone, as pnpm does.
        let ok = std::process::Command::new("/bin/cp")
            .arg("-c")
            .arg(d.join("store/pkg.js"))
            .arg(d.join("node_modules/pkg.js"))
            .status()
            .unwrap()
            .success();
        assert!(ok);
        let du = size_of(&d.join("node_modules"));
        let (all, private) = size_and_private(&d.join("node_modules"));
        assert!(du >= 8_000_000, "du counts both files: {du}");
        assert_eq!(all, du, "one walk counts what `du` counts");
        // Only own.js is private; the clone frees nothing while the store keeps it.
        assert!(
            (4_000_000..5_000_000).contains(&private),
            "private: {private}"
        );
    }
}
