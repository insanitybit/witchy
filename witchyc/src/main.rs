use std::{env, fs, process::ExitCode};

const USAGE: &str = "usage: witchyc precompile-stdlib <--info|--image [--proofs]>\n       witchyc build-object FILE -o OBJECT\n       witchyc <build|wasm|wasm-checked|wasm-measure> FILE -o MODULE.wasm [--heap-pages=N] [--stack-bytes=N] [--profile=debug|release]\n       witchyc build FILE -o EXECUTABLE --target=<native|macos-arm64|linux-arm64|linux-x86-64> [--manifest=GRANTS.toml [--manifest-digest=SHA256|--reviewed-manifest-stdin]] [--measure] [--profile=debug|release]\n       witchyc build FILE -o MODULE.wasm --watch\n       witchyc build FILE -o MODULE.wasm --reviewed-input-key=KEY [--heap-pages=N] [--stack-bytes=N]\n       witchyc build-session FILE -o OUTPUT [--target=<native|macos-arm64|linux-arm64|linux-x86-64> [--manifest=GRANTS.toml]]\n       witchyc compiler-session PRIVATE_SOCKET\n       witchyc <wasm-effects|native-effects> [--check INSTANCE noalloc|noblock|nosuspend|noreentry] FILE\n       witchyc wasm-session-diagnostic FILE\n       witchyc wasm-session-trusted-generation-diagnostic FILE SDK_SHA256\n       witchyc wasm-session-body-interface-diagnostic FILE SDK_SHA256\n       witchyc wasm-toolchain-id ABSOLUTE_SDK_ROOT\n       witchyc wasm-ir FILE\n       witchyc emit-core FILE\n       witchyc emit-core --batch FILE...\n       witchyc wasm-check-package FILE\n       witchyc wasm-grants FILE DOCUMENT [--document-pin=sha384:HEX] [--document-base=DIR] [--print-input-key]\n       witchyc native-plan FILE MANIFEST [--manifest-digest=SHA256]\n       witchyc wasm-caps [--by-file|--json] FILE\n       witchyc wasm-caps <--policy|--repin> POLICY FILE\n       witchyc review <--show|--draft|--accept> [--frozen-packages] FILE\n       witchyc program-key FILE\n       witchyc <lex|syntax> FILE\nBuild emits direct core Wasm. The supported profile and host grants are documented in docs/wasm-cutover.md.";

#[global_allocator]
static HEAP: mimalloc::MiMalloc = mimalloc::MiMalloc;

fn is_native_target(argument: &str) -> bool {
    matches!(argument, "--target=native" | "--target=macos-arm64" | "--target=linux-arm64" | "--target=linux-x86-64")
}

struct NativeTestOptions<'a> {
    production: Option<witchy_two::compiler::NativeTestProduction<'a>>,
    inputs: Option<Vec<witchy_two::compiler::NativeTestInput<'a>>>,
    private: bool,
    manifest_snapshot: Option<&'a std::path::Path>,
    case_deadline: Option<u32>,
    frozen_packages: Option<(&'a std::path::Path, &'a std::path::Path)>,
    selection: witchy_two::compiler::NativeTestSelection<'a>,
}

