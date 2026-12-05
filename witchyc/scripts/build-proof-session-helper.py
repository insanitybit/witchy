#!/usr/bin/env python3
"""Build the bounded checker and optional trusted ready binding; never mutate/install an SDK."""
import argparse, fcntl, hashlib, json, os, re, shutil, signal, subprocess, sys, tempfile, time
from pathlib import Path

parser = argparse.ArgumentParser(description=__doc__)
parser.add_argument('--compiler', required=True, type=Path)
parser.add_argument('--sdk', required=True, type=Path)
destination = parser.add_mutually_exclusive_group(required=True)
destination.add_argument('--out', type=Path)
destination.add_argument('--reuse-binding', type=Path, help='reuse or atomically publish a local packed checker binding')
parser.add_argument('--sysroot', type=Path)
parser.add_argument('--mbx', type=Path, help='absolute path to MBX, defaults to mbx on PATH')
parser.add_argument('--rustc', type=Path, help='absolute path to rustc, defaults to rustc on PATH')
parser.add_argument('--full-sdk', action='store_true', help='retain the complete input SDK as the body checker runtime')
parser.add_argument('--body-interface', action='store_true', help='build the V2 body-interface checker and trusted operator ready binding')
parser.add_argument('--launch-free-gib', type=int, default=16, help='admitted host launch floor, minimum 10 GiB')
args = parser.parse_args()
fixed_header = args.body_interface and sys.platform == 'darwin' and not args.full_sdk
if args.launch_free_gib < 10: parser.error('launch floor must be at least 10 GiB')
repo = Path(__file__).resolve().parents[1]
for path in [args.compiler, args.sdk, args.out or args.reuse_binding] + ([args.sysroot] if args.sysroot else []):
    if not path.is_absolute(): parser.error('all paths must be absolute')
for name in ('mbx', 'rustc'):
    selected = getattr(args, name) or shutil.which(name)
    if not selected: parser.error(f'{name} is required')
    selected = Path(selected)
    if not selected.is_absolute(): parser.error(f'{name} path must be absolute')
    setattr(args, name, selected.resolve(strict=True))
compiler, sdk = args.compiler.resolve(strict=True), args.sdk.resolve(strict=True)
explicit_out = args.out.resolve() if args.out else None
output_base = (explicit_out.parent if explicit_out else args.reuse_binding.parent).resolve(strict=True)
output_scope = explicit_out or output_base
if output_scope.is_relative_to(sdk) or output_scope.is_relative_to(repo):
    parser.error('output must be outside SDK and source tree')
if args.reuse_binding and not fixed_header:
    parser.error('--reuse-binding requires the packed macOS checker')
cancel_signal = 0
def cancelled(signum, frame):
    global cancel_signal
    cancel_signal = signum
for signum in [signal.SIGINT, signal.SIGTERM]: signal.signal(signum, cancelled)
def check_cancel():
    if cancel_signal: raise KeyboardInterrupt('build cancelled: signal ' + str(cancel_signal))
env = dict(PATH='/usr/bin:/bin:/usr/sbin:/sbin', LEAN_PATH=str(sdk / 'lib/lean'), LEAN_CC='/usr/bin/clang')
def save():
    temporary = out / 'manifest.tmp'
    temporary.write_text(json.dumps(manifest, indent=2) + '\n')
    temporary.replace(out / 'manifest.json')
def digest(path):
    h, size = hashlib.sha256(), 0
    with path.open('rb') as stream:
        for block in iter(lambda: stream.read(65536), b''):
            size += len(block)
            if size > 2**30: raise RuntimeError('file pin exceeds 1 GiB')
            h.update(block)
    return h.hexdigest()
def bounded(path):
    with path.open('rb') as stream: data = stream.read(65537)
    if len(data) > 65536: raise RuntimeError('command output exceeds 64 KiB')
    return data

