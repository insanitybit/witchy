//! A native launch manifest (docs/native-trusted-executables.md): the grant document of a
//! trusted native executable, checked against `main` when the executable is built and embedded
//! in it as a versioned, read-only plan. It is the same document `wasm-grants` reads, with a
//! `[launch]` version, declared launch arguments in `[flags]` and typed sources (`Source`).
//!
//! ```toml
//! [launch]
//! version = 1
//! [flags]
//! project = { type = "path", required = true }      # `--project PATH` or `--project=PATH`
//! [dirs]
//! project = { root = { from = "arg", name = "project" }, rights = ["Read"], policy = "data-only",
//!             within = { from = "home", path = "Projects" } }
//! ```
//!
//! The plan names each grant's kind, rights, policy and sources, and nothing else: no comment,
//! review text or document path reaches the executable. Every entry must be taken by a
//! parameter of `main` and every declared argument by one source; a grant the native runtime
//! cannot enforce, or a combination of grants it cannot keep apart, is refused here.
use super::{Document, Parameter, Source, Value, absolute_path, launch_version, listener, secret_use, source, SIGN_PREFIX, TLS_SIGN};
use std::collections::BTreeMap;

#[path = "../../../runtime/native/file_limits.rs"]
#[allow(dead_code)]
mod file_limits;

/// The wire format's version, the first line's second field.
pub(in crate::compiler) const PLAN_VERSION: u32 = 1;
const MAX_PLAN_BYTES: usize = 64 * 1024;
pub(in crate::compiler) const MAX_MANIFEST_BYTES: usize = 64 * 1024;

/// The checked plan: its wire form (embedded, NUL-free), and a review of each binding.
#[derive(Debug)]
pub(crate) struct LaunchPlan {
    pub wire: Vec<u8>,
    pub review: Vec<String>,
    pub requires_aws_lc: bool,
}

/// The runtime's development flags: a declared argument never has one of these names, so a
/// reader of `./tool --output x` never has to ask which parser read it.
const RESERVED: &[&str] = &[
    "output", "stream-output", "plain-output", "limit-name", "fuel", "fuel-per-accept", "unmetered", "allocator",
    "no-links", "secret", "secret-seal", "secret-slot", "secret-object", "grant", "write-file", "write-dir",
    "data-only", "dir-id", "dir-rights", "dir", "file",
    "env", "args", "arg", "rand", "clock", "input", "input-stdin", "deadline-ms", "output-bytes", "input-bytes",
    "input-id", "fs-entries", "fs-bytes", "net-bytes", "net", "listen", "exec", "exec-bytes", "exec-deadline-ms", "exec-processes", "help", "version",
];

#[derive(Clone, Copy, PartialEq, Debug)]
enum FlagType { Path, Fd, Object, Endpoint }
struct Flag { ty: FlagType, secret: bool, used_by: Option<String>, default: Option<(String, String, String)> }

/// What a source is asked for.
#[derive(Clone, Copy, PartialEq)]
enum Want {
    /// A directory or file to open: an absolute literal, a path argument, home, cwd, or an
    /// inherited descriptor.
    Path,
    /// The boundary an operator-chosen path must stay under: an absolute literal, home or cwd.
    Within,
    /// A secret's bytes: a descriptor (literal or from a secret `fd` argument) or, unless it is
    /// a signing seed, a variable.
    Secret { signer: bool },
}

fn field(text: &str) -> Result<String, String> {
    if text.is_empty() || text.chars().any(char::is_control) {
        return Err(format!("`{}` is empty or has a control character", text.escape_debug()));
    }
    Ok(text.to_owned())
}