fn native_test_options(options: &[String]) -> Result<NativeTestOptions<'_>, &'static str> {
    use std::path::Path;
    use witchy_two::compiler::{ChangeMode, NativeTestChanges, NativeTestInput, NativeTestProduction, NativeTestRejection, NativeTestSelection};

    let usage = "usage: witchyc native-package-tests TEST.wy OUTPUT [--run|--run-private [--project-manifest-snapshot FILE [--frozen-packages PROJECT SOURCE-LIST]] [--case-deadline-ms N] [--task-order SEED[:COUNT]|all:LIMIT|path:CHOICES] [--list | --proof DECLARATION | --reject FILE --expect CODE@LINE:COLUMN [--lemma NAME]] [--case ID|--filter GLOB] [--word CASE:SLOT=DECIMAL] [--bytes CASE:SLOT=HEX] [--fixture CASE:SLOT=NAME:HEX] [--read-dir CASE:SLOT=PATH] [--write-dir CASE:SLOT=PATH] [--clock CASE:SLOT=MS] [--results FILE [--explain-changes|--fresh] [--slowest N] [--request KEY|--request-before-executables KEY]]] [--library SOURCE | --production ENTRY [--production-grants DOCUMENT]]";
    let (mut run, mut entry, mut library, mut grants) = (false, None, None, None);
    let mut private = false;
    const CASE_DEADLINE_ERROR: &str = "the case deadline is a number of milliseconds from 25 to 4000";
    let mut manifest_snapshot = None;
    let mut case_deadline = None;
    let mut frozen_packages = None;
    let mut selection = NativeTestSelection::default();
    let (mut reject, mut expect, mut lemma) = (None, None, None);
    let (mut results, mut mode, mut request, mut slowest) = (None, None, None, None);
    let mut inputs = Vec::new();
    let mut options = options.iter().map(String::as_str);
    while let Some(option) = options.next() {
        match option {
            "--run" if !run => run = true,
            "--run-private" if !run => { run = true; private = true; }
            "--list" if !selection.list => selection.list = true,
            "--task-order" if selection.task_order.is_none() => {
                selection.task_order = Some(options.next().ok_or(usage)?.parse()?);
            }
            "--proof" if selection.proof.is_none() => selection.proof = Some(options.next().ok_or(usage)?),
            "--reject" if reject.is_none() => reject = Some(options.next().ok_or(usage)?),
            "--expect" if expect.is_none() => expect = Some(options.next().ok_or(usage)?),
            "--lemma" if lemma.is_none() => lemma = Some(options.next().ok_or(usage)?),
            "--case" if selection.case.is_none() && selection.filter.is_none() => {
                selection.case = Some(options.next().ok_or(usage)?);
            }
            "--filter" if selection.filter.is_none() && selection.case.is_none() => {
                selection.filter = Some(options.next().ok_or(usage)?);
            }
            "--project-manifest-snapshot" if manifest_snapshot.is_none() => manifest_snapshot = Some(Path::new(options.next().ok_or(usage)?)),
            "--frozen-packages" if frozen_packages.is_none() => {
                let author = Path::new(options.next().ok_or(usage)?);
                let sources = Path::new(options.next().ok_or(usage)?);
                frozen_packages = Some((author, sources));
            }
            "--production" if entry.is_none() && library.is_none() => entry = Some(Path::new(options.next().ok_or(usage)?)),
            "--library" if entry.is_none() && library.is_none() => library = Some(Path::new(options.next().ok_or(usage)?)),
            "--production-grants" if grants.is_none() => grants = Some(Path::new(options.next().ok_or(usage)?)),
            deadline if case_deadline.is_none() && (deadline == "--case-deadline-ms" || deadline.starts_with("--case-deadline-ms=")) => {
                let value = match deadline.strip_prefix("--case-deadline-ms=") {
                    Some(value) => value,
                    None => options.next().ok_or(CASE_DEADLINE_ERROR)?,
                };
                case_deadline = Some(value.parse().ok().filter(|ms| (25..=4000).contains(ms)).ok_or(CASE_DEADLINE_ERROR)?);
            }
            "--word" => inputs.push(NativeTestInput::Word(options.next().ok_or(usage)?)),
            "--bytes" => inputs.push(NativeTestInput::Bytes(options.next().ok_or(usage)?)),
            "--fixture" => inputs.push(NativeTestInput::Fixture(options.next().ok_or(usage)?)),
            "--read-dir" => inputs.push(NativeTestInput::ReadDir(options.next().ok_or(usage)?)),
            "--results" if results.is_none() => results = Some(Path::new(options.next().ok_or(usage)?)),
            "--request" | "--request-before-executables" if request.is_none() => {
                let key = options.next().filter(|key| witchy_two::compiler::is_native_test_request(key)).ok_or(usage)?;
                request = Some((key, option != "--request"));
            }
            "--explain-changes" if mode.is_none() => mode = Some(ChangeMode::Explain),
            "--fresh" if mode.is_none() => mode = Some(ChangeMode::Fresh),
            "--slowest" if slowest.is_none() => {
                slowest = Some(options.next().and_then(witchy_two::compiler::slowest_native_tests).ok_or("--slowest takes a number of tests from 1 to 10000")?);
            }
            "--clock" => inputs.push(NativeTestInput::Clock(options.next().ok_or(usage)?)),
            "--write-dir" => inputs.push(NativeTestInput::WriteDir(options.next().ok_or(usage)?)),
            _ => return Err(usage),
        }
    }
    match (reject, expect, lemma) {
        (Some(entry), Some(expect), lemma) if private && !selection.list && selection.proof.is_none() => {
            selection.rejection = Some(NativeTestRejection { entry, expect, lemma });
        }
        (None, None, None) => {}
        _ => return Err("use --reject FILE with --expect CODE@LINE:COLUMN and an optional --lemma NAME"),
    }
    if selection.task_order.is_some() && (!private || selection.list || selection.proof.is_some()
        || selection.rejection.is_some() || slowest.is_some() || mode == Some(ChangeMode::Explain))
    {
        return Err("--task-order needs a test run without --slowest or --explain-changes");
    }
    if slowest.is_some() && (selection.list || selection.proof.is_some() || selection.rejection.is_some()) {
        return Err("--slowest needs a run of the tests");
    }
    if ((mode.is_some() || request.is_some() || slowest.is_some()) && results.is_none()) || (results.is_some() && !private) { return Err(usage); }
    selection.changes = results.map(|results| NativeTestChanges { results, mode: mode.unwrap_or(ChangeMode::Skip), request, slowest });
    if selection.proof.is_some() && (!private || selection.list) { return Err(usage); }
    if (!run && !inputs.is_empty()) || (!private && (
        manifest_snapshot.is_some() || case_deadline.is_some() || selection.list || selection.case.is_some() || selection.filter.is_some()
    )) { return Err(usage); }
    if frozen_packages.is_some() && manifest_snapshot.is_none() { return Err(usage); }
    let production = if let Some(entry) = entry {
        Some(NativeTestProduction::Executable { entry, grants })
    } else {
        if grants.is_some() { return Err(usage); }
        library.map(NativeTestProduction::Library)
    };
    Ok(NativeTestOptions { production, inputs: run.then_some(inputs), private, manifest_snapshot, case_deadline, frozen_packages, selection })
}

