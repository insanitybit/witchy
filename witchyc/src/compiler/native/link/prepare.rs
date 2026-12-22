//! Ask the installed Apple linker to bind the plain runtime once. Use
//! separate atoms for instructions, read-only program data and zero-fill.
//! A compiler built without these optional images still links normally.
mod slots;
use std::{fs, io, path::Path, process::Command};

fn tool(path: &str) -> Command {
    let mut command = Command::new(path);
    for key in slots::OVERRIDES
        .iter()
        .copied()
        .chain(["SDKROOT", "LIBRARY_PATH"])
    {
        command.env_remove(key);
    }
    command
}

pub fn prepare(out: &Path, archive: &Path) -> io::Result<()> {
    let sdk = tool("/usr/bin/xcrun").arg("--show-sdk-path").output()?;
    if !sdk.status.success() {
        return Err(io::Error::other("no default Apple SDK"));
    }
    let sdk = std::str::from_utf8(&sdk.stdout)
        .map_err(io::Error::other)?
        .trim();
    if !Path::new(sdk).is_absolute() {
        return Err(io::Error::other("no default Apple SDK"));
    }
    fs::write(out.join("prelink-sdk"), sdk)?;
    fs::write(out.join("prelink-host"), slots::host(Path::new(sdk))?)?;

    let symbols = tool("/usr/bin/nm").arg("-gUj").arg(archive).output()?;
    if !symbols.status.success() {
        return Err(io::Error::other("cannot list runtime exports"));
    }
    let names = String::from_utf8(symbols.stdout).map_err(io::Error::other)?;
    let mut exports: Vec<_> = names
        .lines()
        .filter(|name| {
            // A virtual I/O adapter is linked on demand by the system
            // linker. Never root its code or storage in a general image.
            name.starts_with("_witchy_")
                && !name.starts_with("_witchy_test_io_")
                && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
        })
        .collect();
    exports.sort_unstable();
    exports.dedup();
    for (name, (code, data)) in [
        ("compact", slots::COMPACT),
        ("standard", slots::STANDARD),
        ("directory", slots::DIRECTORY),
    ] {
        let zero = slots::ZERO;
        // An object with C code never takes a prelinked image, so the flag the
        // runtime reads is always zero in one.
        let source = format!(
            ".text\n.p2align 4\n.globl _witchy_entry_status\n_witchy_entry_status:\n.space {code}\n\
             .const\n.p2align 4\n.globl _witchy_entry_grants\n_witchy_entry_grants:\n.quad 0\n\
             .globl _witchy_launch_plan\n_witchy_launch_plan:\n.space {}\n\
             .globl _witchy_foreign_code\n_witchy_foreign_code:\n.byte 0\n\
             .globl _witchy_application_storage\n.zerofill __DATA,__bss,_witchy_application_storage,{zero},4\n",
            data - 8
        );
        fs::write(out.join("application.s"), source)?;
        // Keep the large directory path table out of clients that never
        // need it. A missing export is always a reason to try a different
        // image or fall back to the system linker.
        let roots = exports.iter().filter(|s| {
            let op = &s["_witchy_".len()..];
            match name {
                "compact" => [
                    "allocate_",
                    "release_",
                    "grow_",
                    "copy_",
                    "fill_",
                    "print",
                    "read",
                    "output_",
                    "runtime_",
                    "thread_",
                    "worker_",
                    "task_active",
                ]
                .iter()
                .any(|p| op.starts_with(p)),
                "standard" => {
                    !slots::directory(s)
                        && !["dir_", "open_", "io_", "local_service"]
                            .iter()
                            .any(|p| op.starts_with(p))
                }
                _ => true,
            }
        });
        let result = tool("/usr/bin/clang")
            .current_dir(out)
            .args(["-arch", "arm64", "-Wl,-dead_strip"])
            .arg(archive)
            .arg("application.s")
            .arg("-Wl,-u,_witchy_application_storage")
            .args(roots.map(|s| format!("-Wl,-u,{s}")))
            .args(["-o", "image"])
            .output()?;
        if !result.status.success() {
            return Err(io::Error::other(
                String::from_utf8_lossy(&result.stderr).into_owned(),
            ));
        }
        fs::rename(out.join("image"), out.join(name))?;
    }
    Ok(())
}