pub(in crate::compiler) fn plan(document: &Document, parameters: &[Parameter], digest: &str) -> Result<LaunchPlan, Vec<String>> {
    let mut errors = Vec::new();
    let mut records: Vec<Vec<String>> = Vec::new();
    let mut review = vec![format!("manifest sha256 {digest}, launch plan version {PLAN_VERSION}")];
    for section in document.keys() {
        if !matches!(section.as_str(), "launch" | "flags" | "limits" | "dirs" | "files" | "net" | "listen" | "env" | "exec" | "secrets" | "clock" | "rand" | "input" | "args" | "user_caps" | "paths" | "local_service" | "stderr") {
            errors.push(format!("[{section}] is not a grant section"));
        }
    }
    match document.get("launch") {
        Some(launch) => if let Err(why) = launch_version(launch) { errors.push(why) },
        None => errors.push("a launch manifest starts with `[launch]` and `version = 1`".into()),
    }
    // Unstated, the runtime decides: macOS installs a profile for a program with C code or Exec.
    if let Some(Value::Bool(install)) = document.get("launch").and_then(|launch| launch.get("seatbelt")) {
        records.push(vec!["seatbelt".into(), if *install { "on" } else { "off" }.into()]);
        review.push(format!("on macOS, {} Seatbelt profile, whether or not the program has C code", if *install { "installs a" } else { "installs no" }));
    }
    // A program granted Exec is confined with the programs it starts, unless its manifest says not.
    if let Some(Value::Bool(false)) = document.get("launch").and_then(|launch| launch.get("sandbox")) {
        if !parameters.iter().any(|p| p.ty == "Exec") {
            errors.push("[launch].sandbox = false is for a program granted Exec, whose programs may need more than its own grants".into());
        }
        if matches!(document.get("launch").and_then(|launch| launch.get("seatbelt")), Some(Value::Bool(true))) {
            errors.push("[launch].seatbelt = true: `sandbox = false` installs no profile".into());
        }
        records.push(vec!["sandbox".into(), "off".into()]);
        review.push("NO OS SANDBOX: this program, any C code in it and every program it starts can do whatever the launching user can".into());
    }
    // Native path grants never follow a link; `links = false` says so and changes nothing.
    for (key, value) in document.get("paths").into_iter().flatten() {
        if !(key == "links" && *value == Value::Bool(false)) {
            errors.push(format!("[paths].{key}: a native launch never follows a link; the only entry is `links = false`"));
        }
    }
    let mut flags: BTreeMap<String, Flag> = BTreeMap::new();
    for (name, value) in document.get("flags").into_iter().flatten() {
        let mut wrong = |why: &str| errors.push(format!("[flags].{name}: {why}"));
        if name.len() > 32 || !name.starts_with(|c: char| c.is_ascii_lowercase()) || name.ends_with('-')
            || !name.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-') {
            wrong("an argument's name is 1 to 32 lowercase letters, digits and `-`, starting with a letter (it is written `--NAME`)");
            continue;
        }
        if RESERVED.contains(&name.as_str()) {
            wrong(&format!("`--{name}` is a development launch flag; a manifest-bound executable refuses those, so its own arguments use other names"));
            continue;
        }
        let Value::Table(table) = value else { wrong("an argument is `{ type = \"path\" }` or `{ type = \"fd\", secret = true }`"); continue };
        if let Some(other) = table.keys().find(|k| !matches!(k.as_str(), "type" | "required" | "secret" | "default")) {
            wrong(&format!("an argument has only `type`, `required`, `secret` and `default`, not `{other}`"));
            continue;
        }
        let ty = match table.get("type") {
            Some(Value::Text(t)) if t == "path" => FlagType::Path,
            Some(Value::Text(t)) if t == "fd" => FlagType::Fd,
            // `DEVICE:INODE` of a file a launcher read a secret from: it only restricts.
            Some(Value::Text(t)) if t == "object" => FlagType::Object,
            Some(Value::Text(t)) if t == "endpoint" => FlagType::Endpoint,
            _ => { wrong("an argument's `type` is \"path\", \"fd\", \"object\" or \"endpoint\""); continue }
        };
        // An optional argument names what it is when absent: a fixed path, home or cwd source,
        // so a missing argument never silently grants less or other than reviewed.
        let default = match (table.get("required"), table.get("default")) {
            (None | Some(Value::Bool(true)), None) => None,
            (Some(Value::Bool(false)), Some(value)) if ty == FlagType::Path => match source(value) {
                Ok(Source::Literal(path)) => match absolute_path(&path) { Ok(()) => Some(("literal".to_string(), path.clone(), path)), Err(why) => { wrong(&format!("default: {why}")); continue } },
                Ok(Source::Home(path)) => Some(("home".into(), if path.is_empty() { ".".into() } else { path.clone() }, format!("{} under the launching account's home", if path.is_empty() { "." } else { &path }))),
                Ok(Source::Cwd(path)) => Some(("cwd".into(), if path.is_empty() { ".".into() } else { path.clone() }, format!("{} under the startup directory", if path.is_empty() { "." } else { &path }))),
                Ok(_) => { wrong("a default is a fixed absolute path, or a home or cwd source"); continue }
                Err(why) => { wrong(&format!("default: {why}")); continue }
            },
            (Some(Value::Bool(false)), None) => { wrong("an optional argument states its `default` (a fixed path, home or cwd source): absent, it would otherwise grant nothing reviewable"); continue }
            (Some(Value::Bool(false)), Some(_)) => { wrong("only a path argument has a default; a descriptor is given or the launch is refused"); continue }
            (None | Some(Value::Bool(true)), Some(_)) => { wrong("a `default` belongs to an optional argument (`required = false`)"); continue }
            _ => { wrong("`required` is a Bool"); continue }
        };
        let secret = match table.get("secret") { None => false, Some(Value::Bool(b)) => *b, Some(_) => { wrong("`secret` is a Bool"); continue } };
        if secret && ty == FlagType::Path {
            wrong("a path argument is shown in diagnostics and process listings; a secret argument is a descriptor (`type = \"fd\"`)");
            continue;
        }
        if secret && ty == FlagType::Endpoint {
            wrong("a network endpoint cannot be secret");
            continue;
        }
        flags.insert(name.clone(), Flag { ty, secret, used_by: None, default });
    }
    for (name, flag) in &flags {
        let (kind, value) = flag.default.as_ref().map(|(k, v, _)| (k.clone(), v.clone())).unwrap_or(("-".into(), "-".into()));
        if value.is_empty() || value.chars().any(char::is_control) { errors.push(format!("[flags].{name}: its default cannot be carried")); continue; }
        records.push(vec!["flag".into(), name.clone(), match flag.ty { FlagType::Path => "path", FlagType::Fd => "fd", FlagType::Object => "object", FlagType::Endpoint => "endpoint" }.into(), if flag.secret { "1" } else { "0" }.into(), kind, value]);
    }

    // A source, encoded as its kind and value, with a review phrase.
    // `identity = { from = "arg", name = FLAG }` on a directory, read file or input: the object
    // opened must be the one a launcher checked, given as DEVICE:INODE (an `object` argument).
    let identity = |flags: &mut BTreeMap<String, Flag>, owner: &str, value: &Value| -> Result<Vec<String>, String> {
        let Ok(Source::Arg(flag_name)) = source(value) else { return Err("`identity` is `{ from = \"arg\", name = \"...\" }`, an argument of `type = \"object\"`".into()) };
        match flags.get_mut(&flag_name) {
            Some(flag) if flag.ty == FlagType::Object && flag.used_by.is_none() => flag.used_by = Some(owner.to_owned()),
            _ => return Err(format!("`identity` names --{flag_name}, which is not an unused argument of `type = \"object\"`")),
        }
        Ok(vec!["identity".into(), "arg".into(), flag_name])
    };
    let resolve = |flags: &mut BTreeMap<String, Flag>, owner: &str, value: &Value, want: Want| -> Result<(String, String, String), String> {
        let source = match (value, want) {
            // A secret's established spellings, `fd:N` and `env:NAME`.
            (Value::Text(text), Want::Secret { .. }) => match text.split_once(':') {
                Some(("fd", n)) if !n.starts_with(['0', '+']) && n.parse::<u32>().is_ok_and(|n| (3..=1023).contains(&n)) => Source::Fd(n.parse().unwrap()),
                Some(("env", name)) => source(&Value::Table(BTreeMap::from([("from".to_string(), Value::Text("env".into())), ("name".to_string(), Value::Text(name.into()))])))?,
                _ => return Err(format!("`{}` is not a source: `fd:N` (3 to 1023), `env:NAME` or a source table", text.escape_debug())),
            },
            _ => source(value)?,
        };
        Ok(match (source, want) {
            (Source::Literal(path), Want::Path | Want::Within) => { absolute_path(&path)?; let shown = path.clone(); ("literal".into(), field(&path)?, shown) }
            (Source::Literal(_), Want::Secret { .. }) => return Err("a secret's bytes are never written in a manifest: use a descriptor or a variable".into()),
            (Source::Arg(name), Want::Path | Want::Secret { .. }) => {
                let Some(flag) = flags.get_mut(&name) else { return Err(format!("`{{ from = \"arg\", name = \"{}\" }}` names no argument declared in [flags]", name.escape_debug())) };
                if let Some(other) = &flag.used_by { return Err(format!("--{name} is already {other}'s source: one argument reaches one grant")); }
                match (flag.ty, want) {
                    (FlagType::Path, Want::Path) => {}
                    (FlagType::Fd, Want::Path) if !flag.secret => {}
                    (FlagType::Fd, Want::Secret { .. }) if flag.secret => {}
                    (FlagType::Fd, Want::Secret { .. }) => return Err(format!("--{name} carries a secret's descriptor: declare it `secret = true`")),
                    (FlagType::Fd, _) => return Err(format!("--{name} is a secret argument and reaches only a secret")),
                    (FlagType::Path, _) => return Err(format!("--{name} is a path; a secret comes from a descriptor (`type = \"fd\"`)")),
                    (FlagType::Object, _) => return Err(format!("--{name} is an object identity; it is a secret's `object`")),
                    (FlagType::Endpoint, _) => return Err(format!("--{name} is a network endpoint; it is a Net grant's source")),
                }
                flag.used_by = Some(owner.to_owned());
                let shown = match flag.ty {
                    FlagType::Object | FlagType::Endpoint => unreachable!(),
                    FlagType::Path if flag.default.is_some() => format!("the path given as --{name} (unrestricted: any path the operator can open), or when absent {}", flag.default.as_ref().unwrap().2),
                    FlagType::Path => format!("the path given as --{name} (unrestricted: any path the operator can open)"),
                    FlagType::Fd => format!("the descriptor numbered by --{name}"),
                };
                ("arg".into(), name, shown)
            }
            (Source::Arg(_), Want::Within) => return Err("`within` is the binary author's boundary; an argument cannot choose it".into()),
            (Source::Home(path), Want::Path | Want::Within) => {
                let shown = if path.is_empty() { "the launching account's home (account database)".to_string() } else { format!("{path} under the launching account's home (account database)") };
                ("home".into(), if path.is_empty() { ".".into() } else { field(&path)? }, shown)
            }
            (Source::Cwd(path), Want::Path | Want::Within) => {
                let shown = if path.is_empty() { "the startup directory".to_string() } else { format!("{path} under the startup directory") };
                ("cwd".into(), if path.is_empty() { ".".into() } else { field(&path)? }, shown)
            }
            (Source::Fd(n), Want::Path | Want::Secret { .. }) => ("fd".into(), n.to_string(), format!("inherited descriptor {n}")),
            (Source::Fd(_), Want::Within) => return Err("`within` is an absolute path, home or cwd".into()),
            (Source::Env(name), Want::Secret { signer: false }) => ("env".into(), name.clone(), format!("the variable {name}, taken out of the environment at launch")),
            (Source::Env(_), Want::Secret { signer: true }) => return Err("a signing key comes from a descriptor, never a variable".into()),
            (Source::Home(_) | Source::Cwd(_), Want::Secret { .. }) => return Err("a secret comes from a descriptor or a variable, not a path".into()),
            (Source::Env(_), _) => return Err("a variable is not a path source in launch plan version 1".into()),
        })
    };

    let mut used: BTreeMap<(&str, &str), bool> = BTreeMap::new();
    for (section, entries) in document {
        if matches!(section.as_str(), "launch" | "flags" | "paths" | "limits") { continue; }
        for key in entries.keys() { used.insert((section.as_str(), key.as_str()), false); }
    }
    let mut kinds: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
    let mut env_names: Vec<String> = Vec::new();
    let mut secret_sources: Vec<(String, String, String)> = Vec::new();
    let mut store_names: Vec<String> = Vec::new();
    let mut locks_directory = false;
    for parameter in parameters {
        let (name, ty) = (parameter.name.as_str(), parameter.ty.as_str());
        kinds.entry(if parameter.grantable { "grantable" } else { ty }).or_default().push(name);
        if ty == "Console<Write>" { records.push(vec!["output".into()]); review.push(format!("{name}: Console<Write>, the executable's standard output")); continue; }
        if ty == "Allocator" { records.push(vec!["allocator".into()]); review.push(format!("{name}: Allocator, heap memory")); continue; }
        let section = if parameter.grantable { "user_caps" } else { match ty {
            "Dir" | "Dir<Read>" | "Dir<Write>" => "dirs", "File<Read>" | "File<Write>" => "files", "Net" => "net", "Listener" => "listen",
            "Env" => "env", "Secret<Seal>" | "Secret<Reveal>" | "Signer" | "TlsSigner" | "Mldsa87Signer" | "SecretStore" => "secrets", "Clock" => "clock", "Rand" => "rand",
            "Console<Read>" => "input", "Args" => "args",
            "Exec" => "exec",
            "LocalService" => "local_service",
            "Stderr" => "stderr",
            other => { errors.push(format!("{name}: {other} cannot be granted by a launch manifest")); continue }
        } };
        let Some(value) = document.get(section).and_then(|entries| entries.get(name)) else {
            errors.push(format!("{name}: main takes a {ty}, and the manifest grants none ([{section}].{name})"));
            continue;
        };
        used.insert((section, name), true);
        let mut wrong = |what: &str| errors.push(format!("[{section}].{name}: {what}"));
        match (section, value) {
            ("dirs", Value::Table(table)) => {
                if let Some(other) = table.keys().find(|k| !matches!(k.as_str(), "root" | "rights" | "policy" | "within" | "identity" | "lock-ms" | "lock-public-ms" | "read-aliases" | "owner-controlled-file")) { wrong(&format!("a directory has `root`, `rights`, `policy`, `within`, `identity`, `lock-ms`, `lock-public-ms`, `read-aliases` and `owner-controlled-file`, not `{other}`")); continue; }
                let public_lock = table.get("lock-public-ms");
                if public_lock.is_some() && table.contains_key("lock-ms") {
                    wrong("choose one of `lock-ms` and `lock-public-ms`");
                    continue;
                }
                let lock = match public_lock.or_else(|| table.get("lock-ms")) {
                    None => None,
                    Some(Value::Number(ms)) if *ms <= 30_000 && !locks_directory => Some(*ms),
                    Some(_) if locks_directory => { wrong("a launch can lock only one directory"); continue; }
                    Some(_) => { wrong("the directory lock's maximum wait is from 0 to 30000 milliseconds"); continue; }
                };
                let (rights, code): (&[&str], &str) = match ty { "Dir<Read>" => (&["Read"], "read"), "Dir<Write>" => (&["Write"], "write"), _ => (&["Read", "Write"], "all") };
                if let Some(stated) = table.get("rights") {
                    let said: Option<Vec<&str>> = match stated { Value::List(items) => items.iter().map(|i| if let Value::Text(t) = i { Some(t.as_str()) } else { None }).collect(), _ => None };
                    let mut said = said.unwrap_or_default();
                    said.sort();
                    if said != rights { wrong(&format!("main's {ty} has the rights {rights:?}, and the manifest states {said:?}")); continue; }
                }
                let policy = match table.get("policy") {
                    None => "any",
                    Some(Value::Text(p)) if p == "data-only" => "data-only",
                    Some(Value::Text(p)) if p == "user-paths" => "user-paths",
                    Some(_) => { wrong("`policy` is \"data-only\" (plain data names, no dot components, protected names kept from writes), \"user-paths\" (main opens the paths the user names) or absent"); continue }
                };
                if policy == "user-paths" {
                    // The root opens any path, as the user's shell resolves it: relative ones
                    // from the startup directory. So its root is that directory, and nothing
                    // else about it can be chosen.
                    let plain_cwd = matches!(table.get("root"), Some(Value::Table(t)) if t.len() == 1 && matches!(t.get("from"), Some(Value::Text(f)) if f == "cwd"));
                    if ty != "Dir<Read>" || !plain_cwd || table.keys().any(|k| !matches!(k.as_str(), "root" | "rights" | "policy")) {
                        wrong("`policy = \"user-paths\"` is for a `Dir<Read>` with `root = { from = \"cwd\" }`, and nothing else");
                        continue;
                    }
                }
                if public_lock.is_some() && code != "read" && policy != "data-only" {
                    wrong("a writable public lock requires `policy = \"data-only\"`");
                    continue;
                }
                let Some(root) = table.get("root") else { wrong("a directory states its `root`"); continue };
                let root = match resolve(&mut flags, name, root, Want::Path) { Ok(r) => r, Err(why) => { wrong(&why); continue } };
                let within = match table.get("within") {
                    None => None,
                    Some(_) if root.0 != "arg" || flags.get(&root.1).is_some_and(|f| f.ty != FlagType::Path) => { wrong("`within` restricts a path the operator chooses (`root = { from = \"arg\", ... }` of a path argument)"); continue }
                    Some(value) => match resolve(&mut flags, name, value, Want::Within) { Ok(w) => Some(w), Err(why) => { wrong(&format!("within: {why}")); continue } },
                };
                let shown_root = match &within { Some(w) if root.0 == "arg" => format!("the directory given as --{} (restricted to {})", root.1, w.2), _ => root.2.clone() };
                review.push(format!("{name}: {ty} at {shown_root}{}", match policy {
                    "data-only" => ", data-only names",
                    "user-paths" => ", and any path the user names, until main confines it",
                    _ => "",
                }));
                let (wk, wv) = within.map(|w| (w.0, w.1)).unwrap_or(("-".into(), "-".into()));
                let mut record = vec!["dir".into(), code.into(), policy.into(), root.0, root.1, wk, wv];
                if let Some(ms) = lock {
                    locks_directory = true;
                    record[0] = if public_lock.is_some() { "locked-public-dir" } else { "locked-dir" }.into();
                    record.push(ms.to_string());
                    let access = if public_lock.is_some() { "owner-writable" } else { "private" };
                    review.push(format!("{name}: exclusive lock on the {access} directory, waiting up to {ms} ms"));
                }
                records.push(record);
                if let Some(entry) = table.get("owner-controlled-file") {
                    let Value::Text(entry) = entry else {
                        wrong("`owner-controlled-file` names one plain file in a privately locked read directory");
                        continue;
                    };
                    if lock.is_none() || public_lock.is_some() || code != "read" || !file_limits::locked_link_name(entry.as_bytes()) {
                        wrong("`owner-controlled-file` names one plain file in a privately locked read directory");
                        continue;
                    }
                    review.push(format!("{name}: check existing {entry} has one link and only the owner can write it"));
                    records.push(vec!["locked-owner-file".into(), entry.clone()]);
                }
                if let Some(value) = table.get("identity") {
                    match identity(&mut flags, name, value) { Ok(record) => { review.push(format!("{name}: opened only if it is the object given as --{} (DEVICE:INODE)", record[2])); records.push(record) } Err(why) => wrong(&why) }
                }
                if let Some(value) = table.get("read-aliases") {
                    let Value::Table(aliases) = value else { wrong("`read-aliases` is a table"); continue; };
                    if code != "read" || aliases.is_empty() || aliases.len() > 2 {
                        wrong("`read-aliases` requires a read-only directory and one or two aliases");
                        continue;
                    }
                    for (alias, value) in aliases {
                        if alias.len() > 32 || !alias.starts_with(|c: char| c.is_ascii_lowercase())
                            || !alias.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
                        {
                            wrong("an alias is a plain name of at most 32 lowercase letters, digits or hyphens");
                            continue;
                        }
                        let Value::Table(alias_spec) = value else { wrong("an alias needs a root table"); continue; };
                        let Some(root) = alias_spec.get("root") else { wrong("an alias needs a root"); continue; };
                        if alias_spec.keys().any(|key| !matches!(key.as_str(), "root" | "lock-public-ms" | "identity")) {
                            wrong("an alias takes only `root`, `identity` and `lock-public-ms`");
                            continue;
                        }
                        let wait = match alias_spec.get("lock-public-ms") {
                            None => "-".into(),
                            Some(Value::Number(ms)) if *ms <= 30_000 && !locks_directory => {
                                locks_directory = true;
                                ms.to_string()
                            }
                            Some(_) => { wrong("an alias lock needs a unique directory lock with a maximum wait of 30000 ms"); continue; }
                        };
                        match resolve(&mut flags, &format!("{name}/{alias}"), root, Want::Path) {
                            Ok((kind, source, shown)) => {
                                review.push(format!("{name}/{alias}: read-only directory alias at {shown}"));
                                if wait != "-" {
                                    review.push(format!("{name}/{alias}: checked, locked public repository, waiting up to {wait} ms"));
                                }
                                records.push(vec!["read-alias".into(), alias.clone(), kind, source, wait]);
                                if let Some(value) = alias_spec.get("identity") {
                                    match identity(&mut flags, &format!("{name}/{alias}"), value) {
                                        Ok(record) => {
                                            review.push(format!("{name}/{alias}: opened only as --{} (DEVICE:INODE)", record[2]));
                                            records.push(record);
                                        }
                                        Err(why) => wrong(&why),
                                    }
                                }
                            }
                            Err(why) => wrong(&why),
                        }
                    }
                }
            }
            ("files", Value::Table(table)) if table.contains_key("link-in-locked-directory") => {
                if ty != "File<Read>" || table.len() != 1 {
                    wrong("a locked-directory link is a File<Read> with only `link-in-locked-directory`");
                    continue;
                }
                let Some(Value::Text(link)) = table.get("link-in-locked-directory") else {
                    wrong("`link-in-locked-directory` names one plain directory entry");
                    continue;
                };
                if !file_limits::locked_link_name(link.as_bytes()) {
                    wrong("`link-in-locked-directory` names one plain directory entry");
                    continue;
                }
                review.push(format!("{name}: File<Read>, bytes of link {link} in the locked directory (empty if absent)"));
                records.push(vec!["locked-link".into(), link.clone()]);
            }
            ("files", _) | ("input", _) => {
                // A file: a literal path, a source table, or `{ path = SOURCE, within = SOURCE }`.
                let stdin = matches!(value, Value::Table(t) if t.len() == 1 && t.get("stdin") == Some(&Value::Bool(true)));
                if section == "input" && stdin {
                    records.push(vec!["input".into(), "stdin".into(), "-".into(), "-".into(), "-".into()]);
                    review.push(format!("{name}: Console<Read>, from the executable's standard input"));
                    continue;
                }
                let writes = ty == "File<Write>";
                let mut mode = "replace";
                let mut sync = false;
                let (path, within) = match value {
                    // A source table (`from`) may itself have a `path` (home, cwd).
                    Value::Table(t) if t.contains_key("path") && !t.contains_key("from") => {
                        if let Some(other) = t.keys().find(|k| *k != "path" && *k != "within" && !(writes && matches!(k.as_str(), "mode" | "sync")) && !(!writes && *k == "identity")) { wrong(&format!("a file is `{{ path = SOURCE, within = SOURCE{} }}`, without `{other}`", if writes { ", mode = \"replace\" | \"create\" | \"replace-link\", sync = BOOL" } else { "" })); continue; }
                        match t.get("mode") {
                            None => {}
                            Some(Value::Text(m)) if matches!(m.as_str(), "replace" | "create" | "replace-link") => mode = m,
                            Some(_) => { wrong("a written file's `mode` is \"replace\", \"create\", or \"replace-link\""); continue }
                        }
                        match t.get("sync") {
                            None => {}
                            Some(Value::Bool(value)) => sync = *value,
                            Some(_) => { wrong("`sync` is a Bool"); continue }
                        }
                        (&t["path"], t.get("within"))
                    }
                    Value::Text(_) | Value::Table(_) => (value, None),
                    _ => { wrong(if section == "input" { "a Console<Read> is `{ stdin = true }`, a path or a source" } else { "a file is a path or a source" }); continue }
                };
                let path = match resolve(&mut flags, name, path, Want::Path) { Ok(p) => p, Err(why) => { wrong(&why); continue } };
                if writes && (path.0 == "fd" || (path.0 == "arg" && flags.get(&path.1).is_some_and(|f| f.ty == FlagType::Fd))) { wrong("a written file is named by a path, so it can be made or replaced in its directory"); continue; }
                let within = match within {
                    None => None,
                    Some(_) if path.0 != "arg" || flags.get(&path.1).is_some_and(|f| f.ty != FlagType::Path) => { wrong("`within` restricts a path the operator chooses (a path argument)"); continue }
                    Some(value) => match resolve(&mut flags, name, value, Want::Within) { Ok(w) => Some(w), Err(why) => { wrong(&format!("within: {why}")); continue } },
                };
                let shown = match &within { Some(w) => format!("the file given as --{} (restricted to {}, one link)", path.1, w.2), None => path.2.clone() };
                let (wk, wv) = within.map(|w| (w.0, w.1)).unwrap_or(("-".into(), "-".into()));
                if writes {
                    let behavior = match mode {
                        "create" => "made only if absent",
                        "replace-link" => {
                            if path.0 != "cwd" || !file_limits::locked_link_name(path.1.as_bytes()) {
                                wrong("`replace-link` requires a fixed, plain filename in the current directory");
                                continue;
                            }
                            sync = true;
                            "atomic relative symbolic link in an owner-only directory"
                        }
                        _ => "made or replaced whole when closed",
                    };
                    review.push(format!("{name}: {ty}, written to {shown} ({behavior})"));
                    if sync {
                        review.push(format!("{name}: sync the containing directory after publishing"));
                    }
                    let tag = if sync { "write-file-sync" } else { "write-file" };
                    records.push(vec![tag.into(), mode.into(), path.0, path.1, wk, wv]);
                } else {
                    review.push(format!("{name}: {ty}, read from {shown}"));
                    records.push(vec![if section == "input" { "input" } else { "file" }.into(), path.0, path.1, wk, wv]);
                    if let Value::Table(t) = value && let Some(bound) = t.get("identity").filter(|_| t.contains_key("path") && !t.contains_key("from")) {
                        match identity(&mut flags, name, bound) { Ok(record) => { review.push(format!("{name}: opened only if it is the object given as --{} (DEVICE:INODE)", record[2])); records.push(record) } Err(why) => wrong(&why) }
                    }
                }
            }
            ("stderr", Value::Bool(true)) => {
                records.push(vec!["stderr".into()]);
                review.push(format!("{name}: Stderr, the executable's standard error"));
            }
            ("stderr", _) => wrong("Stderr is granted by `true`"),
            ("clock" | "rand", Value::Bool(true)) => { records.push(vec![section.into()]); review.push(format!("{name}: {ty}")); }
            ("env", Value::List(items)) if !items.is_empty() && items.iter().all(|i| matches!(i, Value::Text(t) if super::plain_variable(t))) => {
                let names: Vec<String> = items.iter().map(|i| if let Value::Text(t) = i { t.clone() } else { unreachable!() }).collect();
                if (1..names.len()).any(|i| names[..i].contains(&names[i])) { wrong("a variable is listed once"); continue; }
                for variable in &names { records.push(vec!["env".into(), variable.clone()]); env_names.push(variable.clone()); }
                review.push(format!("{name}: Env, reading only {}", names.join(", ")));
            }
            ("env", _) => wrong("an Env is a list of variable names (`[\"LANG\"]`)"),
            ("args", _) => {
                let admission = match value {
                    Value::Bool(true) => Some(((16, 4096), false)),
                    Value::Table(table) if !table.is_empty() && table.keys().all(|k| matches!(k.as_str(), "count" | "max-bytes" | "command-line")) => {
                        let number = |key: &str, default: u64, most: u64| match table.get(key) { None => Some(default), Some(Value::Number(n)) if (0..=most).contains(n) => Some(*n), _ => None };
                        let command_line = match table.get("command-line") {
                            None => Some(false),
                            Some(Value::Bool(value)) => Some(*value),
                            _ => None,
                        };
                        number("count", 16, 65_536).zip(number("max-bytes", 4096, 1 << 20)).zip(command_line)
                    }
                    _ => None,
                };
                let Some(((count, bytes), command_line)) = admission else {
                    wrong("an Args is `true` or a table with `count` (0 to 65536), `max-bytes` (0 to 1048576) and the boolean `command-line`");
                    continue;
                };
                if command_line && !flags.is_empty() {
                    wrong("`command-line = true` cannot be combined with declared launch flags");
                    continue;
                }
                let (record, words) = if command_line {
                    ("cli-args", "every word after the executable name")
                } else {
                    ("args", "the words after `--`")
                };
                records.push(vec![record.into(), count.to_string(), bytes.to_string()]);
                review.push(format!("{name}: Args, at most {count} words and {bytes} bytes, {words}"));
            }
            ("net", Value::List(items)) if !items.is_empty() && items.len() <= 16 && items.iter().all(|i| matches!(i, Value::Text(t) if !t.contains(',') && !t.chars().any(char::is_control) && t.rsplit_once(':').is_some_and(|(h, p)| !h.is_empty() && p.parse::<u16>().is_ok()))) => {
                let endpoints: Vec<String> = items.iter().map(|i| if let Value::Text(t) = i { t.clone() } else { unreachable!() }).collect();
                for endpoint in &endpoints { records.push(vec!["net".into(), endpoint.clone()]); }
                review.push(format!("{name}: Net, dialing only {}", endpoints.join(", ")));
            }
            ("net", Value::Table(_)) => {
                let Ok(Source::Arg(argument)) = source(value) else {
                    wrong("an argument-sourced Net is `{ from = \"arg\", name = \"...\" }`");
                    continue;
                };
                let Some(flag) = flags.get_mut(&argument)
                    .filter(|flag| flag.ty == FlagType::Endpoint && flag.used_by.is_none())
                else {
                    wrong(&format!("--{argument} must be an unused argument of `type = \"endpoint\"`"));
                    continue;
                };
                flag.used_by = Some(name.to_owned());
                records.push(vec!["net-arg".into(), argument.clone()]);
                review.push(format!("{name}: Net, dialing only the single endpoint given as --{argument}"));
            }
            ("local_service", Value::Text(endpoint)) => {
                let Some(fd) = endpoint.strip_prefix("fd:").and_then(|n| n.parse::<u32>().ok())
                    .filter(|fd| (3..=1023).contains(fd) && *endpoint == format!("fd:{fd}")) else {
                    wrong("a LocalService requires a connected Unix stream `fd:N` (3 to 1023)");
                    continue;
                };
                let reply = match document.get("limits").and_then(|limits| limits.get("local-service-reply-bytes")) {
                    Some(Value::Number(n)) if (1..=20 * 1024 * 1024).contains(n) => *n,
                    None => 16_384,
                    _ => { wrong("local-service-reply-bytes must be between 1 and 20971520"); continue; }
                };
                records.push(vec!["local-service".into(), "fd".into(), fd.to_string(), reply.to_string()]);
                review.push(format!("{name}: LocalService, one request per connection to inherited Unix stream fd:{fd}, at most {reply} reply bytes"));
            }
            // A listener whose address is an argument of the executable.
            ("listen", Value::Table(table)) => {
                let mut address = table.clone();
                let ready_stdout = match address.remove("ready-stdout") {
                    None => false,
                    Some(Value::Bool(true)) if !parameters.iter().any(|p| p.ty == "Console<Write>") => true,
                    _ => { wrong("`ready-stdout = true` requires a main without Console<Write>"); continue }
                };
                let Ok(Source::Arg(argument)) = source(&Value::Table(address)) else {
                    wrong("an argument-sourced listener is `{ from = \"arg\", name = \"...\" }`");
                    continue;
                };
                let Some(flag) = flags.get_mut(&argument)
                    .filter(|flag| flag.ty == FlagType::Endpoint && flag.used_by.is_none())
                else {
                    wrong(&format!("--{argument} must be an unused argument of `type = \"endpoint\"`"));
                    continue;
                };
                flag.used_by = Some(name.to_owned());
                let record = if ready_stdout { "listen-loopback-ready-arg" } else { "listen-loopback-arg" };
                records.push(vec![record.into(), argument.clone()]);
                review.push(format!("{name}: {ty}, listening only on 127.0.0.1 or [::1], at the address given as --{argument}"));
                if ready_stdout { review.push("the launcher writes READY and a newline to standard output when the address is bound".into()); }
            }
            ("listen", Value::Text(address)) => match listener(address) {
                Some((flag, shown)) => { records.push(vec!["listen".into(), flag]); review.push(format!("{name}: Listener on {shown}")); }
                None => wrong("a listener is `\"HOST:PORT\"`, an IPv6 address in brackets (`\"[::1]:8080\"`)"),
            },
            ("secrets", Value::Table(table)) if ty == "SecretStore" => {
                let mut granted = Vec::new();
                for (secret, how) in table {
                    if !super::plain_variable(secret) { wrong(&format!("`{}` is not a variable name", secret.escape_debug())); continue; }
                    match how {
                        Value::Text(t) if t == "reveal" || t == "seal" => {
                            records.push(vec!["store".into(), secret.clone(), t.clone()]);
                            store_names.push(secret.clone());
                            granted.push(format!("{secret} ({})", if t == "reveal" { "read and sign" } else { "sign only" }));
                        }
                        _ => wrong(&format!("the secret {secret} is granted as \"reveal\" or \"seal\"")),
                    }
                }
                review.push(format!("{name}: SecretStore, {}; values from the launching environment's variables of those names, taken out at launch", granted.join(", ")));
            }
            ("secrets", Value::Table(table)) => {
                if let Some(other) = table.keys().find(|k| !matches!(k.as_str(), "use" | "from" | "object" | "identity" | "private_seed" | "private_tls_key")) {
                    wrong(&format!("a fixed secret in a launch manifest has `use` and `from`, not `{other}`{}", if other == "also_from" { " (a plan names one source)" } else { "" }));
                    continue;
                }
                let use_ = match secret_use(ty, table) { Ok(u) => u, Err(why) => { wrong(&why); continue } };
                let Some(from) = table.get("from") else { wrong("a fixed secret states where it comes from (`from`)"); continue };
                let private_seed = match table.get("private_seed") {
                    None => false,
                    Some(Value::Bool(true)) if ty == "Mldsa87Signer" => true,
                    _ => { wrong("`private_seed = true` is for an Mldsa87Signer"); continue }
                };
                let private_tls_key = match table.get("private_tls_key") {
                    None => false,
                    Some(Value::Bool(true)) if ty == "TlsSigner" => true,
                    _ => { wrong("`private_tls_key = true` is for a TlsSigner"); continue }
                };
                let key_identity = match table.get("identity") {
                    None => None,
                    Some(value) if private_tls_key => match identity(&mut flags, name, value) {
                        Ok(mut record) => record.pop(),
                        Err(reason) => { wrong(&reason); continue }
                    },
                    Some(_) => { wrong("a secret's `identity` requires `private_tls_key = true`"); continue }
                };
                let want = if private_seed || private_tls_key { Want::Path } else {
                    Want::Secret { signer: matches!(ty, "Signer" | "TlsSigner" | "Mldsa87Signer") }
                };
                let from = match resolve(&mut flags, name, from, want) { Ok(f) => f, Err(why) => { wrong(&why); continue } };
                let what = if use_ == TLS_SIGN { "signs TLS 1.3 server CertificateVerify transcripts".to_owned() }
                else if use_ == super::TUF_TARGETS_SIGN { "signs TUF targets (ML-DSA-87, TAP 21)".to_owned() }
                else if let Some(domain) = use_.strip_prefix(super::APPLICATION_SIGN) {
                    format!("signs the `{}` domain (ML-DSA-87)", domain.replace("%20", " "))
                }
                else if use_ == "seal" { "signs with the secret".to_string() } else if let Some(role) = use_.strip_prefix(SIGN_PREFIX) {
                    format!("signs `witchy/v2/{role}` objects (ML-DSA-65, witchy-2) with the key")
                } else { "reads the bytes of the secret".to_string() };
                // The file a launcher read this secret from, when it passes the bytes on a pipe:
                // no other grant may reach that file during the run.
                if let Some(object) = table.get("object") {
                    let Ok(Source::Arg(flag_name)) = source(object) else { wrong("`object` is `{ from = \"arg\", name = \"...\" }`, an argument of `type = \"object\"`"); continue };
                    match flags.get_mut(&flag_name) {
                        Some(flag) if flag.ty == FlagType::Object && flag.used_by.is_none() => flag.used_by = Some(name.to_owned()),
                        _ => { wrong(&format!("`object` names --{flag_name}, which is not an unused argument of `type = \"object\"`")); continue }
                    }
                    records.push(vec!["object".into(), "arg".into(), flag_name.clone()]);
                    review.push(format!("{name}: the file given as --{flag_name} (DEVICE:INODE) is refused to every other grant"));
                }
                let (record, source_check) = if private_seed {
                    ("private-seed", " (a private 32-byte seed file owned by the launching user)")
                } else if private_tls_key {
                    ("private-tls-key", " (a private PKCS#8 key file owned by the launching user)")
                } else {
                    ("secret", "")
                };
                review.push(format!("{name}: {ty}, {what} from {}{source_check}", from.2));
                secret_sources.push((name.to_owned(), from.0.clone(), from.1.clone()));
                let mut binding = vec![record.into(), name.to_owned(), use_, from.0, from.1];
                if let Some(key_identity) = key_identity {
                    binding[0] = "private-tls-key-id".into();
                    review.push(format!("{name}: opened only if the key is the object given as --{key_identity} (DEVICE:INODE)"));
                    binding.push(key_identity);
                }
                records.push(binding);
            }
            // Exec is the authority to run anything as the user. The entry says only where a
            // program given by a plain name is: beside this executable, or in a directory.
            ("exec", value) => {
                let (record, place) = match value {
                    Value::Bool(true) => (vec!["exec".into(), "self".into(), "-".into()], "beside this executable".to_string()),
                    Value::Table(table) if table.len() == 1 && table.contains_key("dir") => match resolve(&mut flags, name, &table["dir"], Want::Path) {
                        Ok(dir) => (vec!["exec".into(), dir.0, dir.1], format!("in {}", dir.2)),
                        Err(why) => { wrong(&why); continue }
                    },
                    _ => { wrong("an Exec is `true`, or `{ dir = SOURCE }` to find a program given by a plain name somewhere other than beside this executable"); continue }
                };
                let authority = if matches!(document.get("launch").and_then(|launch| launch.get("sandbox")), Some(Value::Bool(false))) {
                    super::EXEC_AUTHORITY
                } else {
                    "which runs the system's programs and those in its directory, each inside this program's sandbox"
                };
                review.push(format!("{name}: Exec, {authority}; a plain name is a program {place}"));
                records.push(record);
            }
            ("user_caps", Value::Table(table)) => {
                if table.get("type") != Some(&Value::Text(ty.to_string())) { wrong(&format!("main takes a {ty}: the entry says `type = \"{ty}\"`")); continue; }
                let mut fields = Vec::new();
                for (field, value) in table.iter().filter(|(k, _)| *k != "type") {
                    let shown = match value { Value::Number(n) => n.to_string(), Value::Bool(b) => b.to_string(), _ => { wrong(&format!("{field} is a number or a Bool")); continue } };
                    records.push(vec!["grant".into(), format!("{ty}.{field}={shown}")]);
                    fields.push(format!("{field} = {shown}"));
                }
                review.push(format!("{name}: {ty} (user capability), {}", fields.join(", ")));
            }
            _ => wrong(&format!("this is not how [{section}] grants a {ty}")),
        }
    }
    // A native program runs without launch limits, as any other program does.
    // The one entry here is the LocalService protocol's reply size.
    let takes = |kinds_: &[&str]| kinds_.iter().any(|k| kinds.contains_key(k));
    for (key, _) in document.get("limits").into_iter().flatten() {
        if key == "local-service-reply-bytes" {
            if !takes(&["LocalService"]) { errors.push(format!("[limits].{key} requires a LocalService")); }
            continue;
        }
        errors.push(format!("[limits].{key}: native launches have no limits; use the operating system's (ulimit, cgroups, a container)"));
    }
    // One exchange for each connection the program accepts.
    if kinds.contains_key("LocalService") && !kinds.contains_key("Listener") {
        errors.push("a LocalService requires a Listener entry".into());
    }
    // The native runtime binds one grant of each of these kinds, so two parameters of one kind
    // would share one resource.
    for (kind, names) in &kinds {
        if names.len() > 1 && !matches!(*kind, "Secret<Seal>" | "Secret<Reveal>" | "Signer" | "TlsSigner" | "Mldsa87Signer" | "grantable" | "Console<Write>" | "Allocator") {
            errors.push(format!("main takes {} parameters of type {kind} ({}); a native launch binds one", names.len(), names.join(", ")));
        }
    }
    let dirs: Vec<&str> = ["Dir", "Dir<Read>", "Dir<Write>"].into_iter().filter(|k| kinds.contains_key(k)).collect();
    if dirs.len() > 1 && dirs != ["Dir<Read>", "Dir<Write>"] {
        errors.push(format!("main takes a {}; a native launch combines only one Dir<Read> with one Dir<Write>", dirs.join(" and a ")));
    }
    if dirs.len() > 1 && records.iter().any(|r| r[0] == "dir" && r[2] == "data-only") {
        errors.push("a data-only directory is the executable's one directory grant".into());
    }
    if dirs.len() > 1 && records.iter().any(|r| r[0] == "dir" && r[2] == "user-paths") {
        errors.push("a user-paths directory is the executable's one directory grant".into());
    }
    if !records.iter().any(|r| r[0] == "locked-dir") && records.iter().any(|r| r[0] == "locked-link") {
        errors.push("link-in-locked-directory requires a directory with lock-ms".into());
    }
    // A read file and an input are single objects opened at launch and compared with the
    // secrets' sources there; a directory reaches objects later, by name.
    // Every open through a directory, to read or to append, is compared with the secrets'
    // objects on the opened descriptor before a byte moves; a replace, a create and a rename
    // write only new files and move names. So writable directories and written files are
    // allowed beside secrets (docs/native-trusted-executables.md, "Secrets").
    if kinds.contains_key("TlsSigner") && kinds.keys().any(|k| matches!(*k, "Dir" | "Dir<Write>" | "File<Write>")) {
        errors.push("TLS signers require a launch without writable file and directory grants".into());
    }
    // One source, one route.
    for (i, (slot, kind, value)) in secret_sources.iter().enumerate() {
        if let Some((other, _, _)) = secret_sources[..i].iter().find(|(_, k, v)| k == kind && v == value) {
            errors.push(format!("[secrets].{slot}: its source is also [secrets].{other}'s: one source reaches one slot"));
        }
        if kind == "env" && env_names.contains(value) { errors.push(format!("[secrets].{slot}: env:{value} is also granted through [env]: a secret's variable is not ordinary environment")); }
        if kind == "env" && store_names.contains(value) { errors.push(format!("[secrets].{slot}: env:{value} is also a SecretStore's secret {value}: one source reaches one slot")); }
    }
    for name in &store_names {
        if env_names.contains(name) { errors.push(format!("the SecretStore's secret {name} is also granted through [env]")); }
    }
    for (name, flag) in &flags {
        if flag.used_by.is_none() { errors.push(format!("[flags].{name}: --{name} is declared and no grant takes it")); }
    }
    for ((section, key), taken) in &used {
        if !taken { errors.push(format!("[{section}].{key} is granted, and main takes no parameter `{key}` of that kind: a launch plan grants nothing extra")); }
    }
    // The runtime reader's bounds, so a plan built is a plan it reads.
    if flags.len() > 32 { errors.push(format!("{} declared arguments; a launch plan has at most 32", flags.len())); }
    if records.len() > 512 { errors.push(format!("{} launch plan records; a launch plan has at most 512", records.len())); }
    if !errors.is_empty() { return Err(errors); }
    let requires_aws_lc = records.iter().any(|record| matches!(record[0].as_str(), "secret" | "private-seed" | "private-tls-key" | "private-tls-key-id" | "store" | "object"));
    let mut wire = format!("witchy-launch-plan\t{PLAN_VERSION}\t{digest}\n");
    for record in &records {
        for value in record {
            if value.is_empty() || value.contains(['\t', '\n', '\0']) || value.chars().any(char::is_control) {
                return Err(vec![format!("`{}` cannot be carried in a launch plan", value.escape_debug())]);
            }
        }
        wire.push_str(&record.join("\t"));
        wire.push('\n');
    }
    wire.push_str("end\n");
    if wire.len() > MAX_PLAN_BYTES { return Err(vec![format!("the launch plan is {} bytes, past its {MAX_PLAN_BYTES}-byte limit", wire.len())]); }
    Ok(LaunchPlan { wire: wire.into_bytes(), review, requires_aws_lc })
}

