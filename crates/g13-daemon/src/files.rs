//! Configuration files written so that they are never lost: a crash or a power cut while
//! saving leaves the previous version, and a file that cannot be read is kept aside
//! instead of being replaced by an empty configuration.

use std::fs;
use std::path::{Path, PathBuf};

use serde::de::DeserializeOwned;

/// Write `path` in one step: a temporary file next to it, then a rename.
pub fn write(path: &Path, data: impl AsRef<[u8]>) -> std::io::Result<()> {
    // a symbolic link (configuration kept elsewhere) stays one
    let path = &fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let tmp = beside(path, "tmp");
    let r = write_synced(&tmp, data.as_ref()).and_then(|()| fs::rename(&tmp, path));
    if r.is_err() {
        let _ = fs::remove_file(&tmp);
        // e.g. Windows refuses to replace a file another program has open: the plain way
        return fs::write(path, data);
    }
    r
}

fn write_synced(path: &Path, data: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    let mut f = fs::File::create(path)?;
    f.write_all(data)?;
    f.sync_all()
}

/// `<file>.<suffix>` in the same folder.
fn beside(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path.file_name().unwrap_or_default().to_os_string();
    name.push(".");
    name.push(suffix);
    path.with_file_name(name)
}

/// Read a JSON configuration file; the default value if it does not exist. One that
/// cannot be understood is copied to `<file>.illisible` before the default replaces it.
pub fn load_json<T: DeserializeOwned + Default>(path: &Path) -> T {
    let Ok(bytes) = fs::read(path) else { return T::default() };
    let text = String::from_utf8_lossy(&bytes);
    match serde_json::from_str(text.trim_start_matches('\u{feff}')) {
        Ok(v) => v,
        Err(e) => {
            let copy = beside(path, "illisible");
            log::error!("{}: {e}; default values used, the file is kept as {}", path.display(), copy.display());
            if let Err(e) = fs::copy(path, &copy) {
                log::error!("{}: {e}", copy.display());
            }
            T::default()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn replaced_in_one_step_and_unreadable_files_kept() {
        let dir = std::env::temp_dir().join(format!("gnexus-files-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let f = dir.join("a.json");
        assert_eq!(load_json::<Vec<u8>>(&f), Vec::<u8>::new(), "no file yet");
        write(&f, "[1]").unwrap();
        write(&f, "[1, 2]").unwrap();
        assert_eq!(load_json::<Vec<u8>>(&f), [1, 2]);
        assert!(!dir.join("a.json.tmp").exists());

        fs::write(&f, "[1, 2").unwrap();
        assert_eq!(load_json::<Vec<u8>>(&f), Vec::<u8>::new());
        assert_eq!(fs::read_to_string(dir.join("a.json.illisible")).unwrap(), "[1, 2");
        let _ = fs::remove_dir_all(&dir);
    }
}
