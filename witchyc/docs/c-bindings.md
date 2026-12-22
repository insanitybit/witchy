# C bindings

A package can call C code it ships, as Go's cgo packages and Rust's `-sys` crates do. SQLite is the first such package (`packages/sqlite3`). The runtime knows nothing of any of them. See design-native-runtime.md, step 6.

## Declaring a C function

```
trusted extern fn witchy_sqlite3_step(statement: U64) -> U64
pub trusted extern fn adder_sum(bytes: &[U8]) -> U64
```

- **No body.** The function's code is C, in its package's `c/` directory. The parser gives it a body that passes its parameters to the C symbol of the same name.
- **`trusted` marks the boundary.** Nothing the compiler proves holds inside C code. Grep for `trusted extern` to find every place a program leaves Witchy's checks.
- **Only in a package.** A file outside a package (one reached through `import "@name"`) may not declare one.
- **Parameters:** unsigned integers, `I64`, `Bool`, `&[U8]`, `&mut [U8]` and `&Dir<…>`.
- **Result:** an unsigned integer, `I64`, `Bool` or nothing.
- **No type parameters, and it never pauses.** A C call runs on the calling thread and does not take the runtime lock.
- **Native targets only.** A Wasm build that calls one is refused (W0403).
- **No process initializers or finalizers.** Code may run only when its declared function is called. C constructor, destructor and equivalent initializer sections are refused because they would run before the native sandbox.

## The C side

Every parameter and the result is a 64-bit word: `uint64_t` or `int64_t`.

| Witchy | C |
|---|---|
| `U8` … `U64`, `Bool` | `uint64_t` (a narrow result is masked to its type) |
| `I64` | `int64_t` |
| `&[U8]` | `const uint8_t *bytes, uint64_t length` |
| `&mut [U8]` | `uint8_t *bytes, uint64_t length` |
| `&Dir<…>` | `uint64_t handle` |

- **Slices are borrowed for the call only.** C code must not keep a pointer after it returns.
- **Handles stay in C.** Code that hands out handles (connections, statements) should check them on every use, as `packages/sqlite3/c/shim.c` does with an index and a generation. Witchy code can copy a `U64`, so a closed or forged handle must be refused, not dereferenced.

### Directories

The runtime exports one function for C code:

```c
int64_t witchy_dir_descriptor(uint64_t handle, uint64_t writable);
```

It returns a new descriptor for the directory a `&Dir<…>` names, which the caller must close, or -1. Pass `writable` for a `Dir<Write>`. A directory that is not writable refuses it. The sandbox already confines the process to the directories it was granted, so C code reaches no others, whatever paths it tries. On macOS that is the Seatbelt profile, which `[launch] seatbelt = false` turns off: C code can then reach everything its user can. So it can on either system in a program granted `Exec` whose manifest says `sandbox = false`.

### Standard streams

Descriptors 0, 1 and 2 stay in use for the whole run. A stream the run was not granted is the null device, read-only, as Rust's standard library arranges at startup. Files that C code opens therefore never land on a standard number.

## Building

When a native program calls a C function, the compiler does this for each package whose declaration the program reaches:

1. Compiles every `c/*.c` file with the system C compiler (`/usr/bin/clang` on macOS, `cc` on Linux), as `-c -O2 -fPIC -I c/`.
2. Adds preprocessor definitions in `c/flags`, one per line. An entry is `-DNAME`, `-DNAME=123`,
   or `-UNAME`, where `NAME` uses uppercase ASCII, digits and underscores. Lines starting with
   `#` are comments. Other compiler options are refused: packages cannot load compiler plugins,
   select other inputs, or change the build phases.
3. Links them after selecting the runtime object, then gives their runtime imports a second
   archive pass. On Linux it adds `-lm -lpthread -ldl`.

Each build compiles the C again. An installer that builds several programs may
name a directory in `WITCHY_C_OBJECTS`, and they then share the objects: each is
compiled once, and checked again by every build that takes it. The directory
must be absolute and private to its owner. An object is known by the package's
files alone, so use a new directory for each installation, as
`coven/install-native` does. It must not outlive a change of the C compiler or
the system's headers.