#[cfg(test)]
mod tests {
    use super::super::{parse, Parameter};
    use super::plan;
    fn parameter(name: &str, ty: &str) -> Parameter { Parameter { name: name.into(), ty: ty.into(), grantable: false } }
    const DIGEST: &str = "00";
    fn planned(text: &str, parameters: &[Parameter]) -> Result<String, String> {
        plan(&parse(text).map_err(|e| e.to_string())?, parameters, DIGEST)
            .map(|p| String::from_utf8(p.wire).unwrap()).map_err(|e| e.join("\n"))
    }

    #[test]
    fn a_manifest_can_choose_the_macos_profile() {
        let plan = |entry: &str, ty: &str, grant: &str| planned(&format!("[launch]\nversion = 1\n{entry}{grant}"), &[parameter("x", ty)]);
        let out = |entry: &str| plan(entry, "Console<Write>", "");
        assert_eq!(out("").unwrap(), "witchy-launch-plan\t1\t00\noutput\nend\n");
        assert_eq!(out("seatbelt = true\n").unwrap(), "witchy-launch-plan\t1\t00\nseatbelt\ton\noutput\nend\n");
        assert_eq!(out("seatbelt = false\n").unwrap(), "witchy-launch-plan\t1\t00\nseatbelt\toff\noutput\nend\n");
        assert!(out("seatbelt = 1\n").unwrap_err().contains("[launch].seatbelt is a Bool"));
        assert!(out("landlock = false\n").unwrap_err().contains("[launch].landlock"));
        let exec = "[exec]\nx = { dir = \"/usr/bin\" }\n";
        assert!(plan("seatbelt = true\n", "Exec", exec).unwrap().contains("seatbelt\ton\n"));
    }

