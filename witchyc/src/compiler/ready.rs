//! Trusted operator build record, not a signature or filesystem immutability proof.
use super::proof_digest as digest;
use crate::diagnostic::Diagnostic;
use std::{fs, io::Read, path::{Path, PathBuf}};
type Result<T> = std::result::Result<T, Diagnostic>;
fn error(message: &'static str) -> Diagnostic { Diagnostic::new("W0402", 0..0, message) }
const POLICY: &str = "selected_readonly_generation_no_concurrent_mutation";
#[derive(Clone)]
pub(super) struct Binding {
    pub fixed_header: bool,
    pub path: PathBuf,
    pub identity: String,
    pub helper: PathBuf,
    pub helper_id: String,
    pub root: PathBuf,
    pub sdk: String,
}
fn contents(path: &Path) -> Result<String> {
    if !path.is_absolute() || fs::canonicalize(path).ok().as_deref() != Some(path)
        || !fs::symlink_metadata(path).is_ok_and(|m| m.is_file()) {
        return Err(error("ready binding must be an absolute canonical operator path"));
    }
    let mut text = String::new();
    fs::File::open(path).and_then(|f| f.take(8193).read_to_string(&mut text))
        .map_err(|_| error("ready binding read refused"))?;
    if text.len() > 8192 { return Err(error("ready binding exceeds 8 KiB")); }
    Ok(text)
}
fn parse(text: &str) -> Result<([&str; 7], Option<&str>)> {
    let lines: Vec<_> = text.lines().collect();
    let packed = lines.first() == Some(&"witchy.ready-toolchain.v2");
    if !text.ends_with('\n') || !(packed && lines.len() == 9 ||
        lines.first() == Some(&"witchy.ready-toolchain.v1") && lines.len() == 8) {
        return Err(error("ready binding version/shape refused"));
    }
    let keys = ["helper=", "helper_sha256=", "sdk=", "sdk_sha256=", "helper_mode=", "source_sha256=", "trust_policy="];
    let mut values = [""; 7];
    for (i, key) in keys.iter().enumerate() {
        values[i] = lines[i + 1].strip_prefix(key).filter(|v| !v.is_empty() && !v.chars().any(char::is_control))
            .ok_or_else(|| error("ready binding field/order refused"))?;
    }
    if !Path::new(values[0]).is_absolute() || !Path::new(values[2]).is_absolute()
        || ![values[1], values[3], values[5]].into_iter().all(super::proof_wire2::hash)
        || values[4] != "body-interface-v2" || values[6] != POLICY {
        return Err(error("ready binding identity/mode/policy refused"));
    }
    let abi = if packed {
        let id = lines[8].strip_prefix(system::FIELD).unwrap_or("");
        let valid = if cfg!(target_os = "macos") {
            id.len() == 36 && id.bytes().enumerate().all(|(i, b)| if [8, 13, 18, 23].contains(&i) { b == b'-' } else { lower_hex(b) })
        } else {
            id.len() == 122 && id.split('-').count() == 3 && id.split('-').all(|part| part.len() == 40 && part.bytes().all(lower_hex))
        };
        if !valid { return Err(error("invalid fixed-header ABI")); }
        Some(id)
    } else { None };
    Ok((values, abi))
}
fn lower_hex(b: u8) -> bool { b.is_ascii_digit() || (b'a'..=b'f').contains(&b) }

// A serialized native closure also depends on the exact system libraries.
// `dl_iterate_phdr` only hands our own pointer back to us.
#[allow(improper_ctypes)]
#[path = "../../tools/proof-session/system.rs"]
mod system;
/// Whether this process runs with the libraries an image was made with. The helper checks again,
/// with every library it loads.
fn same_libraries(made: &str) -> bool {
    let mut text = [0; system::LONGEST];
    system::identity(&mut text).is_some_and(|end| system::same(made.as_bytes(), &text[..end]))
}

const VARIABLE: &str = "WITCHY_WASM_READY_BINDING";

/// The checker `WITCHY_WASM_READY_BINDING` names must be usable. Otherwise an SDK this process was
/// told to use is used as it is, and then the checker recorded at installation. That one was
/// right when it was recorded: a system update changes the libraries its packed imports point
/// into, and its directory can be cleaned up. Lean then checks each proof from the SDK itself,
/// which trusts less and takes longer.
fn select(named: Option<PathBuf>, sdk: bool, installed: impl FnOnce() -> Option<PathBuf>) -> Result<Option<Binding>> {
    if let Some(path) = named { return Binding::load(&path).map(Some); }
    if sdk { return Ok(None); }
    Ok(installed().and_then(|path| Binding::load(&path).map_err(|why| super::compiler_diagnostic!(
        "note: proofs are checked without the installed proof checker, which is slower: {}: {}", path.display(), why.message)).ok()))
}

/// The binding file `Binding::configured` would read, for a record of what a run depended on.
pub(super) fn path() -> Option<PathBuf> {
    match std::env::var_os(VARIABLE).filter(|path| !path.is_empty()) {
        Some(path) => Some(path.into()),
        None if super::lean_root::named().is_some() => None,
        None => super::lean_root::installed("ready-binding"),
    }
}

impl Binding {
    pub fn configured() -> Result<Option<Self>> {
        select(std::env::var_os(VARIABLE).map(PathBuf::from), super::lean_root::named().is_some(),
            || super::lean_root::installed("ready-binding"))
    }
    pub(super) fn load(path: &Path) -> Result<Self> {
        let text = contents(path)?;
        let (v, abi) = parse(&text)?;
        if abi.is_some_and(|made| !same_libraries(made)) {
            return Err(error("the system libraries changed; reinstall the fixed-header checker"));
        }
        let source = [include_bytes!("../../tools/proof-session-body/Resident.lean").as_slice(), b"\0",
            include_bytes!("../../tools/proof-session/native.rs").as_slice(), b"\0",
            include_bytes!("proof_audit.lean.in").as_slice(), b"\0",
            include_bytes!("../../tools/proof-session/system.rs").as_slice()].concat();
        // Existing installed v2 helpers have the same wire and admission checks.
        const SERIAL_V2: &str = "3a03a52e04eff6139819aa3a189794d47418ca7afec1e1320512c07136932ea8";
        const STARTUP_QUEUE_V2: &str = "674bb49b734b8efd17f3c7708ca8e83020defa51864175f93b4d38a17d90df22";
        const WAVE_QUEUE_V2: &str = "9c8f1a75c86f64320ae1082cb1c1924239cb784c5e48099bd9cbc7927e6e2973";
        const EIGHT_WORKER_V2: &str = "773f4ad05227eb26c93403cec146c5ccd7b5036a6a58b71855100ff94aec89e6";
        const REUSABLE_MODULES_V2: &str = "0e4fcde802bf4744d1cdf613e0d040f2e92a2703b1dde895eb7f79584c3e860e";
        const LOCAL_INVENTORY_QUEUE_V2: &str = "9f0d3379e246a7799793ac586998c544ff371fc5337724e877058f9773f369e0";
        const LOCAL_INVENTORY_EIGHT_WORKER_V2: &str = "01f4d40b730ea927f5b60ca6d9e443afd7a3398f46c24638ecca68a83d368f26";
        const QUEUE_EIGHT_WORKER_V2: &str = "75b35cf56f9f7c6a64cd68f5a0193c4735e5f8f5d58ca075d1383104f62d2c9b";
        const MACOS_ONLY_V2: &str = "8d0383338f327cf02ee9e1c64881664cb3ac1e67f92c8726fddda07f4d2f1768";
        let current = digest::bytes(&source).map_err(|_| error("ready helper source identity I/O"))? == v[5];
        if !current && !matches!(v[5], SERIAL_V2 | STARTUP_QUEUE_V2 | WAVE_QUEUE_V2 | EIGHT_WORKER_V2
            | REUSABLE_MODULES_V2 | LOCAL_INVENTORY_QUEUE_V2 | LOCAL_INVENTORY_EIGHT_WORKER_V2
            | QUEUE_EIGHT_WORKER_V2 | MACOS_ONLY_V2) {
            return Err(error("ready helper source differs from this compiler"));
        }
        Ok(Self { fixed_header: abi.is_some(), path: path.into(), identity: digest::bytes(text.as_bytes()).map_err(|_| error("ready binding identity I/O"))?,
            helper: v[0].into(), helper_id: v[1].into(), root: v[2].into(), sdk: v[3].into() })
    }
    pub fn validate(&self) -> Result<()> {
        let text = contents(&self.path)?;
        if digest::bytes(text.as_bytes()).map_err(|_| error("ready binding identity I/O"))? != self.identity
            || fs::canonicalize(&self.root).ok().as_ref() != Some(&self.root)
            || fs::canonicalize(&self.helper).ok().as_ref() != Some(&self.helper)
            || !fs::symlink_metadata(&self.helper).is_ok_and(|m| m.is_file())
            || !fs::metadata(&self.root).is_ok_and(|m| m.is_dir())
            || digest::file(&self.helper).map_err(|_| error("ready helper identity I/O"))? != self.helper_id {
            return Err(error("selected ready binding/root/helper changed; restart with a new generation"));
        }
        Ok(())
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::compiler::{proof_measure::Measurements, proof_session::Session};

    #[test]
    fn a_selected_binding_cannot_switch_generations_before_its_first_request() {
        let path = std::env::temp_dir().canonicalize().unwrap()
            .join(format!("witchy-selected-binding-{}", std::process::id()));
        let mut file = fs::File::create_new(&path).unwrap();
        struct Remove(PathBuf);
        impl Drop for Remove {
            fn drop(&mut self) { let _ = fs::remove_file(&self.0); }
        }
        let _remove = Remove(path.clone());
        let binding_text = format!(
            "witchy.ready-toolchain.v1\nhelper=/helper\nhelper_sha256={}\nsdk=/sdk\nsdk_sha256={}\nhelper_mode=body-interface-v2\nsource_sha256=3a03a52e04eff6139819aa3a189794d47418ca7afec1e1320512c07136932ea8\ntrust_policy={POLICY}\n",
            "1".repeat(64), "2".repeat(64),
        );
        std::io::Write::write_all(&mut file, binding_text.as_bytes()).unwrap();
        let selected = Binding::load(&path).unwrap();
        fs::write(&path, binding_text.replace("sdk=/sdk", "sdk=/another-sdk")).unwrap();
        let replaced = Binding::load(&path).unwrap();
        assert_ne!(selected.identity, replaced.identity);

        let mut session = Session::for_binding(selected).unwrap();
        let mut measurements = Measurements::default();
        let error = session.run("", "", "", &mut measurements).unwrap_err();
        assert_eq!(error.message, "selected ready binding/root/helper changed; restart with a new generation");
        assert_eq!(measurements.installation_snapshots, 0);
    }

    #[test]
    fn an_installed_checker_yields_to_what_is_named_and_to_the_sdk_when_stale() {
        let root = std::env::temp_dir().canonicalize().unwrap().join(format!("witchy-installed-binding-{}", std::process::id()));
        fs::create_dir(&root).unwrap();
        struct Remove(PathBuf);
        impl Drop for Remove { fn drop(&mut self) { let _ = fs::remove_dir_all(&self.0); } }
        let _remove = Remove(root.clone());
        let write = |name: &str, helper: &str| {
            let path = root.join(name);
            fs::write(&path, format!("witchy.ready-toolchain.v1\nhelper={helper}\nhelper_sha256={}\nsdk=/sdk\nsdk_sha256={}\nhelper_mode=body-interface-v2\nsource_sha256=3a03a52e04eff6139819aa3a189794d47418ca7afec1e1320512c07136932ea8\ntrust_policy={POLICY}\n",
                "1".repeat(64), "2".repeat(64))).unwrap();
            path
        };
        let (named, installed, missing) = (write("named", "/named"), write("installed", "/installed"), root.join("missing"));
        let helper = |found: Result<Option<Binding>>| found.unwrap().map(|binding| binding.helper);
        assert_eq!(helper(select(Some(named.clone()), true, || unreachable!())), Some("/named".into()));
        assert_eq!(helper(select(None, true, || unreachable!())), None);
        assert_eq!(helper(select(None, false, || Some(installed))), Some("/installed".into()));
        // Only a recorded checker may be passed over; one that was asked for is an error.
        assert_eq!(helper(select(None, false, || Some(missing.clone()))), None);
        assert!(select(Some(missing), false, || Some(named)).is_err());
        assert_eq!(helper(select(None, false, || None)), None);
    }

    #[test]
    fn binding_rejects_ambiguous_fields_and_wrong_policy() {
        let good = format!("witchy.ready-toolchain.v1\nhelper=/helper\nhelper_sha256={}\nsdk=/sdk\nsdk_sha256={}\nhelper_mode=body-interface-v2\nsource_sha256={}\ntrust_policy={POLICY}\n", "1".repeat(64), "2".repeat(64), "3".repeat(64));
        assert!(parse(&good).is_ok());
        for bad in [good.replace("sdk=/sdk", "sdk=relative"), good.replace(POLICY, "immutable"),
            good.replace("helper_mode=body-interface-v2", "helper_mode=anything"),
            format!("{good}sdk=/other\n"), good.trim_end().into(), good.replace("helper=/helper", "helper=/hel\rper")] {
            assert!(parse(&bad).is_err(), "{bad}");
        }
    }
}
