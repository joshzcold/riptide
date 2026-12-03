//! Notices when riptide is upgraded on disk while it runs. New renderer and
//! helper processes start from the new files and the old browser process
//! rejects them, so pages and media fail to load until a restart.

use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::time::Duration;

const CHECK_EVERY: Duration = Duration::from_secs(60);
/// Status bar messages clear quickly, so the notice comes back until a restart.
const REMIND_EVERY: Duration = Duration::from_secs(60 * 60);

const MESSAGE: &str =
    "riptide was upgraded while running; restart it, or new pages and media may fail to load";

/// A file's device, inode, modification time and size.
type Identity = (u64, u64, i64, u64);

fn identity(path: &Path) -> Option<Identity> {
    let m = std::fs::metadata(path).ok()?;
    Some((m.dev(), m.ino(), m.mtime(), m.len()))
}

/// The files this process loaded that an upgrade replaces.
fn watched_files() -> Vec<PathBuf> {
    let Ok(exe) = std::env::current_exe() else {
        return Vec::new();
    };
    let libcef = exe.with_file_name("libcef.so");
    let mut files = vec![exe];
    if libcef.exists() {
        files.push(libcef);
    }
    files
}

/// Start watching for an upgrade, and say so when one happens.
pub fn after_startup() {
    let files: Vec<(PathBuf, Identity)> = watched_files()
        .into_iter()
        .filter_map(|path| identity(&path).map(|id| (path, id)))
        .collect();
    if files.is_empty() {
        return;
    }
    std::thread::Builder::new()
        .name("upgrade-watch".into())
        .spawn(move || {
            let changed = loop {
                std::thread::sleep(CHECK_EVERY);
                if let Some((path, _)) = files.iter().find(|(path, id)| identity(path) != Some(*id))
                {
                    break path;
                }
            };
            tracing::warn!(path = %changed.display(), "riptide was upgraded on disk");
            loop {
                crate::shell::post_message(rt_core::engine::Level::Warning, MESSAGE.into());
                std::thread::sleep(REMIND_EVERY);
            }
        })
        .ok();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn replacing_a_file_changes_its_identity() {
        let dir = std::env::temp_dir().join(format!("rt-upgrade-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("riptide");
        std::fs::write(&path, b"old").unwrap();
        let before = identity(&path).unwrap();
        assert_eq!(identity(&path), Some(before));

        let staged = dir.join("riptide.new");
        std::fs::write(&staged, b"new build").unwrap();
        std::fs::rename(&staged, &path).unwrap();
        assert_ne!(identity(&path), Some(before));

        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(identity(&path), None);
    }
}