    #[test]
    fn only_a_manifest_with_exec_turns_the_sandbox_off() {
        let plan = |entry: &str, ty: &str, grant: &str| planned(&format!("[launch]\nversion = 1\n{entry}{grant}"), &[parameter("x", ty)]);
        let exec = "[exec]\nx = { dir = \"/usr/bin\" }\n";
        assert!(!plan("", "Exec", exec).unwrap().contains("sandbox"));
        assert_eq!(plan("sandbox = true\n", "Exec", exec).unwrap(), plan("", "Exec", exec).unwrap());
        assert!(plan("sandbox = false\n", "Exec", exec).unwrap().contains("\nsandbox\toff\n"));
        assert!(plan("sandbox = false\n", "Console<Write>", "").unwrap_err().contains("is for a program granted Exec"));
        assert!(plan("sandbox = false\nseatbelt = true\n", "Exec", exec).unwrap_err().contains("installs no profile"));
        assert!(plan("sandbox = 0\n", "Exec", exec).unwrap_err().contains("[launch].sandbox is a Bool"));
        let reviewed = super::plan(&parse(&format!("[launch]\nversion = 1\nsandbox = false\n{exec}")).unwrap(), &[parameter("x", "Exec")], DIGEST).unwrap().review;
        assert!(reviewed.iter().any(|line| line.contains("NO OS SANDBOX")), "{reviewed:?}");
        assert!(reviewed.iter().any(|line| line.contains("outside this program's sandbox")), "{reviewed:?}");
        let reviewed = super::plan(&parse(&format!("[launch]\nversion = 1\n{exec}")).unwrap(), &[parameter("x", "Exec")], DIGEST).unwrap().review;
        assert!(reviewed.iter().any(|line| line.contains("inside this program's sandbox")), "{reviewed:?}");
    }

