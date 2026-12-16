use super::*;
use std::{os::unix::fs::{PermissionsExt, symlink}, path::PathBuf, sync::atomic::{AtomicU64, Ordering}};
struct Scratch(PathBuf);
impl Scratch {
    fn new() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        // By its real path (`/tmp` and `/var` are links on macOS).
        Self::create(&fs::canonicalize(std::env::temp_dir()).unwrap(), &NEXT)
    }
    fn create(root: &Path, next: &AtomicU64) -> Self {
        use std::os::unix::fs::DirBuilderExt;
        // A PID may have been used by an earlier run. Never take over
        // an existing directory or remove its contents on drop.
        loop {
            let id = next.fetch_add(1, Ordering::Relaxed);
            let path = root.join(format!("witchy-proof-cache-{}-{id}", std::process::id()));
            match fs::DirBuilder::new().mode(0o700).create(&path) {
                Ok(()) => {
                    fs::set_permissions(&path, fs::Permissions::from_mode(0o700)).unwrap();
                    return Self(path);
                }
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(e) => panic!("create proof cache fixture: {e}"),
            }
        }
    }
    fn cache(&self, binding: &str) -> Cache { self.open(binding).unwrap() }
    fn open(&self, binding: &str) -> Result<Cache> { Cache::at(&self.0, binding, handle::user()) }
    fn refusal(&self) -> String { self.open("binding-a").err().expect("refused").message.to_string() }
}
impl Drop for Scratch { fn drop(&mut self) { let _ = fs::remove_dir_all(&self.0); } }
#[test]
fn a_reused_process_id_leaves_the_previous_fixture_alone() {
    let root = Scratch::new();
    let old = Scratch::create(&root.0, &AtomicU64::new(0));
    let marker = old.0.join("keep");
    fs::write(&marker, b"previous").unwrap();
    let fresh = Scratch::create(&root.0, &AtomicU64::new(0));
    assert_ne!(fresh.0, old.0);
    assert_eq!(fs::read_dir(&fresh.0).unwrap().count(), 0);
    drop(fresh);
    assert_eq!(fs::read(marker).unwrap(), b"previous");
}

fn goal(statement: &str, prover: Option<&str>) -> Goal {
    Goal { source_name: "f".into(), statement: statement.into(), nodes: 1, source: None, prover: prover.map(str::to_owned) }
}
const AUDIT: &str = "[{\"theorem\":\"WitchyScalar.goal_0\",\"axioms\":[\"propext\",\"Quot.sound\"]},{\"theorem\":\"WitchyScalar.goal_1\",\"axioms\":[]}]";
#[test]
fn standalone_keys_reuse_equal_requests_but_distinguish_the_script_and_checker() {
    let scratch = Scratch::new();
    let cache = scratch.cache("first");
    let one = goal("True", None);
    let mut elsewhere = one.clone();
    elsewhere.source_name = "other".into();
    let first = cache.key(&one).unwrap();
    assert_eq!(first, cache.key(&elsewhere).unwrap());
    assert_eq!(cache.local_keys.borrow().count, 1);
    let empty = goal("True", Some(""));
    assert_ne!(first, cache.derive_key(&empty).unwrap());
    for request in [&empty, &one, &empty] {
        assert_eq!(cache.key(request).unwrap(), cache.derive_key(request).unwrap());
    }
    let second = scratch.cache("second");
    let mut memo = KeyMemo::default();
    for active in [&cache, &second, &cache] {
        let key = active.memoized_key(&one, &mut memo, 16, 2).unwrap();
        assert_eq!(key, active.derive_key(&one).unwrap());
        assert_eq!(memo.binding, active.binding());
    }
}

#[test]
fn a_memory_body_can_emit_different_ring_support_for_the_same_script() {
    use crate::compiler::{proof::SourceIdentity, proof_module::{RING_END, RING_START}};
    let scratch = Scratch::new();
    let cache = scratch.cache("binding");
    let script = format!("  {RING_START}\n  trivial\n  {RING_END}\n");
    let plain = goal("True", Some(&script));
    let mut memory = plain.clone();
    memory.source = Some(SourceIdentity {
        kind: "function_body", function: "f".into(), callee: None, site: None,
        record: false, memory: true,
    });
    assert_ne!(cache.derive_key(&memory).unwrap(), cache.derive_key(&plain).unwrap());
    for request in [&plain, &memory, &memory, &plain] {
        assert_eq!(cache.key(request).unwrap(), cache.derive_key(request).unwrap());
    }
}

