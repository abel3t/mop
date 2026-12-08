use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

/// `check_user_and_home` has made sure it is really yours before anything is deleted.
pub fn home() -> &'static Path {
    static HOME: OnceLock<PathBuf> = OnceLock::new();
    HOME.get_or_init(|| {
        // None or relative: check_user_and_home refuses it before anything runs.
        let h = dirs::home_dir().unwrap_or_default();
        std::fs::canonicalize(&h).unwrap_or(h)
    })
}

/// Refuse to run where the deletion guard could be misled: as root (with sudo, every path in home
/// is writable and the guard's "your files" is someone else's), or with a HOME that is not your
/// account's home folder (HOME=/ would make every path "in home").
pub fn check_user_and_home() -> Result<(), String> {
    // SAFETY: geteuid has no preconditions and cannot fail.
    if unsafe { libc::geteuid() } == 0 {
        return Err("do not run mop as root (sudo): run it as yourself, \
                    it asks for the password when something needs it"
            .into());
    }
    let h = home();
    let depth = h
        .components()
        .filter(|c| matches!(c, std::path::Component::Normal(_)))
        .count();
    if !h.is_absolute() || depth < 2 || !h.is_dir() {
        return Err(format!("HOME ({}) is not a home folder", h.display()));
    }
    if let Some(own) = account_home()
        && std::fs::canonicalize(&own).is_ok_and(|own| own != h)
    {
        return Err(format!(
            "HOME is {}, but your account's home folder is {}",
            h.display(),
            own.display()
        ));
    }
    Ok(())
}

fn account_home() -> Option<PathBuf> {
    use std::os::unix::ffi::OsStrExt;
    // SAFETY: getpwuid returns null or a pointer to a static record, read here
    // before any other call could reuse it; pw_dir is null or NUL-terminated.
    unsafe {
        let pw = libc::getpwuid(libc::geteuid());
        if pw.is_null() || (*pw).pw_dir.is_null() {
            return None;
        }
        let dir = std::ffi::CStr::from_ptr((*pw).pw_dir);
        Some(PathBuf::from(std::ffi::OsStr::from_bytes(dir.to_bytes())))
    }
}

pub const SMALL_FILE: u64 = 8 << 20;

/// `SF_DATALESS`: the file or folder is in iCloud (or another cloud provider) and not on this Mac.
/// Opening it, or listing the folder, makes macOS download it, which can take minutes or hang
/// offline.
const SF_DATALESS: u32 = 0x4000_0000;

/// Telling needs only its metadata, which downloads nothing: check this before reading, listing or
/// walking into what is found on disk.
pub fn is_dataless(md: &std::fs::Metadata) -> bool {
    use std::os::macos::fs::MetadataExt;
    md.st_flags() & SF_DATALESS != 0
}

/// Files found in folders mop walks (a cloned repo's `pyvenv.cfg`, a profile's `Local State`) may
/// be links to /dev/zero or a FIFO, or in the cloud only: never read those.
pub fn read_capped(p: &Path, limit: u64) -> Option<Vec<u8>> {
    let md = std::fs::metadata(p).ok()?;
    if !md.is_file() || is_dataless(&md) {
        return None;
    }
    let mut v = Vec::new();
    std::fs::File::open(p)
        .ok()?
        .take(limit)
        .read_to_end(&mut v)
        .ok()?;
    Some(v)
}

pub fn read_text_capped(p: &Path, limit: u64) -> Option<String> {
    read_capped(p, limit).map(|b| String::from_utf8_lossy(&b).into_owned())
}

/// None when a variable without a fallback is unset: the path then names nothing. Not nested.
pub fn expand_env(s: &str) -> Option<String> {
    expand_env_with(s, &|k| std::env::var(k).ok())
}