    #[test]
    fn main_can_take_the_paths_its_user_names() {
        let plan = |grant: &str, ty: &str| planned(&format!("[launch]\nversion = 1\n[dirs]\nroot = {grant}\n"), &[parameter("root", ty)]);
        let user = "{ root = { from = \"cwd\" }, rights = [\"Read\"], policy = \"user-paths\" }";
        let wire = plan(user, "Dir<Read>").unwrap();
        assert!(wire.contains("dir\tread\tuser-paths\tcwd\t.\t-\t-\n"), "{wire}");
        let refused = "is for a `Dir<Read>` with `root = { from = \"cwd\" }`, and nothing else";
        assert!(plan(&user.replace("Read", "Write"), "Dir<Write>").unwrap_err().contains(refused));
        let below = user.replace("from = \"cwd\"", "from = \"cwd\", path = \"src\"");
        assert!(plan(&below, "Dir<Read>").unwrap_err().contains(refused));
        let locked = user.replace("\"user-paths\" }", "\"user-paths\", lock-ms = 10 }");
        assert!(plan(&locked, "Dir<Read>").unwrap_err().contains(refused));
        let fixed = user.replace("{ from = \"cwd\" }", "\"/data\"");
        assert!(plan(&fixed, "Dir<Read>").unwrap_err().contains(refused));
    }

