//! What is in a downloaded file: itself, and the files in it if it is a zip archive.

use std::io::{Cursor, Read};

use zip::ZipArchive;

/// Most that is unpacked from one archive, with the archives in it: more is taken for an attack, and the
/// rest is not read.
pub const MAX_UNPACKED: u64 = if cfg!(test) { 1 << 20 } else { 1 << 30 };
/// The archives in archives that are read.
const MAX_DEPTH: usize = 3;

/// Calls `file` with the name and the content of `bytes` and, if it is a zip archive, of every file in
/// it. Returns why some cannot be read.
pub fn contents(
    name: &str,
    bytes: &[u8],
    file: &mut impl FnMut(&str, &[u8]) -> Result<(), String>,
) -> Result<Vec<String>, String> {
    let mut reader = Contents {
        file,
        left: MAX_UNPACKED,
        full: false,
        unreadable: Vec::new(),
    };
    reader.read(name, bytes, 0)?;
    if reader.full {
        reader.unreadable.push(format!(
            "{name} unpacks to more than {} MiB; the rest of it was not read",
            MAX_UNPACKED >> 20
        ));
    }
    Ok(reader.unreadable)
}

/// Whether `bytes` is a zip archive with files.
pub fn is_zip(bytes: &[u8]) -> bool {
    bytes.starts_with(b"PK\x03\x04")
}

struct Contents<'a, F> {
    file: &'a mut F,
    left: u64,
    /// Whether there was more than `left`: nothing else is unpacked.
    full: bool,
    unreadable: Vec<String>,
}

impl<F: FnMut(&str, &[u8]) -> Result<(), String>> Contents<'_, F> {
    fn read(&mut self, name: &str, bytes: &[u8], depth: usize) -> Result<(), String> {
        (self.file)(name, bytes)?;
        if !is_zip(bytes) {
            return Ok(());
        }
        if depth == MAX_DEPTH {
            self.unreadable.push(format!(
                "{name} is in {MAX_DEPTH} archives, one in the other; it was not opened"
            ));
            return Ok(());
        }
        let mut archive = match ZipArchive::new(Cursor::new(bytes)) {
            Ok(archive) => archive,
            Err(e) => {
                self.unreadable.push(format!("{name}: {e}"));
                return Ok(());
            }
        };
        for index in 0..archive.len() {
            let mut entry = match archive.by_index(index) {
                Ok(entry) if entry.is_dir() => continue,
                Ok(entry) => entry,
                Err(e) => {
                    self.unreadable
                        .push(format!("file {} of {name}: {e}", index + 1));
                    continue;
                }
            };
            let inner = match entry.name() {
                Ok(inner) => inner.replace('\\', "/"),
                Err(_) => format!("file {}", index + 1),
            };
            // The size the archive gives may be wrong.
            let mut bytes = Vec::new();
            let read = entry.by_ref().take(self.left + 1).read_to_end(&mut bytes);
            let size = bytes.len() as u64;
            if size > self.left {
                self.full = true;
                return Ok(());
            }
            self.left -= size;
            match read {
                Ok(_) => self.read(&inner, &bytes, depth + 1)?,
                Err(e) => self.unreadable.push(format!("{inner} in {name}: {e}")),
            }
            if self.full {
                return Ok(());
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_util::zip;

    fn listed(name: &str, bytes: &[u8]) -> (Vec<(String, usize)>, Vec<String>) {
        let mut files = Vec::new();
        let unreadable = contents(name, bytes, &mut |name, bytes| {
            files.push((name.to_string(), bytes.len()));
            Ok(())
        })
        .unwrap();
        (files, unreadable)
    }

    #[test]
    fn test_contents() {
        assert_eq!(
            listed("a.lib", b"abc"),
            (vec![("a.lib".into(), 3)], Vec::new())
        );
        let inner = zip(&[("c.lib", b"12345")]);
        let outer = zip(&[("sub/b.lib", b"1234"), ("inner.zip", &inner)]);
        let (files, unreadable) = listed("a.zip", &outer);
        let files: Vec<(&str, usize)> = files.iter().map(|(n, size)| (n.as_str(), *size)).collect();
        assert_eq!(
            files,
            [
                ("a.zip", outer.len()),
                ("sub/b.lib", 4),
                ("inner.zip", inner.len()),
                ("c.lib", 5)
            ]
        );
        assert!(unreadable.is_empty());
    }

    /// An archive nested too deeply is not opened, which is told.
    #[test]
    fn test_depth() {
        let mut bytes = zip(&[("a.lib", b"1")]);
        for depth in (1..=MAX_DEPTH).rev() {
            bytes = zip(&[(&format!("{depth}.zip"), &bytes)]);
        }
        let (files, unreadable) = listed("0.zip", &bytes);
        let names: Vec<&str> = files.iter().map(|(name, _)| name.as_str()).collect();
        assert_eq!(names, ["0.zip", "1.zip", "2.zip", "3.zip"]);
        assert_eq!(
            unreadable,
            ["3.zip is in 3 archives, one in the other; it was not opened"]
        );
    }

    #[test]
    fn test_broken() {
        let mut bytes = zip(&[("a.lib", &[b'a'; 1000])]);
        bytes.truncate(bytes.len() - 30);
        let (files, unreadable) = listed("a.zip", &bytes);
        assert_eq!(files.len(), 1);
        assert_eq!(unreadable.len(), 1, "{unreadable:?}");
    }

    #[test]
    fn test_limit() {
        let most = vec![0; MAX_UNPACKED as usize];
        let (files, unreadable) = listed("a.zip", &zip(&[("a.lib", &most)]));
        assert_eq!((files.len(), unreadable.len()), (2, 0));

        // Nothing is read after the limit, which is one for all the archives in the archive.
        let expected = ["a.zip unpacks to more than 1 MiB; the rest of it was not read"];
        let more = zip(&[("a.lib", b"1"), ("b.lib", &most), ("c.lib", b"1")]);
        let (files, unreadable) = listed("a.zip", &more);
        let names = |files: Vec<(String, usize)>| files.into_iter().map(|(n, _)| n);
        assert!(names(files).eq(["a.zip", "a.lib"]));
        assert_eq!(unreadable, expected);

        let half = zip(&[("half.lib", &most[..most.len() / 2])]);
        let nested = zip(&[
            ("1.zip", &half),
            ("2.zip", &half),
            ("3.zip", &half),
            ("c.lib", b"1"),
        ]);
        let (files, unreadable) = listed("a.zip", &nested);
        assert!(names(files).eq(["a.zip", "1.zip", "half.lib", "2.zip"]));
        assert_eq!(unreadable, expected);
    }
}
