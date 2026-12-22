//! Identity of the fixed Lean import runtime. Frame the entire tree, then hash
//! every regular file as ordered, fixed-size SHA-256 leaves. No digest is read
//! from a manifest. The ordinary SDK still uses its original stream identity.
use super::platform::Hash;
use std::{fs::{self, File}, io, os::unix::fs::FileExt, path::Path, thread};

pub(super) const MARKER: &str = "fixed-header.chunked-v1";
const LIBRARY: &str = if cfg!(target_os = "macos") { ".dylib" } else { ".so" };
const INVENTORY_MARKER: &str = "fixed-header.inventory-v1";
pub(super) const DOMAIN: &str = "witchy.scalar.packed-imports.v1";
const CHUNK: usize = 4 * 1024 * 1024;
// CHUNK is part of the SDK identity. Stream each leaf through a smaller
// reusable buffer so twelve workers need only 6 MiB of read buffers.
const READ_SIZE: usize = 512 * 1024;
const MAX_WORKERS: usize = 12;

pub(super) fn identity(root: &Path) -> io::Result<String> {
    // This version of the fixed runtime has two directories and flat library
    // files. Refuse unrecognized entries instead of omitting them from the pin.
    let mut entries_to_hash = Vec::new();
    let mut chunks = Vec::new();
    // Packed runtimes can contain a gigabyte of data. Hash more leaves in
    // parallel on larger hosts while keeping read buffers bounded.
    let workers = thread::available_parallelism().map_or(4, |count| count.get()).min(MAX_WORKERS);
    let mut total = 0u64;
    for relative in ["", "lib", "lib/lean"] {
        let mut entries = fs::read_dir(root.join(relative))?.take(129).collect::<io::Result<Vec<_>>>()?;
        if entries.len() > 128 { return Err(io::Error::other("packed runtime entry limit")); }
        entries.sort_by_key(|e| e.file_name());
        for entry in entries {
            let path = entry.path();
            let name = entry.file_name().into_string().map_err(|_| io::Error::other("invalid runtime path"))?;
            let rel = path.strip_prefix(root).unwrap().to_str().ok_or_else(|| io::Error::other("invalid runtime path"))?;
            let rel = rel.to_owned();
            let kind = entry.file_type()?;
            if matches!(rel.as_str(), "lib" | "lib/lean") && kind.is_dir() {
                entries_to_hash.push((rel, None));
                continue;
            }
            let allowed = matches!(rel.as_str(), MARKER | INVENTORY_MARKER | "fixed-header.snap" | "fixed-header.modules")
                || (relative == "lib/lean" && name.ends_with(LIBRARY));
            if !allowed || !kind.is_file() { return Err(io::Error::other("unexpected packed runtime entry")); }
            let file = File::open(&path)?;
            let size = file.metadata()?.len();
            if rel == INVENTORY_MARKER && size != 0 { return Err(io::Error::other("invalid packed inventory marker")); }
            total = total.checked_add(size).ok_or_else(|| io::Error::other("packed runtime size overflow"))?;
            if size > 1 << 30 || total > 8 << 30 { return Err(io::Error::other("packed runtime size limit")); }
            let entry = entries_to_hash.len();
            let first = chunks.len();
            for index in 0..size.div_ceil(CHUNK as u64) {
                let offset = index * CHUNK as u64;
                chunks.push((entry, offset, (size-offset).min(CHUNK as u64) as usize));
            }
            entries_to_hash.push((rel, Some((file, size, first..chunks.len()))));
        }
    }
    let slots = chunks.len().min(workers);
    let leaves = thread::scope(|scope| -> io::Result<Vec<String>> {
        let mut tasks = Vec::new();
        for i in 0..slots {
            let work = &chunks[i * chunks.len()/slots..(i+1)*chunks.len()/slots];
            let entries = &entries_to_hash;
            tasks.push(thread::Builder::new().spawn_scoped(scope, move || {
                let mut buffer = vec![0; READ_SIZE];
                work.iter().map(|&(entry, offset, size)| {
                    let (file, _, _) = entries[entry].1.as_ref().expect("file for chunk");
                    let mut hash = Hash::new()?;
                    for start in (0..size).step_by(READ_SIZE) {
                        let data = &mut buffer[..(size - start).min(READ_SIZE)];
                        file.read_exact_at(data, offset + start as u64)?;
                        hash.update(data)?;
                    }
                    hash.finish()
                }).collect::<io::Result<Vec<_>>>()
            })?);
        }
        let mut leaves = Vec::with_capacity(chunks.len());
        for task in tasks {
            leaves.extend(task.join().map_err(|_| io::Error::other("packed identity worker failed"))??);
        }
        Ok(leaves)
    })?;
    let mut hash = Hash::new()?;
    hash.update(DOMAIN.as_bytes())?;
    for (rel, data) in entries_to_hash {
        hash.update(&(rel.len() as u64).to_le_bytes())?;
        hash.update(rel.as_bytes())?;
        if let Some((file, size, range)) = data {
            hash.update(b"F")?;
            hash.update(&size.to_le_bytes())?;
            for leaf in &leaves[range] { hash.update(leaf.as_bytes())?; }
            if file.metadata()?.len() != size { return Err(io::Error::other("packed runtime length changed")); }
        } else {
            hash.update(b"D")?;
        }
    }
    hash.finish()
}

#[cfg(all(test, any(target_os = "macos", target_os = "linux")))]
mod tests {
    use super::*;

    #[test]
    fn identity_binds_order_and_the_last_partial_chunk() {
        let root = std::env::temp_dir().join(format!("witchy-packed-identity-{}", std::process::id()));
        fs::create_dir(&root).unwrap();
        fs::create_dir_all(root.join("lib/lean")).unwrap();
        let path = root.join("fixed-header.modules");
        let mut data = vec![0; 2 * CHUNK + 13];
        data[READ_SIZE - 1] = 2;
        data[READ_SIZE] = 3;
        data[CHUNK - 1] = 4;
        data[CHUNK] = 1;
        fs::write(&path, &data).unwrap();

        let mut expected = Hash::new().unwrap();
        expected.update(DOMAIN.as_bytes()).unwrap();
        let name = "fixed-header.modules";
        expected.update(&(name.len() as u64).to_le_bytes()).unwrap();
        expected.update(name.as_bytes()).unwrap();
        expected.update(b"F").unwrap();
        expected.update(&(data.len() as u64).to_le_bytes()).unwrap();
        for chunk in data.chunks(CHUNK) {
            expected.update(super::super::bytes(chunk).unwrap().as_bytes()).unwrap();
        }
        for directory in ["lib", "lib/lean"] {
            expected.update(&(directory.len() as u64).to_le_bytes()).unwrap();
            expected.update(directory.as_bytes()).unwrap();
            expected.update(b"D").unwrap();
        }
        let expected = expected.finish().unwrap();
        assert_eq!(identity(&root).unwrap(), expected);
        let file = File::options().write(true).open(path).unwrap();
        file.write_all_at(b"x", data.len() as u64 - 1).unwrap();
        assert_ne!(identity(&root).unwrap(), expected);
        fs::remove_dir_all(root).unwrap();
    }
}