def run(argv, label, timeout=120):
    check_cancel()
    if shutil.disk_usage(out).free < args.launch_free_gib * 2**30: raise RuntimeError(f'{args.launch_free_gib} GiB launch floor')
    stdout, stderr = out / (label + '.stdout'), out / (label + '.stderr')
    row = dict(argv=list(map(str, argv)), label=label, environment=env.copy(), group_released=False)
    manifest['commands'].append(row); save()
    def attempt(action, kind):
        try: return action()
        except BaseException as error: row.setdefault(kind, []).append(repr(error))
    child, primary, start = None, None, time.monotonic()
    with stdout.open('xb') as output, stderr.open('xb') as errors:
        try:
            check_cancel(); row['spawn_outcome'] = 'unknown'; save()
            child = subprocess.Popen(row['argv'], cwd=out, env=env, stdin=subprocess.DEVNULL,
                                     stdout=output, stderr=errors, start_new_session=True)
            row.update(pid=child.pid, pgid=child.pid, spawn_outcome='owned'); save()
            check_cancel()
            while child.poll() is None:
                check_cancel()
                try: owned = os.getpgid(child.pid) == child.pid and os.getsid(child.pid) == child.pid
                except ProcessLookupError:
                    # macOS can remove process metadata before WNOHANG observes exit.
                    # Require our own child's exit status before treating this as completion.
                    try: child.wait(timeout=1)
                    except subprocess.TimeoutExpired: raise RuntimeError('child ownership unknown') from None
                    break
                if not owned: raise RuntimeError('child ownership unknown')
                if time.monotonic() - start > timeout: raise RuntimeError('command deadline')
                if shutil.disk_usage(out).free < 4 * 2**30: raise RuntimeError('4 GiB live disk floor')
                if max(stdout.stat().st_size, stderr.stat().st_size) > 65536: raise RuntimeError('command output bound')
                time.sleep(.02)
            if child.returncode != 0: raise RuntimeError('command failed: ' + label)
        except BaseException as error:
            primary = error; row['primary_error'] = repr(error)
            attempt(save, 'persistence_errors')
        finally:
            if child is not None:
                attempt(lambda: os.killpg(child.pid, signal.SIGKILL) if child.poll() is None else None, 'cleanup_errors')
                status = attempt(lambda: child.wait(timeout=5), 'cleanup_errors')
                row['seconds'] = time.monotonic() - start
                if status is not None: row['exit'] = status
                try: os.killpg(child.pid, 0)
                except ProcessLookupError: row['group_released'] = True
                except BaseException as error: row.setdefault('cleanup_errors', []).append(repr(error))
            attempt(save, 'persistence_errors')
    failures = {k: row[k] for k in ['primary_error', 'cleanup_errors', 'persistence_errors', 'pid'] if k in row}
    if row.get('cleanup_errors') or row.get('persistence_errors'):
        attempt(lambda: print(json.dumps(failures), file=sys.stderr), 'persistence_errors')
    if primary is not None: raise primary
    if row.get('cleanup_errors') or row.get('persistence_errors'): raise RuntimeError('command cleanup/persistence failed; claims retained')
    if shutil.disk_usage(out).free < 4 * 2**30: raise RuntimeError('4 GiB live disk floor')
    if not row['group_released']: raise RuntimeError('command group release unknown; reservation retained')
    result, errors = bounded(stdout), bounded(stderr)
    if row['exit'] != 0: raise RuntimeError('command failed: ' + label)
    return result.decode('utf-8')

sdk_identity_command = [compiler, 'wasm-toolchain-id', sdk]
sdk_identity_domain = 'witchy.scalar.lean-installation.v1'
# The local bootstrap builds the compiler before invoking this script.
if args.reuse_binding:
    sdk_identity_command.append('--bootstrap-source')
    sdk_identity_domain = 'witchy.scalar.lean-source-sdk.v1'

def identity(label):
    value = json.loads(run(sdk_identity_command, label))
    if set(value) != {'algorithm', 'domain', 'hex'} or value['algorithm'] != 'sha256' or value['domain'] != sdk_identity_domain:
        raise RuntimeError('unexpected SDK identity schema')
    if not isinstance(value['hex'], str) or not re.fullmatch('[0-9a-f]{64}', value['hex']): raise RuntimeError('invalid SDK digest')
    return value

def install_libraries(runtime):
    lib = runtime / 'lib/lean'
    lib.mkdir(parents=True, exist_ok=True)
    for file in (sdk / 'lib/lean').glob('*.dylib'):
        shutil.copyfile(file, lib / file.name)
    # Bundled libraries must resolve only adjacent @rpath libraries or system libraries.
    for file in lib.glob('*.dylib'):
        require_runtime_links(file, lib, False)
    return runtime


