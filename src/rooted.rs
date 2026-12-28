//! Files of a server, which its plugins can also change.
//!
//! Every path is resolved by the kernel from an open folder that it cannot
//! leave, so links to other parts of the machine never work, not even when
//! they are swapped while the panel is using them.

use cap_std::{
    ambient_authority,
    fs::{Dir, File, OpenOptions, OpenOptionsExt},
};
use std::{
    io::{self, Read, Write},
    path::{Component, Path, PathBuf},
};

/// Opening a pipe that nobody writes to would wait for ever.
const NONBLOCK: i32 = 0o4000;

pub struct Rooted {
    dir: Dir,
}

impl Rooted {
    /// `root` must be a folder that only the panel can replace.
    pub fn open(root: &Path) -> io::Result<Self> {
        Ok(Self { dir: Dir::open_ambient_dir(root, ambient_authority())? })
    }

    /// The content of a file, unless it has more than `most` bytes.
    pub fn read(&self, path: &str, most: u64) -> io::Result<Vec<u8>> {
        let mut raw = Vec::new();
        self.reader(path)?.take(most + 1).read_to_end(&mut raw)?;
        if raw.len() as u64 > most { Err(io::ErrorKind::FileTooLarge.into()) } else { Ok(raw) }
    }

    /// A regular file, to read it little by little.
    pub fn reader(&self, path: &str) -> io::Result<File> {
        let file = self.dir.open_with(relative(path)?, OpenOptions::new().read(true).custom_flags(NONBLOCK))?;
        if file.metadata()?.is_file() { Ok(file) } else { Err(not_a_file()) }
    }

    /// Replace a file in one step, creating its folders.
    pub fn write(&self, path: &str, content: &[u8]) -> io::Result<()> {
        let mut file = self.create(path)?;
        file.write_all(content)?;
        file.finish()
    }

    /// A file to write little by little. It takes its place when it is
    /// finished, and disappears if it never is.
    pub fn create(&self, path: &str) -> io::Result<Unfinished> {
        let path = relative(path)?;
        let name = path.file_name().ok_or_else(not_a_file)?.to_string_lossy().into_owned();
        let folder = path.parent().unwrap_or(Path::new(""));
        if !folder.as_os_str().is_empty() {
            self.dir.create_dir_all(folder)?;
        }
        if self.dir.symlink_metadata(&path).is_ok_and(|meta| meta.is_dir()) {
            return Err(not_a_file());
        }
        let temporary = folder.join(format!(".{name}.cubel-tmp"));
        // Never write through something a plugin left there.
        let _ = self.dir.remove_file(&temporary);
        let file = self.dir.open_with(&temporary, OpenOptions::new().write(true).create_new(true))?;
        Ok(Unfinished { dir: self.dir.try_clone()?, file, temporary, path, done: false })
    }

    /// The names in a folder.
    pub fn list(&self, path: &str) -> io::Result<Vec<String>> {
        let path = relative(path)?;
        let entries = if path.as_os_str().is_empty() { self.dir.entries()? } else { self.dir.read_dir(path)? };
        entries.map(|entry| Ok(entry?.file_name().to_string_lossy().into_owned())).collect()
    }

    /// What is in a folder, without following links.
    pub fn entries(&self, path: &str) -> io::Result<Vec<Entry>> {
        let path = relative(path)?;
        let entries = if path.as_os_str().is_empty() { self.dir.entries()? } else { self.dir.read_dir(path)? };
        let mut found = Vec::new();
        for entry in entries {
            let entry = entry?;
            // It may disappear meanwhile: the server is alive.
            let Ok(meta) = entry.metadata() else { continue };
            let modified = meta.modified().ok().and_then(|at| at.into_std().duration_since(std::time::UNIX_EPOCH).ok());
            found.push(Entry {
                name: entry.file_name().to_string_lossy().into_owned(),
                folder: meta.is_dir(),
                file: meta.is_file(),
                size: meta.len(),
                modified: modified.map_or(0, |at| at.as_secs() as i64),
            });
        }
        found.sort_by_key(|entry| (!entry.folder, entry.name.to_lowercase()));
        Ok(found)
    }

    /// The second when a file last changed.
    pub fn modified(&self, path: &str) -> io::Result<i64> {
        let at = self.dir.symlink_metadata(relative(path)?)?.modified()?.into_std();
        Ok(at.duration_since(std::time::UNIX_EPOCH).map_or(0, |at| at.as_secs() as i64))
    }