fn main() -> ExitCode {
    // The front end recurses over the program's expressions and blocks. Its syntax limits bound
    // that, and this thread's stack is sized for them in any build: the main thread's 8 MiB was
    // not (a development build overflowed it on 60 nested calls).
    let started = std::time::Instant::now();
    match std::thread::Builder::new().name("witchyc".into()).stack_size(witchy_two::compiler::COMPILER_STACK).spawn(run) {
        Ok(compiler) => {
            let status = compiler.join().unwrap_or_else(|panic| std::panic::resume_unwind(panic));
            // `WITCHY_LOAN_TIMES=1`: the loan check's time per function, beside the whole check's and the run's.
            witchy_two::compiler::loan_time::report(started.elapsed());
            status
        }
        Err(error) => { eprintln!("cannot start compiler worker: {error}"); ExitCode::FAILURE }
    }
}
fn run() -> ExitCode {
    let mut args: Vec<_> = env::args().skip(1).collect();
    if args == ["precompile-stdlib", "--image"] || args == ["precompile-stdlib", "--image", "--proofs"] {
        use std::io::Write;
        return match witchy_two::compiler::standard_library_image(args.len() == 3)
            .and_then(|bytes| std::io::stdout().lock().write_all(&bytes).map_err(|error| error.to_string())) {
            Ok(()) => ExitCode::SUCCESS,
            Err(message) => { eprintln!("{message}"); ExitCode::FAILURE }
        };
    }
    witchy_two::compiler::install_standard_library(witchy_library_image::installed!());
    if args == ["precompile-stdlib", "--info"] {
        println!("{}", witchy_two::compiler::standard_library_info());
        return ExitCode::SUCCESS;
    }
    #[cfg(witchy_native_host)]
    if matches!(args.as_slice(), [arg] if arg == "__native-worker") {
        return match witchy_two::compiler::native_worker() {
            Ok(()) => ExitCode::SUCCESS,
            Err(_) => ExitCode::FAILURE,
        };
    }
    if matches!(args.as_slice(), [flag] if flag == "--help" || flag == "-h") {
        println!("{USAGE}");
        return ExitCode::SUCCESS;
    }
    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    if let [command, root] = args.as_slice() && command == "qualification-worker" {
        return match witchy_two::compiler::qualification_worker(root.as_ref()) {
            Ok(()) => ExitCode::SUCCESS,
            Err(error) => { eprintln!("{error}"); ExitCode::FAILURE }
        };
    }
    if let [command, socket] = args.as_slice() && command == "compiler-session" {
        return match witchy_two::compiler::serve(socket.as_ref()) {
            Ok(()) => ExitCode::SUCCESS, Err(e) => { eprintln!("{e}"); ExitCode::FAILURE }
        };
    }
    if let [command, input, flag, output] = args.as_slice() && command == "build-object" && flag == "-o" {
        return match witchy_two::compiler::build_object(input.as_ref(), output.as_ref()) {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => { eprintln!("{e}"); ExitCode::FAILURE }
        };
    }
    let profiles: Vec<_> = args.iter().filter_map(|arg| arg.strip_prefix("--profile=")).collect();
    if !profiles.is_empty() {
        if profiles.len() != 1 || !matches!(profiles[0], "debug" | "release")
            || !matches!(args.first().map(String::as_str), Some("build" | "wasm" | "wasm-checked" | "wasm-measure"))
            || args.iter().any(|arg| arg == "--watch")
        {
            eprintln!("--profile=debug or --profile=release is supported on direct builds");
            return ExitCode::FAILURE;
        }
        witchy_two::parser::configure_debug_build(profiles[0] == "debug");
        args.retain(|arg| !arg.starts_with("--profile="));
    }
    // Heap and frame sizes are built into each module.
    let mut heap = witchy_two::compiler::Heap::DEFAULT;
    let mut sized = false;
    let mut invalid = None;
    args.retain(|arg| {
        let (heap_pages, text) = if let Some(text) = arg.strip_prefix("--heap-pages=") { (true, text) }
            else if let Some(text) = arg.strip_prefix("--stack-bytes=") { (false, text) }
            else { return true };
        match text.parse::<u64>() {
            Ok(value) if value <= u32::MAX as u64 => {
                if heap_pages { heap.pages = value as u32; }
                else { heap.stack = value as u32; }
                sized = true;
            }
            _ => invalid = Some(arg.clone()),
        }
        false
    });
    if let Some(arg) = invalid { eprintln!("invalid size: {arg}"); return ExitCode::FAILURE; }
    if sized && let Err(error) = witchy_two::compiler::configure_heap(heap) { eprintln!("{error}"); return ExitCode::FAILURE; }
    // `--manifest=PATH` binds a checked launch manifest into a native executable
    // (docs/native-trusted-executables.md); once, and only on native builds.
    let manifests: Vec<String> = args.iter().filter_map(|arg| arg.strip_prefix("--manifest=")).map(str::to_owned).collect();
    if !manifests.is_empty() {
        let native = args.iter().any(|arg| is_native_target(arg));
        if manifests.len() != 1 || manifests[0].is_empty() || !native || !matches!(args.first().map(String::as_str), Some("build" | "build-session")) {
            eprintln!("--manifest=PATH is given once, on a native build or build-session (--target=native)");
            return ExitCode::FAILURE;
        }
        args.retain(|arg| !arg.starts_with("--manifest="));
    }
    let manifest = manifests.first().map(std::path::Path::new);
    if let [command, input, flag, output, target, rest @ ..] = args.as_slice()
        && command == "build" && flag == "-o" && is_native_target(target) && !input.starts_with('-')
    {
        let mut measure = false;
        let mut digest = None;
        let mut reviewed_stdin = false;
        let mut frozen_packages = false;
        for option in rest {
            match option.as_str() {
                "--measure" if !measure => measure = true,
                "--frozen-packages" if !frozen_packages => frozen_packages = true,
                "--reviewed-manifest-stdin" if manifest.is_some() && !reviewed_stdin && digest.is_none() => reviewed_stdin = true,
                flag if manifest.is_some() && digest.is_none() && !reviewed_stdin
                    && let Some(expected) = flag.strip_prefix("--manifest-digest=") => digest = Some(expected),
                _ => { eprintln!("{USAGE}"); return ExitCode::FAILURE; }
            }
        }
        if sized { eprintln!("{USAGE}"); return ExitCode::FAILURE; }
        let target = &target["--target=".len()..];
        #[cfg(witchy_native_host)]
        witchy_two::compiler::enable_native_worker();
        let result = if reviewed_stdin {
            witchy_two::compiler::build_native_reviewed_project(
                input.as_ref(), output.as_ref(), target, measure, manifest.unwrap(),
                std::io::stdin().lock(), frozen_packages,
            )
        } else {
            witchy_two::compiler::build_native_with_review(
                input.as_ref(), output.as_ref(), target, measure, manifest, digest, frozen_packages,
            )
        };
        return match result {
            Ok(()) => ExitCode::SUCCESS,
            Err(error) => { eprintln!("{error}"); ExitCode::FAILURE }
        };
    }
    if let [command, input, flag, output, watch] = args.as_slice()
        && command == "build" && flag == "-o" && watch == "--watch" && !input.starts_with('-') {
        return match witchy_two::compiler::watch_build(input.as_ref(), output.as_ref()) {
            Ok(()) => ExitCode::SUCCESS, Err(e) => { eprintln!("{e}"); ExitCode::FAILURE }
        };
    }
    if let [command, input, flag, output, target] = args.as_slice()
        && command == "build-session" && flag == "-o" && !input.starts_with('-')
        && let Some(target) = target.strip_prefix("--target=") {
        return match witchy_two::compiler::build_target_session(input.as_ref(), output.as_ref(), Some(target), manifest) {
            Ok(()) => ExitCode::SUCCESS, Err(e) => { eprintln!("{e}"); ExitCode::FAILURE }
        };
    }
    if let [command, input, flag, output] = args.as_slice()
        && command == "build-session" && flag == "-o" && !input.starts_with('-') {
        return match witchy_two::compiler::build_session(input.as_ref(), output.as_ref()) {
            Ok(()) => ExitCode::SUCCESS, Err(e) => { eprintln!("{e}"); ExitCode::FAILURE }
        };
    }
    if let [command, entry, root, out] = args.as_slice() && command == "package-test-consumer" {
        // The one command whose diagnostics a tool matches by their byte range.
        witchy_two::diagnostic::show_offsets(true);
        return match witchy_two::compiler::check_test_consumer(entry.as_ref(),root.as_ref(),out.as_ref()) {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => { eprintln!("{e}"); ExitCode::FAILURE }
        };
    }
    // `grimoire test` asks this first, from the project's directory: print what the last run of
    // the same request printed, if nothing it read has changed, or else the request's key.
    // Status 4 says the launcher still has the executables in the manifest to start.
    if let [command, results, request @ ..] = args.as_slice() && command == "native-tests-unchanged" {
        // An option that is not well formed is left for the run to refuse.
        let (slowest, request) = witchy_two::compiler::split_slowest_native_tests(request).unwrap_or_else(|| (None, request.to_vec()));
        return match witchy_two::compiler::native_test_request(&request) {
            Ok(key) => match witchy_two::compiler::unchanged_native_tests(results.as_ref(), &key, slowest) {
                Some((lines, executables)) => { print!("{lines}"); if executables { ExitCode::from(4) } else { ExitCode::SUCCESS } }
                None => { println!("{key}"); ExitCode::from(3) }
            },
            Err(error) => { eprintln!("{error}"); ExitCode::FAILURE }
        };
    }
    if let [command, entry, out, options @ ..] = args.as_slice() && command == "native-package-tests" {
        use witchy_two::compiler::NativeTestOutcome;
        let options = match native_test_options(options) {
            Ok(options) => options,
            Err(error) => { eprintln!("{error}"); return ExitCode::FAILURE; }
        };
        let result = if options.private {
            if options.selection.rejection.is_some() {
                witchy_two::diagnostic::show_offsets(true);
            }
            witchy_two::compiler::run_private_native_package_tests(
                entry.as_ref(), out.as_ref(), options.production, options.inputs.as_deref().unwrap_or_default(),
                options.manifest_snapshot,
                options.case_deadline,
                options.frozen_packages,
                options.selection,
            )
        } else {
            witchy_two::compiler::native_package_tests_with_inputs(
                entry.as_ref(), out.as_ref(), options.production, options.inputs.as_deref(),
            ).map(|_| NativeTestOutcome::Passed)
        };
        return match result {
            Ok(NativeTestOutcome::Passed) => ExitCode::SUCCESS,
            Ok(NativeTestOutcome::Failed) => ExitCode::FAILURE,
            Ok(NativeTestOutcome::NoMatches) => ExitCode::from(2),
            Err(error) => { eprintln!("{error}"); ExitCode::FAILURE }
        };
    }
    if let [command, entry, out, rest @ ..] = args.as_slice() && matches!(command.as_str(), "package-tests" | "package-tests-coverage") {
        let production = match rest {
            [] => None, [flag,path] if flag=="--production" => Some(std::path::Path::new(path)),
            _ => { eprintln!("expected --production ENTRY"); return ExitCode::FAILURE }
        };
        return match witchy_two::compiler::build_package_tests(entry.as_ref(), out.as_ref(), command.ends_with("-coverage"), production) {
            Ok(report) => { println!("{report}"); ExitCode::SUCCESS }
            Err(error) => { eprintln!("{error}"); ExitCode::FAILURE }
        };
    }
    if let [command, root, options @ ..] = args.as_slice()
        && command == "wasm-toolchain-id"
        && (options.is_empty() || options == ["--bootstrap-source"])
    {
        return match witchy_two::compiler::toolchain_identity(root.as_ref(), !options.is_empty()) {
            Ok(identity) => { println!("{identity}"); ExitCode::SUCCESS },
            Err(error) => { eprintln!("{error}"); ExitCode::FAILURE }
        };
    }
    if let [command, input, expected] = args.as_slice() && command == "wasm-session-body-interface-diagnostic" {
        return match witchy_two::compiler::diagnostic_body_interface_loop(input.as_ref(), expected) {
            Ok(()) => ExitCode::SUCCESS,
            Err(error) => { eprintln!("{error}"); ExitCode::FAILURE }
        };
    }
    if let [command, input, expected] = args.as_slice() && command == "wasm-session-trusted-generation-diagnostic" {
        return match witchy_two::compiler::diagnostic_trusted_generation_loop(input.as_ref(), expected) {
            Ok(()) => ExitCode::SUCCESS,
            Err(error) => { eprintln!("{error}"); ExitCode::FAILURE }
        };
    }
    if let [command, input] = args.as_slice() && command == "wasm-session-diagnostic" {
        return match witchy_two::compiler::diagnostic_loop(input.as_ref()) {
            Ok(()) => ExitCode::SUCCESS,
            Err(error) => { eprintln!("{error}"); ExitCode::FAILURE }
        };
    }
    if let [command, input, flag, output, checked] = args.as_slice()
        && command == "build" && flag == "-o" && !input.starts_with('-')
        && let Some(key) = checked.strip_prefix("--reviewed-input-key=")
    {
        return match witchy_two::compiler::build_with_reviewed_input_key(input.as_ref(), output.as_ref(), key) {
            Ok(()) => ExitCode::SUCCESS,
            Err(error) => { eprintln!("{error}"); ExitCode::FAILURE }
        };
    }
    if let [command, input, flag, output] = args.as_slice()
        && (command == "build" || command == "wasm" || command == "wasm-checked") && flag == "-o"
        && (command != "build" || !input.starts_with('-'))
    {
        let result = if command == "wasm-checked" {
            witchy_two::compiler::build_report(input.as_ref(), output.as_ref()).map(|report| println!("{report}"))
        } else {
            witchy_two::compiler::build(input.as_ref(), output.as_ref())
        };
        return match result {
            Ok(()) => ExitCode::SUCCESS,
            Err(error) => { eprintln!("{error}"); ExitCode::FAILURE }
        };
    }
    if let [command, input, flag, output] = args.as_slice()
        && command == "wasm-measure" && flag == "-o"
    {
        return match witchy_two::compiler::build_measured(input.as_ref(), output.as_ref()) {
            Ok(measurements) => { println!("{}", measurements.json()); ExitCode::SUCCESS },
            Err(error) => { eprintln!("{error}"); ExitCode::FAILURE }
        };
    }
    if let [command, input] = args.as_slice() && command == "program-key" {
        return match witchy_two::compiler::program_key(input.as_ref()) {
            Ok((key, target)) => { println!("{key}\n{target}"); ExitCode::SUCCESS }
            Err(error) => { eprintln!("{error}"); ExitCode::FAILURE }
        };
    }
    if let [command, input] = args.as_slice() && command == "wasm-check-package" {
        return match witchy_two::compiler::check_package(input.as_ref()) {
            Ok(()) => ExitCode::SUCCESS,
            Err(error) => { eprintln!("{error}"); ExitCode::FAILURE }
        };
    }
    // The program's authority: what `main` is granted and which functions can use what.
    if let [command, input] = args.as_slice() && command == "wasm-caps" {
        return match witchy_two::compiler::caps_file(input.as_ref()) {
            Ok(report) => { print!("{report}"); ExitCode::SUCCESS },
            Err(error) => { eprintln!("{error}"); ExitCode::FAILURE }
        };
    }
    if let [command, rest @ ..] = args.as_slice() && command == "native-effects" {
        let (input, check) = match rest {
            [input] => (input, None),
            [flag, name, promise, input] if flag == "--check" =>
                (input, Some((name.as_str(), promise.as_str()))),
            _ => { eprintln!("{USAGE}"); return ExitCode::FAILURE; }
        };
        return match witchy_two::compiler::native_effects_file(input.as_ref(), check) {
            Ok(report) => { print!("{report}"); ExitCode::SUCCESS },
            Err(error) => { eprintln!("{error}"); ExitCode::FAILURE }
        };
    }
    if let [command, flag, name, promise, input] = args.as_slice() && command == "wasm-effects" && flag == "--check" {
        return match witchy_two::compiler::check_effect(input.as_ref(), name, promise) {
            Ok(report) => { print!("{report}"); ExitCode::SUCCESS },
            Err(error) => { eprintln!("{error}"); ExitCode::FAILURE }
        };
    }
    if let [command, input] = args.as_slice() && command == "wasm-effects" {
        return match witchy_two::compiler::effects_file(input.as_ref()) {
            Ok(report) => { print!("{report}"); ExitCode::SUCCESS },
            Err(error) => { eprintln!("{error}"); ExitCode::FAILURE }
        };
    }
    // How each reachable function can stop the run with a trap.
    if let [command, input] = args.as_slice() && command == "wasm-traps" {
        return match witchy_two::compiler::traps_file(input.as_ref()) {
            Ok(report) => { print!("{report}"); ExitCode::SUCCESS },
            Err(error) => { eprintln!("{error}"); ExitCode::FAILURE }
        };
    }
    // A launch manifest checked against `main`: the plan a manifest-bound native executable embeds.
    if let [command, input, document, options @ ..] = args.as_slice() && command == "native-plan" {
        let digest = match options {
            [] => None,
            [option] if let Some(digest) = option.strip_prefix("--manifest-digest=") => Some(digest),
            _ => { eprintln!("{USAGE}"); return ExitCode::FAILURE; }
        };
        return match witchy_two::compiler::native_plan_file_with_digest(input.as_ref(), document.as_ref(), digest) {
            Ok(review) => { for line in review { println!("{line}"); } ExitCode::SUCCESS }
            Err(errors) => { for e in errors { eprintln!("error: {e}"); } ExitCode::FAILURE }
        };
    }
    // A grant document checked against `main`: the engine's flags on stdout, the review on stderr.
    if let [command, input, document, options @ ..] = args.as_slice() && command == "wasm-grants" {
        let mut print_key = false;
        let mut pin = None;
        let mut base = None;
        for option in options {
            if pin.is_none() && let Some(value) = option.strip_prefix("--document-pin=") {
                pin = Some(value);
            } else if base.is_none() && let Some(value) = option.strip_prefix("--document-base=") {
                base = Some(std::path::Path::new(value));
            } else if !print_key && option == "--print-input-key" {
                print_key = true;
            } else {
                eprintln!("{USAGE}");
                return ExitCode::FAILURE;
            }
        }
        return match witchy_two::compiler::grants_file_review(input.as_ref(), document.as_ref(), pin, base, print_key) {
            Ok((flags, review, warnings, key)) => {
                if let Some(key) = key { println!("input-key: {key}"); }
                for line in review { eprintln!("grant: {line}"); }
                for line in warnings { eprintln!("warning: {line}"); }
                for flag in flags { println!("{flag}"); }
                ExitCode::SUCCESS
            }
            Err(errors) => { for e in errors { eprintln!("error: {e}"); } ExitCode::FAILURE }
        };
    }
    // A native program and the policy beside it (docs/wasm-capabilities.md): exit 1 if it does
    // not fit. A draft or an accepted policy is printed for the caller to keep.
    if let [command, mode, rest @ ..] = args.as_slice() && command == "review" {
        use witchy_two::compiler::Review;
        let mode = match mode.as_str() { "--show" => Some(Review::Show), "--draft" => Some(Review::Draft), "--accept" => Some(Review::Accept), _ => None };
        let (frozen, input) = match rest {
            [input] => (false, Some(input)),
            [flag, input] if flag == "--frozen-packages" => (true, Some(input)),
            _ => (false, None),
        };
        let (Some(mode), Some(input)) = (mode, input) else { eprintln!("{USAGE}"); return ExitCode::from(2); };
        return match witchy_two::compiler::review(input.as_ref(), mode, frozen) {
            Ok((text, violations)) => {
                if mode != Review::Accept || violations.is_empty() { print!("{text}"); }
                for violation in &violations { eprintln!("{violation}"); }
                if violations.is_empty() { ExitCode::SUCCESS } else { ExitCode::FAILURE }
            }
            Err(error) => { eprintln!("{error}"); ExitCode::from(2) }
        };
    }
    // A program held to a per-file authority policy: exit 1 and the violations if it does not fit.
    if let [command, flag, policy, input] = args.as_slice() && command == "wasm-caps" && flag == "--policy" {
        return match witchy_two::compiler::caps_policy(policy.as_ref(), input.as_ref()) {
            Ok(violations) if violations.is_empty() => { println!("fits the policy"); ExitCode::SUCCESS },
            Ok(violations) => { for v in violations { println!("{v}"); } ExitCode::FAILURE },
            Err(error) => { eprintln!("{error}"); ExitCode::from(2) }
        };
    }
    // After reviewing a package's update: its `; digest` lines set to the code they cover now.
    if let [command, flag, policy, input] = args.as_slice() && command == "wasm-caps" && flag == "--repin" {
        return match witchy_two::compiler::caps_repin(policy.as_ref(), input.as_ref()) {
            Ok(changed) if changed.is_empty() => { println!("every digest is current"); ExitCode::SUCCESS },
            Ok(changed) => { for line in changed { println!("repinned {line}"); } ExitCode::SUCCESS },
            Err(error) => { eprintln!("{error}"); ExitCode::FAILURE }
        };
    }
    if let [command, flag, input] = args.as_slice() && command == "wasm-caps" && flag == "--draft-policy" {
        return match witchy_two::compiler::caps_draft_policy(input.as_ref()) {
            Ok(policy) => { print!("{policy}"); ExitCode::SUCCESS },
            Err(error) => { eprintln!("{error}"); ExitCode::FAILURE }
        };
    }
    if let [command, flag, input] = args.as_slice() && command == "wasm-caps" && flag == "--by-file" {
        return match witchy_two::compiler::caps_by_file(input.as_ref()) {
            Ok(report) => { print!("{report}"); ExitCode::SUCCESS },
            Err(error) => { eprintln!("{error}"); ExitCode::FAILURE }
        };
    }
    if let [command, flag, input] = args.as_slice() && command == "wasm-caps" && flag == "--json" {
        return match witchy_two::compiler::caps_json_file(input.as_ref()) {
            Ok(report) => { print!("{report}"); ExitCode::SUCCESS },
            Err(error) => { eprintln!("{error}"); ExitCode::FAILURE }
        };
    }
    // Whether a new version of a program can do more than the old one: exit 1 if it can.
    if let [command, old, new] = args.as_slice() && command == "wasm-caps-diff" {
        return match witchy_two::compiler::caps_diff_files(old.as_ref(), new.as_ref()) {
            Ok((report, widened)) => { print!("{report}"); if widened { ExitCode::FAILURE } else { ExitCode::SUCCESS } },
            Err(error) => { eprintln!("{error}"); ExitCode::from(2) }
        };
    }
    // The core form of each function for the Lean reference model (borrowck/README.md).
    // `--batch`: for each file in turn, `ok N` or `error N` on a line of its own, then the N
    // bytes the single-file form writes on standard output or standard error.
    if let [command, flag, inputs @ ..] = args.as_slice() && command == "emit-core" && flag == "--batch" {
        use std::io::Write;
        let mut out = std::io::stdout().lock();
        for input in inputs {
            let (status, text) = match witchy_two::compiler::emit_core_file(input.as_ref()) {
                Ok(core) => ("ok", core),
                Err(error) => ("error", error + "\n"),
            };
            if write!(out, "{status} {}\n{text}", text.len()).and_then(|()| out.flush()).is_err() {
                return ExitCode::FAILURE;
            }
        }
        return ExitCode::SUCCESS;
    }
    if let [command, input] = args.as_slice() && command == "emit-core" {
        return match witchy_two::compiler::emit_core_file(input.as_ref()) {
            Ok(core) => { print!("{core}"); ExitCode::SUCCESS },
            Err(error) => { eprintln!("{error}"); ExitCode::FAILURE }
        };
    }
    if let [command, input] = args.as_slice() && command == "wasm-ir" {
        return match witchy_two::compiler::inspect_file(input.as_ref()) {
            Ok(ir) => { println!("{ir}"); ExitCode::SUCCESS },
            Err(error) => { eprintln!("{error}"); ExitCode::FAILURE }
        };
    }
    if let [command, path] = args.as_slice() {
        if command == "lex" || command == "syntax" {
            let source = match fs::read_to_string(path) {
                Ok(source) => source,
                Err(error) => {
                    eprintln!("{path}: {error}");
                    return ExitCode::FAILURE;
                }
            };
            if command == "syntax" {
                return match witchy_two::parser::parse(&source) {
                    Ok(program) => {
                        println!(
                            "{} declarations parsed; not type-checked",
                            program.declarations.len()
                        );
                        ExitCode::SUCCESS
                    }
                    Err(error) => {
                        eprintln!(
                            "{path}:{}..{} {}: {}",
                            error.span.start, error.span.end, error.code, error.message
                        );
                        ExitCode::FAILURE
                    }
                };
            }
            return match witchy_two::lexer::lex(&source) {
                Ok(tokens) => {
                    for token in tokens {
                        println!("{}..{} {:?}", token.span.start, token.span.end, token.kind);
                    }
                    ExitCode::SUCCESS
                }
                Err(error) => {
                    eprintln!(
                        "{path}:{}..{} {}: {}",
                        error.span.start, error.span.end, error.code, error.message
                    );
                    ExitCode::FAILURE
                }
            };
        }
    }
    eprintln!("{USAGE}");
    ExitCode::FAILURE
}