    #[test]
    fn native_launches_have_no_limits() {
        let text = "[launch]\nversion = 1\n[limits]\nheap-bytes = 1024\n";
        let refused = planned(text, &[parameter("allocator", "Allocator")]).unwrap_err();
        assert!(refused.contains("native launches have no limits"), "{refused}");
    }

    #[test]
    fn hello_needs_no_entry_and_no_flag() {
        let wire = planned("[launch]\nversion = 1\n", &[parameter("out", "Console<Write>")]).unwrap();
        assert_eq!(wire, "witchy-launch-plan\t1\t00\noutput\nend\n");
        assert!(planned("", &[parameter("out", "Console<Write>")]).unwrap_err().contains("starts with `[launch]`"));
        assert!(planned("[launch]\nversion = 2\n", &[]).unwrap_err().contains("version = 2 is not known"));
    }

    #[test]
    fn a_network_argument_binds_only_an_endpoint_flag() {
        let text = "[launch]\nversion = 1\n[flags]\nremote = { type = \"endpoint\" }\n[net]\napi = { from = \"arg\", name = \"remote\" }\n";
        let entry = [parameter("api", "Net")];
        let wire = planned(text, &entry).unwrap();
        assert!(wire.contains("flag\tremote\tendpoint\t0\t-\t-\n"));
        assert!(wire.contains("net-arg\tremote\n"));
        let path = text.replace("type = \"endpoint\"", "type = \"path\"");
        assert!(planned(&path, &entry).unwrap_err().contains("unused argument"));
        let file = text.replace("[net]", "[files]");
        let error = planned(&file, &[parameter("api", "File<Read>")]).unwrap_err();
        assert!(error.contains("network endpoint"), "{error}");
    }

    #[test]
    fn a_process_manifest_can_lock_one_directory() {
        let text = "[launch]\nversion = 1\n[dirs]\nstate = { root = \"/tmp/state\", lock-ms = 30000 }\n";
        let entry = [parameter("state", "Dir<Read>")];
        let wire = planned(text, &entry).unwrap();
        assert!(wire.contains("locked-dir\tread\tany\tliteral\t/tmp/state\t-\t-\t30000\n"));
        let public = text.replace("lock-ms", "lock-public-ms");
        let wire = planned(&public, &entry).unwrap();
        assert!(wire.contains("locked-public-dir\tread\tany\tliteral\t/tmp/state\t-\t-\t30000\n"));
        let ambiguous = text.replace("lock-ms = 30000", "lock-ms = 30000, lock-public-ms = 1");
        assert!(planned(&ambiguous, &entry).unwrap_err().contains("choose one"));
        assert!(planned(&text.replace("30000", "30001"), &entry).unwrap_err().contains("maximum wait"));
        let two = format!("{text}output = {{ root = \"/tmp/output\", lock-ms = 0 }}\n");
        assert!(planned(&two, &[parameter("state", "Dir<Read>"), parameter("output", "Dir<Write>")])
            .unwrap_err().contains("lock only one directory"));
    }

    #[test]
    fn listener_arguments_emit_numeric_loopback_records() {
        let text = "[launch]\nversion = 1\n[flags]\nbinding = { type = \"endpoint\" }\n[listen]\nserver = { from = \"arg\", name = \"binding\" }\n";
        let entry = [parameter("server", "Listener")];
        assert!(planned(text, &entry).unwrap().contains("listen-loopback-arg\tbinding\n"));
        let wrong_type = text.replace("type = \"endpoint\"", "type = \"path\"");
        assert!(planned(&wrong_type, &entry).unwrap_err().contains("unused argument"));
        let ready = text.replace("name = \"binding\"", "name = \"binding\", ready-stdout = true");
        assert!(planned(&ready, &entry).unwrap().contains("listen-loopback-ready-arg\tbinding\n"));
        assert!(planned(&ready, &[parameter("server", "Listener"), parameter("output", "Console<Write>")])
            .unwrap_err().contains("without Console<Write>"));
    }

    #[test]
    fn read_aliases_attach_to_one_read_only_directory_grant() {
        let text = "[launch]\nversion = 1\n[dirs]\nsource = { root = \"/tmp/staging\", read-aliases = { incoming = { root = \"/tmp/incoming\" }, published = { root = \"/tmp/mirror\", lock-public-ms = 30 } } }\n";
        let reader = [parameter("source", "Dir<Read>")];
        let wire = planned(text, &reader).unwrap();
        assert!(wire.contains("read-alias\tincoming\tliteral\t/tmp/incoming\t-\n"));
        assert!(wire.contains("read-alias\tpublished\tliteral\t/tmp/mirror\t30\n"));
        let writer = [parameter("source", "Dir")];
        assert!(planned(text, &writer).unwrap_err().contains("requires a read-only directory"));
        let second_lock = text.replace("root = \"/tmp/staging\"", "root = \"/tmp/staging\", lock-ms = 1");
        assert!(planned(&second_lock, &reader).unwrap_err().contains("unique directory lock"));
    }

