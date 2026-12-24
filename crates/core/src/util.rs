use crate::error::{Error, Result};
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

pub fn now_unix() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .unwrap_or(0)
}

pub fn atomic_write(path: &Path, contents: &[u8], mode: u32) -> Result<()> {
    let parent = path
        .parent()
        .ok_or_else(|| Error::InvalidInput(format!("path has no parent: {}", path.display())))?;
    fs::create_dir_all(parent)
        .map_err(|err| Error::io(format!("create {}", parent.display()), err))?;
    let temp = temp_path(path);
    let mut file = OpenOptions::new()
        .create_new(true)
        .write(true)
        .mode(mode)
        .open(&temp)
        .map_err(|err| Error::io(format!("create {}", temp.display()), err))?;
    file.write_all(contents)
        .map_err(|err| Error::io(format!("write {}", temp.display()), err))?;
    file.sync_all()
        .map_err(|err| Error::io(format!("sync {}", temp.display()), err))?;
    drop(file);
    fs::rename(&temp, path).map_err(|err| {
        Error::io(
            format!("rename {} -> {}", temp.display(), path.display()),
            err,
        )
    })?;
    Ok(())
}

fn temp_path(path: &Path) -> PathBuf {
    let name = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("file");
    path.with_file_name(format!(".{name}.tmp.{}.{}", std::process::id(), now_unix()))
}

pub fn remove_any(path: &Path) -> Result<()> {
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.file_type().is_symlink() || !meta.is_dir() => fs::remove_file(path)
            .map_err(|err| Error::io(format!("remove {}", path.display()), err)),
        Ok(_) => fs::remove_dir_all(path)
            .map_err(|err| Error::io(format!("remove {}", path.display()), err)),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(err) => Err(Error::io(format!("stat {}", path.display()), err)),
    }
}

/// Like [`remove_any`], also for folders that [`make_deletable`] is for.
pub fn remove_tree(path: &Path) -> Result<()> {
    make_deletable(path);
    remove_any(path)
}

/// Some programs make their folders read-only, as Go does with its downloads,
/// and nothing in those can be deleted.
pub fn make_deletable(path: &Path) {
    let mut folders = vec![path.to_path_buf()];
    while let Some(folder) = folders.pop() {
        let Ok(meta) = fs::symlink_metadata(&folder) else {
            continue;
        };
        if !meta.is_dir() {
            continue;
        }
        let mode = meta.permissions().mode();
        if mode & 0o700 != 0o700 {
            let _ = fs::set_permissions(&folder, fs::Permissions::from_mode(mode | 0o700));
        }
        folders.extend(
            fs::read_dir(&folder)
                .into_iter()
                .flatten()
                .flatten()
                .filter_map(|entry| {
                    entry
                        .file_type()
                        .is_ok_and(|kind| kind.is_dir())
                        .then(|| entry.path())
                }),
        );
    }
}

pub fn is_symlink_to(path: &Path, target: &Path) -> bool {
    fs::read_link(path)
        .map(|current| current == target)
        .unwrap_or(false)
}

pub fn pid_alive(pid: u32) -> bool {
    pid > 0 && Path::new("/proc").join(pid.to_string()).exists()
}

pub fn copy_dir_all(source: &Path, dest: &Path) -> Result<()> {
    fs::create_dir_all(dest).map_err(|err| Error::io(format!("create {}", dest.display()), err))?;
    for entry in
        fs::read_dir(source).map_err(|err| Error::io(format!("read {}", source.display()), err))?
    {
        let entry = entry.map_err(|err| Error::io(format!("read {}", source.display()), err))?;
        let path = entry.path();
        let target = dest.join(entry.file_name());
        let metadata = fs::symlink_metadata(&path)
            .map_err(|err| Error::io(format!("stat {}", path.display()), err))?;
        if metadata.file_type().is_symlink() {
            let link = fs::read_link(&path)
                .map_err(|err| Error::io(format!("read link {}", path.display()), err))?;
            std::os::unix::fs::symlink(&link, &target)
                .map_err(|err| Error::io(format!("link {}", target.display()), err))?;
        } else if metadata.is_dir() {
            copy_dir_all(&path, &target)?;
        } else if metadata.is_file() {
            fs::copy(&path, &target)
                .map_err(|err| Error::io(format!("copy {}", path.display()), err))?;
        }
    }
    Ok(())
}