    pub fn is_folder(&self, path: &str) -> bool {
        relative(path).is_ok_and(|path| {
            path.as_os_str().is_empty() || self.dir.symlink_metadata(path).is_ok_and(|meta| meta.is_dir())
        })
    }

    pub fn create_folder(&self, path: &str) -> io::Result<()> {
        let path = relative(path)?;
        if path.as_os_str().is_empty() { Ok(()) } else { self.dir.create_dir_all(path) }
    }

    /// Everything inside a path, itself included: first each folder and then
    /// what it has. Links and other rarities are left out.
    pub fn walk(&self, path: &str, visit: &mut dyn FnMut(&str, bool) -> io::Result<()>) -> io::Result<()> {
        if !self.is_folder(path) {
            // `reader` refuses what is not a file.
            self.reader(path)?;
            return visit(path, false);
        }
        visit(path, true)?;
        for entry in self.entries(path)? {
            let inside = join(path, &entry.name);
            if entry.folder {
                self.walk(&inside, visit)?;
            } else if entry.file {
                visit(&inside, false)?;
            }
        }
        Ok(())
    }

    /// Copy a file, or a folder with what it has.
    pub fn copy(&self, from: &str, to: &str) -> io::Result<()> {
        let (source, target) = (relative(from)?, relative(to)?);
        if target.starts_with(&source) {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "a folder cannot be copied into itself"));
        }
        if self.dir.symlink_metadata(&target).is_ok() {
            return Err(io::ErrorKind::AlreadyExists.into());
        }
        self.walk(from, &mut |path, folder| {
            let rest = relative(path)?;
            let rest = rest.strip_prefix(&source).map_err(io::Error::other)?;
            let target = if rest.as_os_str().is_empty() { target.clone() } else { target.join(rest) };
            let target = target.to_string_lossy();
            if folder {
                return self.create_folder(&target);
            }
            let mut copy = self.create(&target)?;
            io::copy(&mut self.reader(path)?, &mut copy)?;
            copy.finish()
        })
    }

    pub fn is_file(&self, path: &str) -> bool {
        self.reader(path).is_ok()
    }

    /// Delete a file, a folder with everything in it, or a link itself.
    pub fn remove(&self, path: &str) -> io::Result<()> {
        let path = relative(path)?;
        if path.as_os_str().is_empty() {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "the folder of a server cannot be deleted"));
        }
        if self.dir.symlink_metadata(&path)?.is_dir() {
            self.dir.remove_dir_all(path)
        } else {
            self.dir.remove_file(path)
        }
    }

    pub fn rename(&self, from: &str, to: &str) -> io::Result<()> {
        let to = relative(to)?;
        if self.dir.symlink_metadata(&to).is_ok() {
            return Err(io::ErrorKind::AlreadyExists.into());
        }
        self.dir.rename(relative(from)?, &self.dir, to)
    }
}

#[derive(Clone, Debug)]
pub struct Entry {
    pub name: String,
    pub folder: bool,
    pub file: bool,
    pub size: u64,
    /// Seconds since 1970.
    pub modified: i64,
}

/// A path inside a folder.
pub fn join(folder: &str, name: &str) -> String {
    let folder = folder.trim_matches('/');
    if folder.is_empty() || folder == "." { name.to_owned() } else { format!("{folder}/{name}") }
}

pub struct Unfinished {
    dir: Dir,
    file: File,
    temporary: PathBuf,
    path: PathBuf,
    done: bool,
}

impl Write for Unfinished {
    fn write(&mut self, raw: &[u8]) -> io::Result<usize> {
        self.file.write(raw)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.file.flush()
    }
}

impl Unfinished {
    pub fn finish(mut self) -> io::Result<()> {
        self.file.sync_all()?;
        self.dir.rename(&self.temporary, &self.dir, &self.path)?;
        self.done = true;
        Ok(())
    }
}

impl Drop for Unfinished {
    fn drop(&mut self) {
        if !self.done {
            let _ = self.dir.remove_file(&self.temporary);
        }
    }
}

fn not_a_file() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, "it is not a regular file")
}