    #[test]
    fn owner_controlled_file_is_an_optional_entry_in_a_private_locked_directory() {
        let text = r#"[launch]
version = 1
[dirs]
state = { root = { from = "cwd" }, lock-ms = 30000, owner-controlled-file = "history" }
"#;
        let entry = [parameter("state", "Dir<Read>")];
        let wire = planned(text, &entry).unwrap();
        assert!(wire.contains("locked-owner-file\thistory\n"));
        for invalid in [
            text.replace("lock-ms = 30000, ", ""),
            text.replace("lock-ms", "lock-public-ms"),
            text.replace("history", "sub/history"),
        ] {
            assert!(planned(&invalid, &entry).unwrap_err().contains("privately locked read directory"));
        }
        assert!(planned(text, &[parameter("state", "Dir<Write>")]).unwrap_err().contains("privately locked read directory"));
    }

    #[test]
    fn link_snapshot_requires_a_locked_directory_and_one_name() {
        let text = "[launch]\nversion = 1\n[dirs]\ncache = { root = \"/tmp/cache\", lock-ms = 0 }\n[files]\ncursor = { link-in-locked-directory = \"cursor.json\" }\n";
        let entry = [parameter("cache", "Dir<Read>"), parameter("cursor", "File<Read>")];
        assert!(planned(text, &entry).unwrap().contains("locked-link\tcursor.json\n"));
        assert!(planned(&text.replace(", lock-ms = 0", ""), &entry).unwrap_err().contains("requires a directory with lock-ms"));
        assert!(planned(&text.replace("lock-ms", "lock-public-ms"), &entry).unwrap_err().contains("requires a directory with lock-ms"));
        for invalid in ["", "..", "a/b", "/cursor.json"] {
            assert!(planned(&text.replace("cursor.json", invalid), &entry).unwrap_err().contains("plain directory entry"));
        }
        let writer = [parameter("cache", "Dir<Read>"), parameter("cursor", "File<Write>")];
        assert!(planned(text, &writer).unwrap_err().contains("a locked-directory link is a File<Read>"));
    }

    #[test]
    fn link_output_is_durable_and_has_a_fixed_name_in_the_current_directory() {
        let text = r#"
[launch]
version = 1
[files]
cursor = { path = { from = "cwd", path = "root.json" }, mode = "replace-link" }
"#;
        let entry = [parameter("cursor", "File<Write>")];
        assert!(planned(text, &entry).unwrap().contains(
            "write-file-sync\treplace-link\tcwd\troot.json\t-\t-\n",
        ));
        for invalid in [
            text.replace("root.json", "state/root.json"),
            text.replace("\"cwd\"", "\"home\""),
        ] {
            assert!(planned(&invalid, &entry).unwrap_err().contains("fixed, plain filename"));
        }
    }

    #[test]
    fn a_directory_argument_binds_one_declared_flag() {
        let text = "[launch]\nversion = 1\n[flags]\nproject = { type = \"path\", required = true }\n[dirs]\nproject = { root = { from = \"arg\", name = \"project\" }, rights = [\"Read\"] }\n";
        let parameters = [parameter("project", "Dir<Read>"), parameter("out", "Console<Write>")];
        let wire = planned(text, &parameters).unwrap();
        assert_eq!(wire, "witchy-launch-plan\t1\t00\nflag\tproject\tpath\t0\t-\t-\ndir\tread\tany\targ\tproject\t-\t-\noutput\nend\n");
        let shown = plan(&parse(text).unwrap(), &parameters, DIGEST).unwrap().review;
        assert!(shown[1].contains("unrestricted"), "{shown:?}");
        let within = text.replace("rights = [\"Read\"] }", "rights = [\"Read\"], policy = \"data-only\", within = { from = \"home\", path = \"Projects\" } }");
        let wire = planned(&within, &parameters).unwrap();
        assert!(wire.contains("dir\tread\tdata-only\targ\tproject\thome\tProjects\n"), "{wire}");
        assert!(plan(&parse(&within).unwrap(), &parameters, DIGEST).unwrap().review[1].contains("restricted to Projects under the launching account's home"));
    }

    #[test]
    fn a_manifest_that_does_not_fit_main_is_refused() {
        let head = "[launch]\nversion = 1\n";
        let dir = [parameter("data", "Dir<Read>")];
        let refused = |body: &str, parameters: &[Parameter]| planned(&format!("{head}{body}"), parameters).unwrap_err();
        // Missing, extra, unused argument, undeclared argument, an argument used twice.
        assert!(refused("", &dir).contains("grants none"));
        assert!(refused("[dirs]\ndata = { root = \"/srv\" }\n[clock]\nclock = true\n", &dir).contains("grants nothing extra"));
        assert!(refused("[flags]\nx = { type = \"path\" }\n[dirs]\ndata = { root = \"/srv\" }\n", &dir).contains("no grant takes it"));
        assert!(refused("[dirs]\ndata = { root = { from = \"arg\", name = \"x\" } }\n", &dir).contains("names no argument"));
        assert!(refused("[flags]\nx = { type = \"path\" }\n[dirs]\ndata = { root = { from = \"arg\", name = \"x\" } }\n[files]\nf = { from = \"arg\", name = \"x\" }\n", &[parameter("data", "Dir<Read>"), parameter("f", "File<Read>")]).contains("one argument reaches one grant"));
        // Wider rights, a relative literal, a link-following path policy, unknown source and field.
        assert!(refused("[dirs]\ndata = { root = \"/srv\", rights = [\"Read\", \"Write\"] }\n", &dir).contains("has the rights"));
        assert!(refused("[dirs]\ndata = { root = \"srv\" }\n", &dir).contains("is absolute"));
        assert!(refused("[dirs]\ndata = { root = \"/srv/../etc\" }\n", &dir).contains("`..`"));
        assert!(refused("[paths]\nlinks = true\n[dirs]\ndata = { root = \"/srv\" }\n", &dir).contains("never follows a link"));
        assert!(refused("[dirs]\ndata = { root = { from = \"url\", value = \"x\" } }\n", &dir).contains("is not a source"));
        assert!(refused("[dirs]\ndata = { root = { from = \"home\", path = \"../x\" } }\n", &dir).contains("`..`"));
        assert!(refused("[dirs]\ndata = { root = { from = \"env\", name = \"DATA\" } }\n", &dir).contains("not a path source"));
        assert!(refused("[dirs]\ndata = { root = \"/srv\", mode = 1 }\n", &dir).contains("not `mode`"));
        // `within` only for an argument, and never chosen by one.
        assert!(refused("[dirs]\ndata = { root = \"/srv\", within = \"/\" }\n", &dir).contains("restricts a path the operator chooses"));
        assert!(refused("[flags]\nx = { type = \"path\" }\ny = { type = \"path\" }\n[dirs]\ndata = { root = { from = \"arg\", name = \"x\" }, within = { from = \"arg\", name = \"y\" } }\n", &dir).contains("cannot choose it"));
        // Reserved, optional and secret path arguments.
        assert!(refused("[flags]\noutput = { type = \"path\" }\n[dirs]\ndata = { root = { from = \"arg\", name = \"output\" } }\n", &dir).contains("development launch flag"));
        assert!(refused("[flags]\nx = { type = \"path\", required = false }\n[dirs]\ndata = { root = { from = \"arg\", name = \"x\" } }\n", &dir).contains("states its `default`"));
        assert!(refused("[flags]\nx = { type = \"fd\", required = false, default = \"/srv\" }\n[dirs]\ndata = { root = { from = \"arg\", name = \"x\" } }\n", &dir).contains("only a path argument has a default"));
        let optional = planned(&format!("{head}[flags]\nx = {{ type = \"path\", required = false, default = {{ from = \"home\", path = \"notes\" }} }}\n[dirs]\ndata = {{ root = {{ from = \"arg\", name = \"x\" }} }}\n"), &dir).unwrap();
        assert!(optional.contains("flag\tx\tpath\t0\thome\tnotes\n"), "{optional}");
        // A native launch has no limits.
        assert!(refused("[limits]\ndeadline-ms = 5000\n[dirs]\ndata = { root = \"/srv\" }\n", &dir).contains("native launches have no limits"));
        assert!(refused("[flags]\nx = { type = \"path\", secret = true }\n[dirs]\ndata = { root = { from = \"arg\", name = \"x\" } }\n", &dir).contains("a secret argument is a descriptor"));
        // Kinds the runtime cannot bind or keep apart.
        assert!(refused("", &[parameter("server", "Listener")]).contains("grants none"));
        assert!(refused("[files]\nout = { from = \"fd\", number = 4 }\n", &[parameter("out", "File<Write>")]).contains("named by a path"));
        assert!(refused("[files]\nout = { path = \"/tmp/x\", mode = \"append\" }\n", &[parameter("out", "File<Write>")]).contains("`mode`"));
        assert!(refused("[exec]\nrun = { dir = \"/usr/bin\", programs = [\"git\"] }\n", &[parameter("run", "Exec")]).contains("an Exec is `true`"));
        assert!(refused("[dirs]\na = { root = \"/a\" }\nb = { root = \"/b\" }\n", &[parameter("a", "Dir<Read>"), parameter("b", "Dir<Read>")]).contains("a native launch binds one"));
        assert!(refused("[dirs]\na = { root = \"/a\" }\nb = { root = \"/b\" }\n", &[parameter("a", "Dir"), parameter("b", "Dir<Read>")]).contains("combines only one Dir<Read> with one Dir<Write>"));
        // A directory bound to a launcher's identity argument.
        let bound = planned(&format!("{head}[flags]\nroot-id = {{ type = \"object\" }}\n[dirs]\ndata = {{ root = \"/srv\", identity = {{ from = \"arg\", name = \"root-id\" }} }}\n"), &dir).unwrap();
        assert!(bound.contains("dir\tread\tany\tliteral\t/srv\t-\t-\nidentity\targ\troot-id\n"), "{bound}");
        assert!(refused("[flags]\nroot-id = { type = \"path\" }\n[dirs]\ndata = { root = \"/srv\", identity = { from = \"arg\", name = \"root-id\" } }\n", &dir).contains("type = \"object\""));
        // One object argument serves one grant: two roots, or a root and a secret, refused.
        let two = [parameter("data", "Dir<Read>"), parameter("cfg", "File<Read>")];
        assert!(refused("[flags]\nroot-id = { type = \"object\" }\n[dirs]\ndata = { root = \"/srv\", identity = { from = \"arg\", name = \"root-id\" } }\n[files]\ncfg = { path = \"/etc/x\", identity = { from = \"arg\", name = \"root-id\" } }\n", &two).contains("not an unused argument"));
        let keyed = [parameter("data", "Dir<Read>"), parameter("k", "Secret<Seal>")];
        assert!(refused("[flags]\nid = { type = \"object\" }\n[dirs]\ndata = { root = \"/srv\", identity = { from = \"arg\", name = \"id\" } }\n[secrets]\nk = { use = \"seal\", from = \"fd:3\", object = { from = \"arg\", name = \"id\" } }\n", &keyed).contains("not an unused argument"));
        assert!(refused("[flags]\nid = { type = \"object\" }\n[dirs]\ndata = { root = { from = \"arg\", name = \"id\" }, identity = { from = \"arg\", name = \"id\" } }\n", &dir).len() > 0);
        // A secret beside a writable directory: planned; the runtime keeps them apart by identity.
        assert!(planned(&format!("{head}[dirs]\na = {{ root = \"/a\" }}\n[secrets]\nk = {{ use = \"seal\", from = \"fd:3\" }}\n"), &[parameter("a", "Dir<Write>"), parameter("k", "Secret<Seal>")]).is_ok());
    }