def require_runtime_links(file, lib, helper):
    paths = subprocess.check_output(['/usr/bin/otool','-L',file], text=True).splitlines()[1:]
    for row in paths:
        dep = row.strip().split(' (compatibility version')[0]
        if dep.startswith(('/usr/lib/','/System/Library/')): continue
        name = dep.removeprefix('@rpath/')
        if name == dep or '/' in name or not (lib / name).is_file():
            raise ValueError(f"unpackaged native dependency {dep}")
    commands = subprocess.check_output(['/usr/bin/otool','-l',file], text=True)
    rpaths = re.findall(r'cmd LC_RPATH\s+cmdsize \d+\s+path (.*?) \(offset', commands)
    if (helper and rpaths != [str(lib)]) or (not helper and any(r != '@loader_path' for r in rpaths)):
        raise ValueError(f"unexpected native search paths in {file}: {rpaths}")


helper_source = repo / ('tools/proof-session-body' if args.body_interface else 'tools/proof-session')
sources = [Path(__file__).resolve(), helper_source / 'Resident.lean',
           repo / 'tools/proof-session/native.rs', repo / 'src/compiler/proof_prelude.lean.in']
if args.body_interface:
    sources.append(repo / 'src/compiler/proof_audit.lean.in')
pins = {str(p.relative_to(repo)): digest(p) for p in sources}

def shared_cache_uuid():
    import ctypes, uuid
    cache_uuid = (ctypes.c_ubyte * 16)()
    query = ctypes.CDLL('/usr/lib/libSystem.B.dylib')._dyld_get_shared_cache_uuid
    query.argtypes = [ctypes.POINTER(ctypes.c_ubyte)]
    query.restype = ctypes.c_bool
    if not query(cache_uuid): raise RuntimeError('Darwin shared cache identity unavailable')
    return str(uuid.UUID(bytes=bytes(cache_uuid)))

def reuse_inputs():
    def tool(*argv):
        return subprocess.check_output(argv, env=env, text=True, timeout=20).strip()
    return dict(sources=pins, sdk_root=str(sdk),
                rustc=str(args.rustc), rustc_id=digest(args.rustc), rustc_version=tool(args.rustc, '-vV'),
                clang=tool('/usr/bin/clang', '--version'),
                sysroot=str(Path(args.sysroot or tool('/usr/bin/xcrun', '--show-sdk-path')).resolve()),
                deployment=tool('/usr/bin/sw_vers', '-productVersion'),
                abi=shared_cache_uuid())

def previous_generation(binding):
    try:
        text = binding.read_text()
        helper = Path(text.splitlines()[1].removeprefix('helper='))
        generation = helper.parent
        if (generation.parent.parent != binding.parent or helper.name != 'proof-session-helper'
                or generation.name != 'helper' or helper.resolve(strict=True) != helper
                or text != (generation / 'ready-binding.txt').read_text()):
            return None
        previous = json.loads((generation / 'manifest.json').read_text())
        if (previous['status'] != 'built-unqualified' or digest(helper) != previous['helper_sha256']
                or digest(binding) != previous['ready_binding_sha256']):
            return None
        return generation, previous
    except (OSError, ValueError, IndexError, KeyError, RuntimeError, TypeError):
        return None


def reusable(old, inputs):
    if old is None:
        return False
    generation, previous = old
    try:
        if previous['reuse_inputs'] != inputs:
            return False
        runtime = generation / 'runtime'
        identity = json.loads(subprocess.check_output(
            [compiler, 'wasm-toolchain-id', runtime], env=env, text=True, timeout=20))
        if identity != dict(algorithm='sha256', domain='witchy.scalar.packed-imports.v1',
                            hex=previous['runtime_sha256']):
            return False
        sdk_identity = json.loads(subprocess.check_output(
            sdk_identity_command, env=env, text=True, timeout=20))
        return sdk_identity == previous['sdk_identity']
    except (OSError, ValueError, IndexError, KeyError, RuntimeError, TypeError, subprocess.SubprocessError):
        return False

def module_inputs(sdk_identity, abi):
    return dict(sdk=sdk_identity, abi=abi, packing_source=pins[str(sources[1].relative_to(repo))])


def reuse_modules(old, runtime, inputs):
    if old is None:
        return False
    generation, previous = old
    if previous.get('module_inputs') != inputs:
        return False
    source = generation / 'runtime/fixed-header.modules'
    destination = runtime / source.name
    try:
        shutil.copyfile(source, destination)
        if digest(destination) == previous['modules_sha256']:
            return True
    except (OSError, RuntimeError, KeyError):
        pass
    destination.unlink(missing_ok=True)
    return False