pub fn expand_env_with(s: &str, var: &dyn Fn(&str) -> Option<String>) -> Option<String> {
    let mut out = String::new();
    let mut rest = s;
    while let Some(i) = rest.find("${") {
        out.push_str(&rest[..i]);
        let after = &rest[i + 2..];
        let Some(j) = after.find('}') else {
            out.push_str(&rest[i..]);
            return Some(out);
        };
        let (name, fallback) = match after[..j].split_once(":-") {
            Some((n, f)) => (n, Some(f)),
            None => (&after[..j], None),
        };
        match var(name).filter(|v| !v.is_empty()) {
            Some(v) => out.push_str(&v),
            None => out.push_str(fallback?),
        }
        rest = &after[j + 1..];
    }
    out.push_str(rest);
    Some(out)
}

pub fn expand_tilde(p: &str) -> PathBuf {
    if p == "~" {
        home().to_path_buf()
    } else if let Some(rest) = p.strip_prefix("~/") {
        home().join(rest)
    } else {
        PathBuf::from(p)
    }
}

pub fn tilde(p: &Path) -> String {
    match p.strip_prefix(home()) {
        Ok(rest) if rest.as_os_str().is_empty() => "~".into(),
        Ok(rest) => format!("~/{}", rest.display()),
        Err(_) => p.display().to_string(),
    }
}

/// Free / total bytes of the volume containing `path`.
pub fn disk_space(path: &Path) -> Option<(u64, u64)> {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;
    let c = CString::new(path.as_os_str().as_bytes()).ok()?;
    // SAFETY: statfs is plain old data, for which all zeroes is a valid value.
    let mut st: libc::statfs = unsafe { std::mem::zeroed() };
    // SAFETY: c is NUL-terminated and outlives the call; st is a valid,
    // writable statfs.
    if unsafe { libc::statfs(c.as_ptr(), &mut st) } != 0 {
        return None;
    }
    let bs = st.f_bsize as u64;
    Some((st.f_bavail as u64 * bs, st.f_blocks as u64 * bs))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn variables_with_fallbacks() {
        let var = |k: &str| match k {
            "SET" => Some("/x/cache".to_string()),
            "EMPTY" => Some(String::new()),
            _ => None,
        };
        let e = |s: &str| expand_env_with(s, &var);
        assert_eq!(e("${SET:-~/.cache}/hf").as_deref(), Some("/x/cache/hf"));
        assert_eq!(e("${UNSET:-~/.cache}/hf").as_deref(), Some("~/.cache/hf"));
        assert_eq!(e("${EMPTY:-~/.cache}/hf").as_deref(), Some("~/.cache/hf"));
        assert_eq!(e("${UNSET}/hf"), None);
        assert_eq!(e("~/plain/{a,b}").as_deref(), Some("~/plain/{a,b}"));
    }

    #[test]
    fn only_the_cloud_flag_makes_a_file_dataless() {
        // A real dataless file needs a cloud provider; the flag test is what every caller shares.
        let t = crate::testutil::TempDir::new("dataless");
        let md = std::fs::metadata(t.file("here")).unwrap();
        assert!(!is_dataless(&md));
    }

    #[test]
    fn capped_reads_take_regular_files_only_and_only_so_much() {
        let t = crate::testutil::TempDir::new("cap");
        let d = t.0.clone();
        let f = d.join("big");
        std::fs::write(&f, vec![b'x'; 100]).unwrap();
        assert_eq!(read_capped(&f, 10).map(|v| v.len()), Some(10));
        std::os::unix::fs::symlink("/dev/zero", d.join("pyvenv.cfg")).unwrap();
        assert!(read_capped(&d.join("pyvenv.cfg"), 1 << 30).is_none());
        let fifo = d.join("fifo");
        let c = std::ffi::CString::new(fifo.to_str().unwrap()).unwrap();
        // SAFETY: c is a valid NUL-terminated path.
        assert_eq!(unsafe { libc::mkfifo(c.as_ptr(), 0o600) }, 0);
        assert!(read_capped(&fifo, 10).is_none(), "a FIFO would block");
    }
}
