//! A private folder with the files that a program looks at. It is deleted when dropped.

use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::os::unix::fs::PermissionsExt;
use std::path::{Component, Path, PathBuf};

use tempfile::TempDir;

const MAX_PATH_BYTES: usize = 1024;

pub(super) struct Room {
    folder: TempDir,
    /// Without links in it, so that it compares with what the programs print.
    root: PathBuf,
}

impl Room {
    /// Only the user of the server can open it.
    pub fn new() -> io::Result<Self> {
        let folder = tempfile::Builder::new()
            .prefix("knightsaber-")
            .permissions(fs::Permissions::from_mode(0o700))
            .tempdir()?;
        let root = folder.path().canonicalize()?;
        let room = Self { folder, root };
        fs::create_dir(room.files())?;
        fs::create_dir(room.work())?;
        Ok(room)
    }

    /// What the program looks at.
    pub fn files(&self) -> PathBuf {
        self.root.join("files")
    }

    /// Where the program starts and may write. No file of a pull request is in it.
    pub fn work(&self) -> PathBuf {
        self.root.join("work")
    }

    /// Writes a file of ours beside those of the pull request.
    pub fn write_own(&self, name: &str, text: &str) -> io::Result<PathBuf> {
        let path = self.root.join(name);
        fs::write(&path, text)?;
        Ok(path)
    }

    /// Writes a file of the pull request below `side`. The path comes from outside, so one that
    /// could lead anywhere else is refused. There are no links, because nothing here makes any.
    pub fn write(&self, side: &str, path: &str, text: &str) -> io::Result<()> {
        let path = clean(path).ok_or(io::ErrorKind::InvalidFilename)?;
        let path = self.files().join(side).join(path);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        // Two names can be the same file where case does not count.
        let mut file = OpenOptions::new().write(true).create_new(true).open(path)?;
        file.write_all(text.as_bytes())
    }

    /// The path in the repository of a file that the program names.
    pub fn path_of(&self, side: &str, named: &str) -> Option<String> {
        let named = Path::new(named);
        let inside = named.strip_prefix(self.files()).unwrap_or(named);
        let inside = inside.strip_prefix(side).ok()?;
        inside.to_str().map(str::to_owned)
    }

    /// Deletes it now and says when that fails.
    pub fn close(self) {
        if let Err(error) = self.folder.close() {
            tracing::warn!(%error, "a temporary folder was not deleted");
        }
    }
}

/// Returns `None` for a path that is not plainly inside its folder.
fn clean(path: &str) -> Option<&Path> {
    let is_plain = path.len() <= MAX_PATH_BYTES
        && !path.contains(|c: char| c.is_control() || c == '\\')
        && path.split('/').all(|part| !["", ".", ".."].contains(&part));
    let path = Path::new(path);
    let mut parts = path.components();
    let is_inside = parts.all(|part| matches!(part, Component::Normal(_)));
    (is_plain && is_inside).then_some(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hostile_paths_are_refused_and_nothing_is_left_behind() {
        let room = Room::new().unwrap();
        for path in [
            "",
            "/etc/passwd",
            "../x",
            "a/../../x",
            "a//b",
            "./a",
            "a/.",
            "a\0b",
            "a\nb",
            "a\\b",
        ] {
            assert!(room.write("new", path, "x").is_err(), "{path:?}");
        }
        assert!(room.write("new", &"a/b".repeat(600), "x").is_err());
        room.write("new", "a/b c.py", "x").unwrap();
        assert!(room.write("new", "a/b c.py", "y").is_err(), "written twice");
        assert!(room.write("new", "a/b c.py/d", "y").is_err());
        let named = room.files().join("new/a/b c.py");
        assert_eq!(fs::read_to_string(&named).unwrap(), "x");
        let named = named.to_str().unwrap();
        assert_eq!(room.path_of("new", named).unwrap(), "a/b c.py");
        assert_eq!(room.path_of("old", named), None);
        assert_eq!(room.path_of("new", "/etc/passwd"), None);
        let root = room.root.clone();
        let mode = fs::metadata(&root).unwrap().permissions().mode();
        assert_eq!(mode & 0o077, 0);
        drop(room);
        assert!(!root.exists());
    }
}