    #[test]
    fn sources_reach_only_the_grants_that_permit_them() {
        let head = "[launch]\nversion = 1\n";
        let wire = planned(&format!("{head}[dirs]\nc = {{ root = {{ from = \"cwd\" }}, rights = [\"Read\", \"Write\"] }}\n"), &[parameter("c", "Dir")]).unwrap();
        assert!(wire.contains("dir\tall\tany\tcwd\t.\t-\t-\n"), "{wire}");
        let wire = planned(&format!("{head}[input]\ni = {{ from = \"fd\", number = 5 }}\n"), &[parameter("i", "Console<Read>")]).unwrap();
        assert!(wire.contains("input\tfd\t5\t-\t-\n"), "{wire}");
        let wire = planned(&format!("{head}[input]\ni = {{ stdin = true }}\n"), &[parameter("i", "Console<Read>")]).unwrap();
        assert!(wire.contains("input\tstdin\t-\t-\t-\n"), "{wire}");
        let signer = [parameter("targets", "Signer")];
        let wire = planned(&format!("{head}[flags]\nkey-fd = {{ type = \"fd\", secret = true }}\n[secrets]\ntargets = {{ use = \"sign/witchy-2/targets\", from = {{ from = \"arg\", name = \"key-fd\" }} }}\n"), &signer).unwrap();
        assert!(wire.contains("flag\tkey-fd\tfd\t1\t-\t-\n") && wire.contains("secret\ttargets\tsign/witchy-2/targets\targ\tkey-fd\n"), "{wire}");
        let refused = |body: &str, parameters: &[Parameter]| planned(&format!("{head}{body}"), parameters).unwrap_err();
        assert!(refused("[flags]\nk = { type = \"fd\" }\n[secrets]\ntargets = { use = \"sign/witchy-2/targets\", from = { from = \"arg\", name = \"k\" } }\n", &signer).contains("declare it `secret = true`"));
        assert!(refused("[secrets]\ntargets = { use = \"sign/witchy-2/targets\", from = \"env:SEED\" }\n", &signer).contains("never a variable"));
        assert!(refused("[secrets]\ntargets = { use = \"sign/witchy-2/targets\", from = \"fd:4\", also_from = [\"fd:5\"] }\n", &signer).contains("a plan names one source"));
        assert!(refused("[secrets]\ntargets = { use = \"sign/witchy-1/targets\", from = \"fd:4\" }\n", &signer).contains("retired"));
        assert!(refused("[secrets]\nk = { use = \"seal\", from = \"env:K\" }\n[env]\ne = [\"K\"]\n", &[parameter("k", "Secret<Seal>"), parameter("e", "Env")]).contains("not ordinary environment"));
        assert!(refused("[secrets]\na = { use = \"seal\", from = \"fd:4\" }\nb = { use = \"reveal-bytes\", from = { from = \"fd\", number = 4 } }\n", &[parameter("a", "Secret<Seal>"), parameter("b", "Secret<Reveal>")]).contains("one source reaches one slot"));
        assert!(refused("[flags]\nk = { type = \"fd\", secret = true }\n[dirs]\nd = { root = { from = \"arg\", name = \"k\" } }\n", &[parameter("d", "Dir<Read>")]).contains("reaches only a secret"));

        let tls = "[listen]\nsocket = \"127.0.0.1:0\"\n[secrets]\nissuer = { use = \"sign/tls13/server-p384\", from = \"fd:3\" }\n";
        let server = [parameter("socket", "Listener"), parameter("issuer", "TlsSigner")];
        let wire = planned(&format!("{head}{tls}"), &server).unwrap();
        assert!(wire.contains("secret\tissuer\tsign/tls13/server-p384\tfd\t3\n"), "{wire}");
        assert!(refused(&tls.replace("fd:3", "env:KEY"), &server).contains("never a variable"));
        let writable = [parameter("socket", "Listener"), parameter("issuer", "TlsSigner"), parameter("data", "Dir<Write>")];
        assert!(refused(&format!("{tls}[dirs]\ndata = {{ root = \"/srv\" }}\n"), &writable).contains("without writable"));
    }

    #[test]
    fn tls_launch_accepts_a_private_key_path() {
        let signer = [parameter("issuer", "TlsSigner")];
        let manifest = r#"[launch]
version = 1
[flags]
key = { type = "path" }
[secrets]
issuer = { use = "sign/tls13/server-p384", from = { from = "arg", name = "key" }, private_tls_key = true }
"#;
        let document = super::super::parse(manifest).unwrap();
        let launch = super::plan(&document, &signer, "tls.grants.toml").unwrap();
        assert!(String::from_utf8(launch.wire).unwrap()
            .contains("private-tls-key\tissuer\tsign/tls13/server-p384\targ\tkey\n"));
        assert!(launch.requires_aws_lc);
        let fd = manifest.replace("type = \"path\"", "type = \"fd\", secret = true");
        assert!(planned(&fd, &signer).is_err());
        let pinned = manifest
            .replace("[secrets]", "key-identity = { type = \"object\" }\n[secrets]")
            .replace("private_tls_key = true", "private_tls_key = true, identity = { from = \"arg\", name = \"key-identity\" }");
        assert!(planned(&pinned, &signer).unwrap()
            .contains("private-tls-key-id\tissuer\tsign/tls13/server-p384\targ\tkey\tkey-identity\n"));
        assert!(planned(&pinned.replace("type = \"object\"", "type = \"path\""), &signer)
            .unwrap_err().contains("unused argument of `type = \"object\"`"));
        let seed = manifest.replace("sign/tls13/server-p384", "sign/tuf/targets-ml-dsa-87");
        assert!(planned(&seed, &[parameter("issuer", "Mldsa87Signer")])
            .unwrap_err().contains("for a TlsSigner"));
    }

    #[test]
    fn mldsa87_launch_pins_the_domain_and_private_seed_source() {
        let signer = [parameter("publisher", "Mldsa87Signer")];
        let manifest = r#"[launch]
version = 1
[flags]
key = { type = "path" }
[secrets]
publisher = { use = "sign/ml-dsa-87/coven%20publisher", from = { from = "arg", name = "key" }, private_seed = true }
"#;
        let wire = planned(manifest, &signer).unwrap();
        assert!(wire.contains("private-seed\tpublisher\tsign/ml-dsa-87/coven%20publisher\targ\tkey\n"));
        let document = super::super::parse(manifest).unwrap();
        let plan = super::plan(&document, &signer, "sign.grants.toml").unwrap();
        assert!(plan.requires_aws_lc);

        let invalid = manifest.replace("coven%20publisher", "coven%20%20publisher");
        assert!(planned(&invalid, &signer).unwrap_err().contains("requires a domain"));
    }

    #[test]
    fn wasm_grants_reads_the_same_document() {
        let text = "[launch]\nversion = 1\n[dirs]\ndata = { root = { from = \"literal\", value = \"/srv/data\" } }\n";
        let granted = super::super::check(&parse(text).unwrap(), &[parameter("data", "Dir<Read>")], std::path::Path::new("/")).unwrap();
        assert_eq!(granted.flags, ["--allocator", "--dir=/srv/data"]);
        assert!(granted.warnings.is_empty(), "{:?}", granted.warnings);
        let launched = "[launch]\nversion = 1\n[flags]\np = { type = \"path\" }\n[dirs]\ndata = { root = { from = \"arg\", name = \"p\" } }\n";
        let errors = super::super::check(&parse(launched).unwrap(), &[parameter("data", "Dir<Read>")], std::path::Path::new("/")).unwrap_err().join("\n");
        assert!(errors.contains("manifest-bound native executable"), "{errors}");
    }
}