#[test]
fn derivation_memo_bounds_both_retained_text_and_entries() {
    let scratch = Scratch::new();
    let cache = scratch.cache("binding");
    for (bytes, entries) in [(8, 4), (32, 1), (32, 0)] {
        let mut memo = KeyMemo::default();
        for request in [goal("True", None), goal("False", None), goal("True", Some("  trivial\n")), goal("True", None)] {
            let key = cache.memoized_key(&request, &mut memo, bytes, entries).unwrap();
            assert_eq!(key, cache.derive_key(&request).unwrap());
            assert!(memo.bytes <= bytes && memo.count <= entries);
        }
        assert_eq!(memo.count, usize::from(entries != 0));
    }
    let huge = goal("True", Some(&" ".repeat(128 * 1024)));
    assert_eq!(cache.key(&huge).unwrap(), cache.derive_key(&huge).unwrap());
    assert_eq!(cache.local_keys.borrow().count, 0);
}

#[test]
fn a_stale_miss_is_rechecked_after_reserving_the_goal() {
    let scratch = Scratch::new();
    let other = scratch.cache("checker");
    let first = scratch.cache("checker");
    let goals = [goal("True", None)];
    let mut stale = [other.find(&goals[0]).unwrap()];
    let locks = first.reserve(&goals, &mut [Found::Missing]).unwrap();
    assert!(locks.is_some());
    first.store(&goals, r#"[{"theorem":"WitchyScalar.goal_0","axioms":[]}]"#).unwrap();
    drop(locks);
    let _locks = other.reserve(&goals, &mut stale).unwrap();
    assert!(matches!(&stale[0], Found::Accepted(axioms) if axioms.is_empty()));
}
#[test]
fn partially_overlapping_sets_can_both_hold_reservations() {
    let scratch = Scratch::new();
    let first = scratch.cache("checker");
    let second = scratch.cache("checker");
    let first_goals = [goal("True", None), goal("1 = 1", None)];
    let second_goals = [goal("True", None), goal("2 = 2", None)];
    let first_lock = first.reserve(&first_goals, &mut [Found::Missing, Found::Missing]).unwrap();
    let second_lock = second.reserve(&second_goals, &mut [Found::Missing, Found::Missing]).unwrap();
    assert!(first_lock.is_some() && second_lock.is_some());
}

#[test]
fn a_stored_goal_is_found_with_its_axioms_and_nothing_else_is(){
    let scratch = Scratch::new(); let cache = scratch.cache("binding-a");
    let (first, second) = (goal("1 = 1", None), goal("2 = 2", None));
    assert_eq!(cache.lookup(&first).unwrap(), None);
    cache.store(&[goal("1 = 1", None), goal("2 = 2", None)], AUDIT).unwrap();
    assert_eq!(cache.lookup(&first).unwrap().as_deref(), Some("\"propext\",\"Quot.sound\""));
    assert_eq!(cache.lookup(&second).unwrap().as_deref(), Some(""));
    // Another statement, another proof script, or another checker is a miss.
    assert_eq!(cache.lookup(&goal("3 = 3", None)).unwrap(), None);
    assert_eq!(cache.lookup(&goal("1 = 1", Some("  simp\n"))).unwrap(), None);
    assert_eq!(scratch.cache("binding-b").lookup(&first).unwrap(), None);
}
#[test]
fn a_later_build_reads_what_an_earlier_one_stored_from_one_file(){
    let scratch = Scratch::new();
    scratch.cache("binding-a").store(&[goal("1 = 1", None), goal("2 = 2", None)], AUDIT).unwrap();
    assert_eq!(fs::read_dir(&scratch.0).unwrap().count(), 1);
    let later = scratch.cache("binding-a");
    assert_eq!(later.lookup(&goal("1 = 1", None)).unwrap().as_deref(), Some("\"propext\",\"Quot.sound\""));
    assert_eq!(later.lookup(&goal("2 = 2", None)).unwrap().as_deref(), Some(""));
}
#[test]
fn a_damaged_line_is_a_miss(){
    let scratch = Scratch::new();
    let one = goal("1 = 1", None);
    let key = scratch.cache("binding-a").key(&one).unwrap();
    let good = format!("{key} axioms=propext\n");
    for bad in [String::new(), good.replace("axioms=", "axioms=sorryAx,"), good.replace(" axioms", "  axioms"), good.replace("axioms=", "audit="),
        good.replacen(&key, &"0".repeat(64), 1), good.replacen(&key, &key[1..], 1), format!("{} extra\n", good.trim_end())] {
        fs::write(scratch.0.join(ACCEPTED), &bad).unwrap();
        assert_eq!(scratch.cache("binding-a").lookup(&one).unwrap(), None, "{bad:?}");
    }
    fs::write(scratch.0.join(ACCEPTED), format!("not an entry\n{good}")).unwrap();
    assert_eq!(scratch.cache("binding-a").lookup(&one).unwrap().as_deref(), Some("\"propext\""));
}
#[test]
fn an_entry_in_the_earlier_layout_is_found_copied_over_and_damaged_ones_are_misses(){
    let scratch = Scratch::new(); let cache = scratch.cache("binding-a");
    let one = goal("1 = 1", None);
    let key = cache.key(&one).unwrap();
    let path = scratch.0.join(&key);
    let good = format!("{SCHEMA}\n{key}\naxioms=Quot.sound\n");
    for bad in [String::new(), good.replace(SCHEMA, "witchy.proof-cache.v0"), good.replace("axioms=", "axioms=sorryAx"), format!("{good}extra\n"), good.replacen(&key, &"0".repeat(64), 1)] {
        fs::write(&path, bad).unwrap();
        assert_eq!(cache.lookup(&one).unwrap(), None);
    }
    fs::write(&path, good).unwrap();
    assert_eq!(cache.lookup(&one).unwrap().as_deref(), Some("\"Quot.sound\""));
    fs::remove_file(&path).unwrap();
    assert_eq!(scratch.cache("binding-a").lookup(&one).unwrap().as_deref(), Some("\"Quot.sound\""), "read from the one file now");
}
#[test]
fn find_answers_from_one_key_and_a_refusal_comes_first(){
    let scratch = Scratch::new(); let cache = scratch.cache("binding-a");
    let pair = [goal("1 = 1", None), goal("2 = 2", None)];
    let (one, two, three) = (&pair[0], &pair[1], &goal("1 = 2", None));
    assert!(matches!(cache.find(one).unwrap(), Found::Missing));
    cache.store(&pair, r#"{"axioms":["propext"]},{"axioms":[]}"#).unwrap();
    assert!(matches!(cache.find(one).unwrap(), Found::Accepted(a) if a == "\"propext\""));
    assert!(matches!(cache.find(two).unwrap(), Found::Accepted(a) if a.is_empty()));
    cache.store_refusal(three, "no").unwrap();
    assert!(matches!(cache.find(three).unwrap(), Found::Refused(m) if m == "no"));
    // A goal both accepted and refused (two checkers' records in one directory) is refused, as before.
    cache.store_refusal(one, "later").unwrap();
    assert!(matches!(cache.find(one).unwrap(), Found::Refused(m) if m == "later"));
    assert!(matches!(scratch.cache("binding-a").find(one).unwrap(), Found::Refused(m) if m == "later"));
}
#[test]
fn a_refusal_is_kept_apart_from_acceptance_and_read_by_a_later_build(){
    let scratch = Scratch::new(); let cache = scratch.cache("binding-a");
    let one = goal("1 = 2", None);
    assert_eq!(cache.refusal(&one).unwrap(), None);
    cache.store_refusal(&one, "unsolved goals\nmore").unwrap();
    assert_eq!(cache.lookup(&one).unwrap(), None, "a refusal is never an acceptance");
    let later = scratch.cache("binding-a");
    assert_eq!(later.refusal(&one).unwrap().as_deref(), Some("unsolved goals more"));
    assert_eq!(scratch.cache("binding-b").refusal(&one).unwrap(), None);
    later.store_explained("module text", &[0, 2]);
    later.store_explained("other text", &[]);
    let again = scratch.cache("binding-a");
    assert_eq!(again.explained("module text", 3), Some(vec![0, 2]));
    assert_eq!(again.explained("module text", 2), None);
    assert_eq!(again.explained("other text", 1), Some(vec![]));
    assert_eq!(again.explained("unseen", 1), None);
    assert_eq!(scratch.cache("binding-b").explained("module text", 3), None);
}
#[test]
fn only_a_complete_allowlisted_audit_is_stored(){
    let scratch = Scratch::new(); let cache = scratch.cache("binding-a");
    assert!(cache.store(&[goal("1 = 1", None), goal("2 = 2", None)], "[{\"theorem\":\"WitchyScalar.goal_0\",\"axioms\":[]}]").is_err());
    assert!(cache.store(&[goal("1 = 1", None)], "[{\"theorem\":\"WitchyScalar.goal_0\",\"axioms\":[\"sorryAx\"]}]").is_err());
    assert_eq!(cache.lookup(&goal("1 = 1", None)).unwrap(), None);
    assert_eq!(fs::read_dir(&scratch.0).unwrap().count(), 0);
}
const FORGED: &str = "axioms=\n";
/// Review 2026-11-21 (`proofpipe/cache-forged`): whoever can write the directory can claim a
/// proof, so a directory others can write, or that another user owns, is not used at all.
#[test]
fn a_directory_others_can_write_or_another_user_owns_is_refused() {
    let scratch = Scratch::new();
    let one = goal("1 = 2", None);
    let key = scratch.cache("binding-a").key(&one).unwrap();
    fs::write(scratch.0.join(ACCEPTED), format!("{key} {FORGED}")).unwrap();
    fs::set_permissions(scratch.0.join(ACCEPTED), fs::Permissions::from_mode(0o600)).unwrap();
    assert_eq!(scratch.cache("binding-a").lookup(&one).unwrap().as_deref(), Some(""), "the control: the owner's own directory is trusted");
    for (mode, why) in [(0o770, "writable by its group or by others"), (0o707, "writable by its group or by others"), (0o777, "writable by its group or by others"), (0o1777, "writable by its group or by others")] {
        fs::set_permissions(&scratch.0, fs::Permissions::from_mode(mode)).unwrap();
        assert!(scratch.refusal().contains(why), "{mode:o}: {}", scratch.refusal());
    }
    fs::set_permissions(&scratch.0, fs::Permissions::from_mode(0o755)).unwrap();
    assert!(scratch.open("binding-a").is_ok(), "readable by others is not writable by them");
    let other = Cache::at(&scratch.0, "binding-a", handle::user() + 1).err().expect("another owner").message;
    // Asked as a user who owns neither it nor the directories above it (those are seen first).
    assert!(other.contains("not owned by the user running the compiler") || other.contains("belongs to another user"), "{other}");
}
#[test]
fn a_directory_reached_through_a_link_or_not_a_directory_is_refused() {
    let scratch = Scratch::new();
    let real = scratch.0.join("real");
    fs::create_dir(&real).unwrap();
    fs::set_permissions(&real, fs::Permissions::from_mode(0o700)).unwrap();
    fs::create_dir(real.join("inner")).unwrap();
    fs::set_permissions(real.join("inner"), fs::Permissions::from_mode(0o700)).unwrap();
    symlink(&real, scratch.0.join("link")).unwrap();
    let refusal = |path: PathBuf| Cache::at(&path, "binding-a", handle::user()).err().map(|e| e.message.to_string());
    assert_eq!(refusal(real.clone()), None);
    assert_eq!(refusal(real.join("inner")), None);
    // The directory itself, and a directory above it.
    assert!(refusal(scratch.0.join("link")).expect("final link").contains("symbolic link"));
    assert!(refusal(scratch.0.join("link/inner")).expect("link above").contains("symbolic link"));
    assert_eq!(refusal(real.join("../real")).as_deref(), Some(NOT_FOUND));
    assert_eq!(refusal(real.join("missing")).as_deref(), Some(NOT_FOUND));
    assert_eq!(refusal(PathBuf::from("relative")).as_deref(), Some(NOT_FOUND));
    fs::write(real.join("file"), "").unwrap();
    assert_eq!(refusal(real.join("file")).as_deref(), Some(NOT_FOUND));
}
/// The accepted file, the refused file and an earlier-layout entry: each a regular file the
/// user owns and alone can write, or the build is refused; nothing is read from or added to it.
#[test]
fn a_file_that_is_a_link_or_others_can_write_is_refused() {
    let one = goal("1 = 2", None);
    for name in [ACCEPTED, REFUSED, "earlier"] {
        let scratch = Scratch::new();
        let key = scratch.cache("binding-a").key(&one).unwrap();
        let name = if name == "earlier" { key.as_str() } else { name };
        let text = if name == REFUSED { format!("{key} no\n") } else if name == ACCEPTED { format!("{key} {FORGED}") } else { format!("{SCHEMA}\n{key}\n{FORGED}") };
        let find = || scratch.cache("binding-a").find(&one).map(|found| matches!(found, Found::Missing)).map_err(|e| e.message.to_string());
        // A link to a file elsewhere, even one that passes every other rule.
        let elsewhere = Scratch::new();
        fs::write(elsewhere.0.join("planted"), &text).unwrap();
        fs::set_permissions(elsewhere.0.join("planted"), fs::Permissions::from_mode(0o600)).unwrap();
        symlink(elsewhere.0.join("planted"), scratch.0.join(name)).unwrap();
        assert!(find().expect_err(name).contains("symbolic link or not a regular file"), "{name}");
        assert!(scratch.cache("binding-a").store(&[goal("1 = 1", None)], r#"{"axioms":[]}"#).is_err() || name != ACCEPTED, "nothing is added through a link");
        assert_eq!(fs::read_to_string(elsewhere.0.join("planted")).unwrap(), text, "{name}");
        fs::remove_file(scratch.0.join(name)).unwrap();
        // A directory under the name.
        fs::create_dir(scratch.0.join(name)).unwrap();
        assert!(find().expect_err(name).contains("not a regular file"), "{name}");
        fs::remove_dir(scratch.0.join(name)).unwrap();
        // The file itself, writable by its group or by others; then another owner's.
        fs::write(scratch.0.join(name), &text).unwrap();
        for mode in [0o620, 0o602, 0o666] {
            fs::set_permissions(scratch.0.join(name), fs::Permissions::from_mode(mode)).unwrap();
            assert!(find().expect_err(name).contains("writable by its group or by others"), "{name} {mode:o}");
        }
        fs::set_permissions(scratch.0.join(name), fs::Permissions::from_mode(0o644)).unwrap();
        assert_eq!(find(), Ok(false), "{name}: the owner's own file is read");
        let other = Cache::at(&scratch.0, "binding-a", handle::user() + 1);
        assert!(other.is_err(), "another owner's directory");
        let mut mine = scratch.cache("binding-a");
        mine.directory.owner += 1;
        assert!(mine.find(&one).err().expect("another owner's file").message.contains("not owned by the user"), "{name}");
    }
}
/// The handle is the directory: renaming it and putting another under its name changes nothing.
#[test]
fn the_directory_opened_is_the_one_used() {
    let scratch = Scratch::new();
    let (first, moved) = (scratch.0.join("cache"), scratch.0.join("moved"));
    fs::create_dir(&first).unwrap();
    fs::set_permissions(&first, fs::Permissions::from_mode(0o700)).unwrap();
    let cache = Cache::at(&first, "binding-a", handle::user()).unwrap();
    let one = goal("1 = 2", None);
    let key = cache.key(&one).unwrap();
    fs::rename(&first, &moved).unwrap();
    fs::create_dir(&first).unwrap();
    fs::write(first.join(ACCEPTED), format!("{key} {FORGED}")).unwrap();
    assert!(matches!(cache.find(&one).unwrap(), Found::Missing));
    cache.store(&[goal("1 = 1", None)], r#"{"axioms":[]}"#).unwrap();
    assert!(moved.join(ACCEPTED).exists(), "stored in the directory that was opened");
    assert_eq!(fs::read_to_string(first.join(ACCEPTED)).unwrap(), format!("{key} {FORGED}"), "the directory now under the name is untouched");
}
/// A lock is no authority, but its directory is entered the same way: a link there means no
/// coordination, and nothing is made through it.
#[test]
fn a_linked_lock_directory_is_not_entered() {
    let (scratch, elsewhere) = (Scratch::new(), Scratch::new());
    symlink(&elsewhere.0, scratch.0.join("in-flight")).unwrap();
    let cache = scratch.cache("binding-a");
    let goals = [goal("True", None)];
    assert!(cache.reserve(&goals, &mut [Found::Missing]).unwrap().is_none());
    assert_eq!(fs::read_dir(&elsewhere.0).unwrap().count(), 0);
}
/// A directory above the cache that others can write lets them put another directory under
/// its name: refused unless it is sticky (as `/private/tmp` is), or another user's.
#[test]
fn a_directory_above_that_others_can_write_is_refused_unless_sticky() {
    let scratch = Scratch::new();
    let (open, cache) = (scratch.0.join("open"), scratch.0.join("open/cache"));
    fs::create_dir(&open).unwrap();
    fs::create_dir(&cache).unwrap();
    fs::set_permissions(&cache, fs::Permissions::from_mode(0o700)).unwrap();
    let refusal = |owner: u32| Cache::at(&cache, "binding-a", owner).err().map(|e| e.message.to_string());
    for mode in [0o777, 0o775, 0o757] {
        fs::set_permissions(&open, fs::Permissions::from_mode(mode)).unwrap();
        assert!(refusal(handle::user()).expect("writable above").contains("a directory above it"), "{mode:o}");
    }
    fs::set_permissions(&open, fs::Permissions::from_mode(0o1777)).unwrap();
    assert_eq!(refusal(handle::user()), None, "sticky: only an entry's owner renames it");
    fs::set_permissions(&open, fs::Permissions::from_mode(0o755)).unwrap();
    assert_eq!(refusal(handle::user()), None);
}
/// macOS: an access control list grants writing without changing the modes, so the directory,
/// `accepted.v1` and `refused.v1` are refused when they carry one at all.
#[cfg(target_os = "macos")]
#[test]
fn an_access_control_list_is_refused() {
    let grant = |paths: &[PathBuf], right: &str| std::process::Command::new("/bin/chmod")
        .arg("+a").arg(format!("everyone allow {right}")).args(paths).status().is_ok_and(|s| s.success());
    let probe = Scratch::new();
    if !grant(std::slice::from_ref(&probe.0), "add_file") {
        eprintln!("skipped: `/bin/chmod +a` cannot set an access control list here (not macOS chmod, or a filesystem without them)");
        return;
    }
    assert!(probe.refusal().contains("access control list"), "{}", probe.refusal());
    // Also a list that only denies: any list at all.
    let denied = Scratch::new();
    let deny_delete = |operation| std::process::Command::new("/bin/chmod")
        .args([operation, "everyone deny delete"]).arg(&denied.0).status().unwrap().success();
    assert!(deny_delete("+a"));
    let refused = denied.open("binding-a").err();
    // The test's deny rule blocks cleanup too. Remove it before asserting.
    assert!(deny_delete("-a"));
    assert!(refused.expect("refused").message.contains("access control list"));
    let one = goal("1 = 2", None);
    // Exercise each file in an independent cache. Both controls must
    // pass before applying the same grant to the two files together.
    let caches = [ACCEPTED, REFUSED].map(|name| {
        let scratch = Scratch::new();
        let path = scratch.0.join(name);
        let key = scratch.cache("binding-a").key(&one).unwrap();
        fs::write(&path, if name == ACCEPTED { format!("{key} {FORGED}") } else { format!("{key} no\n") }).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
        assert!(scratch.cache("binding-a").find(&one).is_ok(), "{name}: the control");
        (name, scratch)
    });
    assert!(grant(&caches.each_ref().map(|(name, scratch)| scratch.0.join(name)), "write"));
    for (name, scratch) in caches {
        let refused = scratch.cache("binding-a").find(&one).err().expect(name).message;
        assert!(refused.contains("one of its files carries an access control list"), "{name}: {refused}");
        assert!(scratch.cache("binding-a").store(&[goal("1 = 1", None)], r#"{"axioms":[]}"#).is_err() || name != ACCEPTED, "nothing is added to it");
    }
}

#[test]
fn carrying_keys_between_builds_reads_the_current_journals() {
    let scratch = Scratch::new();
    let mut keys = KeyMemo::default();
    let request = goal("True", None);
    {
        let first = scratch.cache("binding");
        first.store(std::slice::from_ref(&request), r#"{"axioms":[]}"#).unwrap();
        assert!(matches!(first.find(&request).unwrap(), Found::Accepted(_)));
        first.exchange_keys(&mut keys);
    }
    assert_eq!(keys.count, 1);
    scratch.cache("binding").store_refusal(&request, "later").unwrap();
    let second = scratch.cache("binding");
    second.exchange_keys(&mut keys);
    assert!(matches!(second.find(&request).unwrap(), Found::Refused(message) if message == "later"));
    second.exchange_keys(&mut keys);
    let third = scratch.cache("other");
    third.exchange_keys(&mut keys);
    assert!(matches!(third.find(&request).unwrap(), Found::Missing));
}
