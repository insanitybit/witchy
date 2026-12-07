//! Host ABI for the fixed database operations in Coven's native recovery tools.

#[cfg(any(
    target_os = "macos",
    all(
        target_os = "linux",
        any(target_arch = "aarch64", target_arch = "x86_64")
    )
))]
mod native {
    use std::path::Path;
    use witchy_sqlite_scope::{
        copy_database, publish_directory, snapshot_database, verify_database,
    };

    pub fn run() {
        let arguments = std::env::args_os().skip(1).collect::<Vec<_>>();
        let outcome = match arguments.as_slice() {
            [mode, source, destination] if mode == "snapshot" => {
                snapshot_database(Path::new(source), Path::new(destination))
            }
            [mode, source, destination] if mode == "copy" => {
                copy_database(Path::new(source), Path::new(destination))
            }
            [mode, source, destination] if mode == "publish" => {
                publish_directory(Path::new(source), Path::new(destination))
            }
            [mode, source] if mode == "verify" => verify_database(Path::new(source)),
            _ => Err(
                "usage: witchy-staging-sqlite snapshot|copy|publish SOURCE DESTINATION | verify DATABASE",
            ),
        };
        if let Err(error) = outcome {
            eprintln!("coven staging: {error}");
            std::process::exit(2);
        }
    }
}

fn main() {
    #[cfg(any(
        target_os = "macos",
        all(
            target_os = "linux",
            any(target_arch = "aarch64", target_arch = "x86_64")
        )
    ))]
    native::run();
    #[cfg(not(any(
        target_os = "macos",
        all(
            target_os = "linux",
            any(target_arch = "aarch64", target_arch = "x86_64")
        )
    )))]
    {
        eprintln!("coven staging SQLite maintenance requires macOS or supported Linux");
        std::process::exit(2);
    }
}
