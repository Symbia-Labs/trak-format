//! `.trakz`: the same tree as a `.trak` package, as an uncompressed (stored)
//! zip, for sending as one file. Entries sit under `<name>.trak/`.

use std::fs::File;
use std::io::{BufReader, BufWriter};
use std::path::{Path, PathBuf};
use zip::write::SimpleFileOptions;

fn walk(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    let mut entries: Vec<_> = rd.flatten().map(|e| e.path()).collect();
    entries.sort();
    for p in entries {
        let name = p.file_name().and_then(|s| s.to_str()).unwrap_or("");
        // Scratch files and Finder litter don't travel.
        if name == ".tmp" || name == ".DS_Store" || name == ".recording" {
            continue;
        }
        if p.is_dir() {
            walk(&p, out);
        } else {
            out.push(p);
        }
    }
}

/// Write `package` to `dest` as a stored zip.
pub fn pack(package: &Path, dest: &Path) -> Result<u64, String> {
    let base = package.file_name().and_then(|s| s.to_str()).unwrap_or("Project.trak").to_string();
    let mut files = Vec::new();
    walk(package, &mut files);
    let f = File::create(dest).map_err(|e| format!("{}: {e}", dest.display()))?;
    let mut zw = zip::ZipWriter::new(BufWriter::new(f));
    let opts = SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored).large_file(true);
    for p in &files {
        let rel = p.strip_prefix(package).map_err(|e| e.to_string())?;
        let name = format!("{base}/{}", rel.to_string_lossy());
        zw.start_file(name, opts).map_err(|e| e.to_string())?;
        let mut r = BufReader::new(File::open(p).map_err(|e| format!("{}: {e}", p.display()))?);
        std::io::copy(&mut r, &mut zw).map_err(|e| e.to_string())?;
    }
    zw.finish().map_err(|e| e.to_string())?;
    Ok(std::fs::metadata(dest).map(|m| m.len()).unwrap_or(0))
}

/// Unpack a `.trakz` into `into` (a folder); returns the package folder.
pub fn unpack(src: &Path, into: &Path) -> Result<PathBuf, String> {
    let f = File::open(src).map_err(|e| format!("{}: {e}", src.display()))?;
    let mut z = zip::ZipArchive::new(BufReader::new(f)).map_err(|e| e.to_string())?;
    let mut top: Option<PathBuf> = None;
    for i in 0..z.len() {
        let mut entry = z.by_index(i).map_err(|e| e.to_string())?;
        // enclosed_name refuses absolute paths and `..`.
        let Some(rel) = entry.enclosed_name() else { return Err(format!("unsafe path in archive: {}", entry.name())) };
        let out = into.join(&rel);
        if top.is_none() {
            top = rel.components().next().map(|c| into.join(c.as_os_str()));
        }
        if entry.is_dir() {
            std::fs::create_dir_all(&out).map_err(|e| e.to_string())?;
            continue;
        }
        if let Some(d) = out.parent() {
            std::fs::create_dir_all(d).map_err(|e| e.to_string())?;
        }
        if out.exists() {
            return Err(format!("{} already exists", out.display()));
        }
        let mut w = File::create(&out).map_err(|e| format!("{}: {e}", out.display()))?;
        std::io::copy(&mut entry, &mut w).map_err(|e| e.to_string())?;
    }
    let top = top.ok_or("empty archive")?;
    if !top.join("trak.json").exists() {
        return Err("the archive holds no trak.json".into());
    }
    Ok(top)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip() {
        let base = std::env::temp_dir().join(format!("trakz-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let pkg = base.join("a/Song.trak");
        std::fs::create_dir_all(pkg.join("assets")).unwrap();
        std::fs::write(pkg.join("trak.json"), b"{}").unwrap();
        std::fs::write(pkg.join("assets/x.flac"), vec![7u8; 5000]).unwrap();
        let z = base.join("Song.trakz");
        pack(&pkg, &z).unwrap();
        let out = unpack(&z, &base.join("b")).unwrap();
        assert_eq!(std::fs::read(out.join("assets/x.flac")).unwrap(), vec![7u8; 5000]);
    }
}
