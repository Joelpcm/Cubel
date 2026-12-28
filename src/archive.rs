//! Compressed files that come from outside or are made here.

use crate::rooted::{Rooted, join};
use anyhow::{Context, Result, bail, ensure};
use std::{
    io::{self, Read, Seek, Write},
    path::Path,
};
use zip::{ZipArchive, ZipWriter, write::SimpleFileOptions};

/// More than this is an attack, or a mistake.
const MOST_ENTRIES: usize = 500_000;
/// What must stay free in the disk, so that worlds can still be saved.
const RESERVE: u64 = 512 << 20;
const PIECE: usize = 64 << 10;

/// Fail if the disk would be left without room.
pub fn check_room(folder: &Path, wanted: u64) -> Result<()> {
    let space = rustix::fs::statvfs(folder)?;
    ensure!(space.f_bavail * space.f_frsize >= wanted.saturating_add(RESERVE), "there is not enough room in the disk");
    Ok(())
}

/// How to name what goes in an archive.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Names {
    /// From the folder where each path is, as who chooses some files expects.
    Short,
    /// From the folder of the server, to know where to put them back.
    Whole,
}

/// Compress some files and folders. Returns how many files. `progress` gets
/// the bytes of each piece, and can stop it.
pub fn pack(
    files: &Rooted,
    paths: &[String],
    names: Names,
    out: impl Write + Seek,
    progress: &mut dyn FnMut(u64) -> io::Result<()>,
) -> Result<usize> {
    let mut zip = ZipWriter::new(out);
    let options = SimpleFileOptions::default().large_file(true);
    let mut count = 0;
    let mut piece = vec![0; PIECE];
    for path in paths {
        let clean = path.trim_matches('/');
        let above = if names == Names::Short { clean.rfind('/').map_or(0, |at| at + 1) } else { 0 };
        files.walk(clean, &mut |inside, folder| {
            let name = inside.get(above..).unwrap_or(inside);
            if folder {
                return if name.is_empty() {
                    Ok(())
                } else {
                    zip.add_directory(name, options).map_err(io::Error::other)
                };
            }
            // The panel's own things, and what says that the world is in use.
            if names == Names::Whole && (name.starts_with(".cubel/") || name.ends_with("session.lock")) {
                return Ok(());
            }
            // The server may have deleted it, or it may be in use.
            let Ok(mut file) = files.reader(inside) else { return Ok(()) };
            zip.start_file(name, options).map_err(io::Error::other)?;
            loop {
                let read = file.read(&mut piece)?;
                if read == 0 {
                    break;
                }
                zip.write_all(&piece[..read])?;
                progress(read as u64)?;
            }
            count += 1;
            Ok(())
        })?;
    }
    zip.finish()?.flush()?;
    Ok(count)
}

pub fn is_archive(name: &str) -> bool {
    [".zip", ".mrpack", ".tar", ".tar.gz", ".tgz"].iter().any(|end| name.to_lowercase().ends_with(end))
}

/// Where unpacked files go, watching the room in the disk.
struct Target<'a> {
    files: &'a Rooted,
    home: &'a Path,
    folder: &'a str,
    since_check: u64,
    count: usize,
    progress: &'a dyn Fn(usize),
}

impl Target<'_> {
    fn write(&mut self, name: &str, mut source: impl Read) -> Result<()> {
        let mut file = self.files.create(&join(self.folder, name)).with_context(|| name.to_owned())?;
        let mut piece = vec![0; PIECE];
        loop {
            let read = source.read(&mut piece)?;
            if read == 0 {
                break;
            }
            // The sizes that an archive declares may be a lie.
            self.since_check += read as u64;
            if self.since_check > 64 << 20 {
                check_room(self.home, 0)?;
                self.since_check = 0;
            }
            file.write_all(&piece[..read])?;
        }
        file.finish()?;
        self.count += 1;
        ensure!(self.count <= MOST_ENTRIES, "it has too many files");
        (self.progress)(self.count);
        Ok(())
    }
}

