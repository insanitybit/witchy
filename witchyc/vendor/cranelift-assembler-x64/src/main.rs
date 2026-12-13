//! Print the path to the generated code.
fn main() {
    let paths: Vec<std::path::PathBuf> = include!(concat!(env!("OUT_DIR"), "/generated-files.rs"));
    let directory = std::path::Path::new(env!("OUT_DIR"));
    for path in paths {
        println!("{}", directory.join(path).display());
    }
}