/// The web sends paths such as `/config/a.toml`, always from the server's folder.
fn relative(path: &str) -> io::Result<PathBuf> {
    let mut clean = PathBuf::new();
    for piece in Path::new(path).components() {
        match piece {
            Component::Normal(name) => clean.push(name),
            Component::RootDir | Component::CurDir => {}
            _ => return Err(io::Error::new(io::ErrorKind::InvalidInput, "that path is not allowed")),
        }
    }
    Ok(clean)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, os::unix::fs::symlink};

    fn server() -> (tempfile::TempDir, Rooted, PathBuf) {
        let base = tempfile::tempdir().unwrap();
        let (root, secret) = (base.path().join("server"), base.path().join("server-secret"));
        fs::create_dir_all(root.join("config")).unwrap();
        fs::create_dir(&secret).unwrap();
        fs::write(secret.join("key"), "secret").unwrap();
        fs::write(root.join("config/a.txt"), "a").unwrap();
        symlink(&secret, root.join("out")).unwrap();
        symlink(secret.join("key"), root.join("outfile")).unwrap();
        symlink("../server-secret/new", root.join("missing")).unwrap();
        symlink("config", root.join("in")).unwrap();
        rustix::fs::mkfifoat(rustix::fs::CWD, root.join("pipe"), rustix::fs::Mode::RUSR).unwrap();
        (base, Rooted::open(&root).unwrap(), secret)
    }

    #[test]
    fn reads_stay_inside() {
        let (_base, files, _) = server();
        for path in ["config/a.txt", "/config/a.txt", "in/a.txt", "./config/a.txt"] {
            assert_eq!(files.read(path, 10).unwrap(), b"a", "{path}");
        }
        for path in ["outfile", "out/key", "../server-secret/key", "missing", "pipe", "config", ""] {
            assert!(files.read(path, 10).is_err(), "{path}");
        }
        assert_eq!(files.read("config/a.txt", 0).unwrap_err().kind(), io::ErrorKind::FileTooLarge);
    }

    #[test]
    fn writes_stay_inside() {
        let (base, files, secret) = server();
        files.write("new/deep/b.txt", b"b").unwrap();
        assert_eq!(files.read("new/deep/b.txt", 10).unwrap(), b"b");
        assert!(files.write("out/key", b"x").is_err());
        assert!(files.write("../server-secret/key", b"x").is_err());
        assert!(files.write("config", b"x").is_err());
        // The link is replaced, and what it pointed to is left alone.
        files.write("outfile", b"mine").unwrap();
        files.write("missing", b"mine").unwrap();
        assert_eq!(files.read("outfile", 10).unwrap(), b"mine");
        assert_eq!(fs::read(secret.join("key")).unwrap(), b"secret");
        assert!(!secret.join("new").exists());
        let left = fs::read_dir(base.path().join("server")).unwrap().flatten();
        assert!(left.into_iter().all(|entry| !entry.file_name().to_string_lossy().ends_with("cubel-tmp")));
    }

    #[test]
    fn copies_folders_without_their_links() {
        let root = tempfile::tempdir().unwrap();
        fs::create_dir_all(root.path().join("a/b")).unwrap();
        fs::write(root.path().join("a/b/c.txt"), "hi").unwrap();
        symlink("/etc/passwd", root.path().join("a/link")).unwrap();
        let rooted = Rooted::open(root.path()).unwrap();
        rooted.copy("a", "/x/y").unwrap();
        assert_eq!(rooted.read("x/y/b/c.txt", 10).unwrap(), b"hi");
        assert_eq!(rooted.list("x/y").unwrap(), ["b"]);
        assert!(rooted.copy("a", "a/b/d").is_err() && rooted.copy("a", "x").is_err());
        assert!(rooted.copy("a/link", "passwd").is_err() && rooted.copy("a", "../out").is_err());
    }

    #[test]
    fn removing_and_renaming_act_on_the_link() {
        let (_base, files, secret) = server();
        files.rename("out", "moved").unwrap();
        files.remove("moved").unwrap();
        assert!(secret.join("key").exists());
        assert!(files.remove("in/../../server-secret").is_err());
        assert!(files.remove("").is_err() && files.remove("/").is_err());
        assert_eq!(files.rename("in", "config").unwrap_err().kind(), io::ErrorKind::AlreadyExists);
        files.remove("config").unwrap();
        assert!(files.read("config/a.txt", 10).is_err());
    }
}