/// Unpack an archive into a folder of a server. `home` is the whole one, to
/// know the room there is. Links are left out, and paths cannot leave.
pub fn unpack(
    name: &str,
    source: impl Read + Seek,
    files: &Rooted,
    home: &Path,
    folder: &str,
    progress: &dyn Fn(usize),
) -> Result<usize> {
    check_room(home, 0)?;
    let mut target = Target { files, home, folder, since_check: 0, count: 0, progress };
    let name = name.to_lowercase();
    if name.ends_with(".zip") || name.ends_with(".mrpack") {
        let mut zip = ZipArchive::new(source)?;
        ensure!(zip.len() <= MOST_ENTRIES, "it has too many files");
        for index in 0..zip.len() {
            let entry = zip.by_index(index)?;
            // Some programs of Windows write the folders with the other slash.
            let path = entry.name()?.replace('\\', "/");
            if path.ends_with('/') {
                files.create_folder(&join(folder, &path)).with_context(|| path)?;
            } else if !entry.is_symlink() {
                target.write(&path, entry)?;
            }
        }
    } else if name.ends_with(".tar") {
        untar(source, &mut target)?;
    } else if name.ends_with(".tar.gz") || name.ends_with(".tgz") {
        untar(flate2::read::MultiGzDecoder::new(source), &mut target)?;
    } else {
        bail!("only .zip, .tar and .tar.gz can be extracted");
    }
    Ok(target.count)
}

fn untar(source: impl Read, target: &mut Target) -> Result<()> {
    for entry in tar::Archive::new(source).entries()? {
        let entry = entry?;
        let path = entry.path()?.to_string_lossy().into_owned();
        if entry.header().entry_type().is_dir() {
            target.files.create_folder(&join(target.folder, &path)).with_context(|| path)?;
        } else if entry.header().entry_type().is_file() {
            target.write(&path, entry)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    fn zip(entries: &[(&str, &str)]) -> Cursor<Vec<u8>> {
        let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
        for (name, content) in entries {
            zip.start_file(*name, SimpleFileOptions::default()).unwrap();
            zip.write_all(content.as_bytes()).unwrap();
        }
        let mut out = zip.finish().unwrap();
        out.set_position(0);
        out
    }

    #[test]
    fn packs_and_unpacks_what_it_packed() {
        let root = tempfile::tempdir().unwrap();
        let files = Rooted::open(root.path()).unwrap();
        files.write("worlds/one/level.dat", b"level").unwrap();
        files.write("worlds/one/region/r.0.0.mca", b"region").unwrap();
        let mut out = Cursor::new(Vec::new());
        assert_eq!(pack(&files, &["/worlds/one".into()], Names::Short, &mut out, &mut |_| Ok(())).unwrap(), 2);
        out.set_position(0);
        assert_eq!(unpack("a.ZIP", out, &files, root.path(), "copy", &|_| {}).unwrap(), 2);
        assert_eq!(files.read("copy/one/region/r.0.0.mca", 10).unwrap(), b"region");
    }

    #[test]
    fn an_archive_cannot_write_outside() {
        let above = tempfile::tempdir().unwrap();
        let root = above.path().join("server");
        std::fs::create_dir(&root).unwrap();
        let files = Rooted::open(&root).unwrap();
        for name in ["../out.txt", "a/../../out.txt", "..\\out.txt"] {
            assert!(unpack("a.zip", zip(&[(name, "x")]), &files, &root, "", &|_| {}).is_err(), "{name}");
        }
        unpack("a.zip", zip(&[("/etc/x", "x"), ("a\\b", "y")]), &files, &root, "", &|_| {}).unwrap();
        assert!(files.is_file("etc/x") && files.is_file("a/b"));
        assert_eq!(std::fs::read_dir(above.path()).unwrap().count(), 1);

        // A link and then a file through it.
        let mut tar = tar::Builder::new(Vec::new());
        let mut link = tar::Header::new_gnu();
        link.set_entry_type(tar::EntryType::Symlink);
        link.set_size(0);
        tar.append_link(&mut link, "door", above.path()).unwrap();
        let mut file = tar::Header::new_gnu();
        file.set_size(1);
        file.set_mode(0o644);
        tar.append_data(&mut file, "door/out.txt", &b"x"[..]).unwrap();
        let tar = Cursor::new(tar.into_inner().unwrap());
        unpack("a.tar", tar, &files, &root, "", &|_| {}).unwrap();
        assert!(files.is_file("door/out.txt") && !above.path().join("out.txt").exists());
    }
}