The C compiler runs confined. It reads the system toolchain and the package's own
staged `c/` tree, writes a private directory, and has no network. An `#include`, `#embed`
or `.incbin` of any other file fails. The caller's environment, `CPATH` for instance, does
not reach it. macOS uses `sandbox-exec`. Linux needs Landlock from Linux 6.2 or later, and
the system's `/usr/bin/cc`. Where neither works, a program with package C code is refused.

Nothing in a policy's capability list describes C, so the line of a package that has a
`c/` tree in the build says so with `; c`:

```text
@sqlite3: Dir<Write> ; c ; digest sha384:...
```

A build without the flag is refused, and so is one where the flag's package has no C code.
A package that declares a `trusted extern fn` has C code whatever its `c/` holds: with no file
behind it, the declaration calls the system library's function of that name.
`witchyc review --draft` writes the flag. `--accept` never adds it.

Compiled objects stay in the build's private staging directory and are not reused from a shared
cache. The linker is made to select the Witchy runtime entrypoint, and package objects may not
define `main`. Object validation refuses executable initializer section types regardless of their
names.

The flag trusts the package with everything the program has. C code shares the program's memory,
files and network, whatever capabilities the line lists.

A Coven release carries the package's `c/` tree, and the consumer's policy approves it the same
way. A release holds at most 1 MiB, so `@sqlite3`, whose C is 9 MB, is used from a checkout.

A `.wy` module under `c/` keeps its own policy entry, just like a module in any other
directory. An empty `c/` or one containing only Witchy sources leaves the package entry
digest unchanged. Checkout and frozen release review use the same rule.

When `c/` contains any other file, the package entry digest also covers the entire tree,
including any `.wy` files there. The compiler snapshots the tree before checking and
compiles that snapshot. It links C code only from packages whose external declarations
the program reaches. Changing a header or a flag requires a new review. If the tree
changes during the build, the compiler refuses publication.

## SQLite

`packages/sqlite3` vendors the SQLite amalgamation (`c/sqlite3.c`, `c/sqlite3.h`, 3.51.3). `c/shim.c` exposes connections (`open`, `open_existing`, `open_read`, `busy_timeout`, `in_transaction`), statements, binding by index (with `parameter_count` and `parameter_name` to bind by name), stepping and columns behind checked handles. `sqlite3.wy` wraps those as `Database` and `Statement`. Coven's staging workers use it (`coven/witchy2/sqlite_transaction.wy`).

```
import "@sqlite3"

fn main(dir: Dir<Write>, out: Console<Write>):
    ...
    let db = sqlite3.Database.open(&dir, "notes.db".as_bytes())?
    db.execute("CREATE TABLE IF NOT EXISTS notes(body TEXT)".as_bytes())?
    let insert = db.prepare("INSERT INTO notes(body) VALUES (?1)".as_bytes())?
    insert.bind_text(1, "hello".as_bytes())?
    insert.step()?
    insert.finalize()?
    db.close()?
```

- **Files:** SQLite opens files through a VFS that wraps the unix VFS. It refuses any path that is not a single file name directly in the directory of an open connection, or of the one being opened. That covers the database and its `-journal`, `-wal` and `-shm` files. Temporary data stays in memory (`SQLITE_TEMP_STORE=3`), `ATTACH` is disabled, and extensions cannot be loaded.
- **Access rules:** SQLite itself enforces none. An application that wants per-table rules enforces them in its own code, or adds SQLite's authorizer to the shim.
- **System calls:** on Linux, a program that links package C code is allowed the few extra calls a C library such as SQLite makes (`fchmod`, `fallocate`, `faccessat`, `fchown`, `readlinkat`, `geteuid`, `getegid`). On x86-64 that includes the older calls glibc's plain wrappers still make there (`stat`, `lstat`, `access`, `dup2`, `rename`, `mkdir`, `rmdir`, `unlink`, `readlink`), which do nothing the `*at` calls cannot. Landlock bounds which files all of them reach. Anything else the seccomp filter does not list fails with `EPERM`.
- **Threads:** SQLite is built serialized (`SQLITE_THREADSAFE=1`), and the handle table has its own lock.