inputs = None
old = None
if args.reuse_binding:
    binding = output_base / args.reuse_binding.name
    # A second bootstrap waits for the generation already being prepared.
    lock = (output_base / 'bootstrap.lock').open('a')
    fcntl.flock(lock, fcntl.LOCK_EX)
    check_cancel()
    inputs = reuse_inputs()
    old = previous_generation(binding)
    if reusable(old, inputs):
        print(binding)
        sys.exit(0)
if shutil.disk_usage(output_base).free < args.launch_free_gib * 2**30:
    parser.error(f'{args.launch_free_gib} GiB launch floor')
out = explicit_out or Path(tempfile.mkdtemp(prefix='checker.', dir=output_base)) / 'helper'
out.mkdir(mode=0o700)  # Fresh only: no overwrite, recovery, cleanup, or SDK preparation.
manifest = dict(schema='witchy.native-helper.build.diagnostic.v1', status='running', verified_immutable=False,
                sdk_root=str(sdk), commands=[], compiler=str(compiler), admission=False,
                helper_mode='BODY_INTERFACE_REUSE_DIAGNOSTIC' if args.body_interface else 'UNSEALED_DIAGNOSTIC')
try:
    if args.body_interface:
        shutil.copyfile(sources[-1], out / 'proof_audit.lean.in')
    compiler_pin = digest(compiler)
    manifest.update(source_sha256=pins, compiler_sha256=compiler_pin); save()
    sdk_id = identity('sdk-A'); manifest['sdk_identity_a'] = sdk_id; save()
    shutil.copyfile(sources[1], out / 'Resident.lean')
    shutil.copyfile(sources[2], out / 'native.rs')
    if args.sysroot:
        sysroot = args.sysroot.resolve(strict=True)
    else:
        sysroot = Path(run(['/usr/bin/xcrun', '--show-sdk-path'], 'system-headers', 10).strip())
    if not sysroot.is_absolute() or not sysroot.is_dir(): raise RuntimeError('system header root unavailable')
    deployment = run(['/usr/bin/sw_vers', '-productVersion'], 'host-deployment', 10).strip()
    if not re.fullmatch(r'\d+(\.\d+){1,2}', deployment): raise RuntimeError('host deployment version refused')
    env['MACOSX_DEPLOYMENT_TARGET'] = deployment
    run([sdk / 'bin/lean', '--trust=0', '--threads=1', '--memory=2048', '-c', out / 'Resident.c',
         '-o', out / 'Resident.olean', out / 'Resident.lean'], 'lean-C')
    declarations = (out / 'Resident.c').read_text()
    signatures = ['lean_object* witchy_resident_deadline(uint32_t);',
                  'LEAN_EXPORT lean_object* witchy_resident_main(lean_object*, lean_object*, lean_object*);']
    if args.body_interface:
        signatures.extend(['uint8_t witchy_use_fixed_header();',
                           'LEAN_EXPORT lean_object* witchy_save_header(lean_object*, lean_object*, uint8_t);'])
    if any(signature not in declarations for signature in signatures):
        raise RuntimeError('Lean generated an unsupported helper ABI')
    helper = out / 'proof-session-helper'
    runtime = install_libraries(out / 'runtime') if fixed_header else sdk
    rust_options = []
    if args.body_interface: rust_options.extend(['--cfg', 'witchy_body'])
    if fixed_header:
        abi = shared_cache_uuid()
        env['WITCHY_FIXED_HEADER'] = abi
        manifest['os_shared_cache_uuid'] = abi
    # The Rust adapter uses the Lean 4.36 64-bit mimalloc object ABI.
    version = run([sdk / 'bin/lean', '--version'], 'lean-version', 10).strip()
    headers = {'lean.h': 'dbccdab3a0036f41494f22762adce633875e34cf8f6f7cfa2186175b0e964aa4',
               'config.h': 'e1abf0687bccdf7496ec031aa6a958aff29c8e7141ff32b62e90934fbe929873'}
    if (not version.startswith('Lean (version 4.36.0,') or
        any(digest(sdk / 'include/lean' / name) != expected for name, expected in headers.items())):
        raise RuntimeError('unsupported Lean runtime ABI')
    run([args.mbx, 'exec', '--project-root', repo, args.rustc, '--edition=2024', '--crate-type=lib',
         '--emit=obj', '-Copt-level=2', '-Cpanic=abort', *rust_options, out / 'native.rs', '-o', out / 'native.o'], 'native-rust')
    run([sdk / 'bin/leanc', '-O2', '-leanshared', '-Wl,-rpath,' + str(runtime / 'lib/lean'), '-L', sdk / 'lib',
         '-isysroot', sysroot, '-o', helper, out / 'Resident.c', out / 'native.o'], 'native-link')
    if fixed_header:
        image_inputs = module_inputs(sdk_id, abi)
        reused_modules = reuse_modules(old, runtime, image_inputs)
        action = '--reuse-fixed-modules' if reused_modules else '--install-fixed-header'
        run([helper, action, sdk, runtime / 'fixed-header.snap'], 'fixed-import-image')
        manifest.update(module_inputs=image_inputs, reused_modules=reused_modules,
                        modules_sha256=digest(runtime / 'fixed-header.modules'))
    sdk_after = identity('sdk-B'); manifest['sdk_identity_b'] = sdk_after; save()
    if sdk_after != sdk_id: raise RuntimeError('SDK changed during helper build')
    if digest(compiler) != compiler_pin or {str(p.relative_to(repo)): digest(p) for p in sources} != pins:
        raise RuntimeError('compiler or helper source changed during build')
    check_cancel()
    if fixed_header:
        require_runtime_links(helper, runtime / 'lib/lean', True)
        (runtime / 'fixed-header.chunked-v1').touch(exist_ok=False)
        runtime_pin = json.loads(run([compiler, 'wasm-toolchain-id', runtime], 'runtime-identity'))
        if runtime_pin['domain'] != 'witchy.scalar.packed-imports.v1':
            raise RuntimeError('unexpected packed runtime identity domain')
        runtime_id = runtime_pin['hex']
        manifest.update(runtime=str(runtime), runtime_sha256=runtime_id)
    else:
        runtime_id = sdk_id['hex']
    if args.body_interface:
        # Operator-controlled build provenance, not a signature or an immutable capability.
        source_id = hashlib.sha256(sources[1].read_bytes() + b'\0' + sources[2].read_bytes() + b'\0' + sources[-1].read_bytes()).hexdigest()
        fields = ['witchy.ready-toolchain.v1', 'helper=' + str(helper), 'helper_sha256=' + digest(helper),
                  'sdk=' + str(runtime), 'sdk_sha256=' + runtime_id, 'helper_mode=body-interface-v2',
                  'source_sha256=' + source_id, 'trust_policy=selected_readonly_generation_no_concurrent_mutation']
        if fixed_header:
            fields[0] = 'witchy.ready-toolchain.v2'
            fields.append('darwin_shared_cache_uuid=' + abi)
        if any('\n' in field or '\r' in field for field in fields): raise RuntimeError('binding path contains newline')
        with (out / 'ready-binding.txt').open('x') as record: record.write('\n'.join(fields) + '\n')
        manifest['ready_binding'] = str(out / 'ready-binding.txt')
    manifest.update(status='built-unqualified', sdk_identity=sdk_id, helper_sha256=digest(helper),
                    generated_source_sha256=digest(out / 'Resident.lean'), system_headers=str(sysroot), deployment=deployment)
except BaseException as error:
    manifest.update(status='failed', error=repr(error)); raise
finally:
    primary = sys.exc_info()[1]
    try: save()
    except BaseException as secondary:
        manifest.setdefault('persistence_errors', []).append(repr(secondary))
        try: print('manifest persistence failure: ' + repr(secondary) + '; primary: ' + repr(primary), file=sys.stderr)
        except BaseException as error: manifest['persistence_errors'].append(repr(error))
        if primary is None: raise

if args.reuse_binding:
    check_cancel()
    if (inputs != reuse_inputs() or str(sysroot.resolve()) != inputs['sysroot']
            or deployment != inputs['deployment'] or abi != inputs['abi']):
        raise RuntimeError('checker inputs changed during bootstrap')
    manifest.update(reuse_inputs=inputs, ready_binding_sha256=digest(out / 'ready-binding.txt'))
    save()
    temporary = out.parent / 'ready-binding.txt'
    shutil.copyfile(out / 'ready-binding.txt', temporary)
    temporary.replace(binding)
    print(binding)
