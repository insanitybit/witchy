# Multi-file packages

A library whose `source` imports files of its own directory is published, fetched,
locked, reviewed and built as one release that covers every one of those files. This
page is the format's specification. [`../../coven/witchy2/tuf/release_files.wy`](../../coven/witchy2/tuf/release_files.wy)
reads it, and `coven/witchy2/tests/witchy_release.py` is an independent implementation
the witnesses compare with.

## The release

A release is a record (ASCII lines, then an empty line) followed by a body. Its digest is the
SHA-384 of the record followed by the body: what the owner signs through the index entry, what
the operator's snapshot fixes, what the lock pins and what every fetch verifies. There are two
formats, told apart by the first line.

```
witchy-package 1                 witchy-package 2
name NAME                        name NAME
version X.Y.Z                    version X.Y.Z
requires OTHER X.Y.Z   (0+)      requires OTHER X.Y.Z          (zero or more, sorted by name)
<empty line>                     entry PATH
<the one source file>            file PATH LENGTH sha384:HEX   (two or more, sorted by PATH's bytes)
                                 <empty line>
                                 <the files' bytes in the listed order, nothing between or after>
```

- **One file is format 1, two or more are format 2, always.** A package of one file packs to
  exactly the bytes it always did, so every existing digest, lock and signature stands. A
  format 2 record with fewer than two files is refused. So a set of files has one format.
- **One byte string per set of files.** Fixed field order, single spaces, one `\n` per line,
  lengths in decimal without leading zeros (at most 7 digits), lower-case hex, requirements
  sorted by name, files sorted by the bytes of their paths and listed once, a body that is
  exactly the listed lengths. Every reader parses the fields, writes the record again from
  them and refuses bytes that differ, so nothing is canonical by convention only.
- **The digest covers every file twice.** The body is hashed as part of the release, and each
  `file` line carries that file's length and SHA-384, which every reader checks against the
  body. The per-file digests are what a review and a policy line name; the whole digest is
  what is signed. A registry that changes one byte of one file fails the whole digest; one
  that also recomputes the registry's `digest` file fails the owner's signature (or, for an
  unsigned package, the lock); one that leaves the record's `file` line stale fails that line.
- **Never read as each other.** A format 1 body is one file whatever it contains (a body that
  looks like a listing is still one source). A format 2 record is refused by every reader
  written before it, by their own strict checks: Coven's upload and `inspect`
  (`invalid package requirement`) and Grimoire's record check
  (`not the record of NAME VERSION`), so nothing built with an old tool sees a new release.
  An old `coven fetch` run by hand copies the verified bytes (`package`, `source.wy`) and
  interprets nothing; old Grimoire then refuses them. An unknown `witchy-package N` is refused
  with "use a newer tool".
- **SHA-384 for the per-file digests** (the `witchy-2` suite's digest; recorded here as
  Coven's hash-choice note asks): the listing is inside the bytes the release digest covers,
  so its strength is bounded by that digest, and a second algorithm would add a second thing
  to check and no strength. The policy's pins are SHA-384 of the same file bytes, so a `file`
  line, a policy line and a review name one value.

## Paths

Every reader applies all of these, to every path, before it opens or creates anything:

- relative, `/`-separated, at most 8 components and 255 bytes, each component at most 64 bytes;
- a component is runs of `[a-z0-9_]` joined by single `.` or `-`: so no empty component, no
  `.` or `..`, no leading dot, no leading or trailing separator, no `\`, space, NUL, control
  or bidirectional character;
- **lower-case ASCII only.** Chosen over "NFC only": with ASCII there is no normalization
  form for a publisher's and a consumer's file system to disagree about, and with lower case
  no two paths collide on a case-insensitive volume. The cost is that a package of several
  files names them in lower case. Collision under case folding and NFC is also checked on its
  own, so the rule survives a later change of grammar;
- the entry and every imported file end in `.wy`. Any other file is data that a source embeds
  (`embed NAME = "PATH"`) or C code in the top-level `c/`, and must be UTF-8;
- no path twice, none out of order, and no file that is a directory of another (`a.wy` and
  `a.wy/b.wy`);
- 2 to 64 files (the compiler bundles at most 64 files into a program), each at most 1 MiB,
  and record plus body at most 1 MiB (the existing bound of a version).

## What is in a release

- **The entry and exactly what it reaches.** The entry is `[package].source`; its directory is
  the package's directory, so the entry is always a top-level path of the release. The other
  files are those reached through `import "relative.wy"` and `embed NAME = "relative"` lines,
  read as the compiler reads a source's header, resolved by text inside the package's directory.
  Text inside embedded data names no other file.
- **The package's C code.** Every file below `c/` beside the entry is in the release, except a
  `.wy` file that nothing imports: the compiler takes that whole directory, so no source has to
  name its files. They follow the path and size rules above, so a file named in upper case, a
  link or more than 1 MiB is refused when packing. Whoever builds the release must approve its C
  with `; c` in their policy ([C bindings](../../witchyc/docs/c-bindings.md)).
- **Every reader checks the same closure.** An import that leaves the directory (`..` above it,
  an absolute path), an import or embed of a file the release does not list, a listed
  file nothing imports or embeds (C code apart), an import of a file that is not a source, and an `import "@other"` of a package the record does not require are each refused,
  at pack time, on upload, on fetch and before staging. A release therefore builds from its
  own files only and holds nothing that is not compiled: no file that a review of the
  program's files would not show.
- **Tools from before embedded files and C code refuse a release that has either**, because it
  lists a path that is not `.wy`. A release with neither has the bytes it always had.
- **A build script is not run.** `coven pack` takes generated files as they are. Run
  `grimoire generate --check` before it ([build scripts](build-scripts.md)).
- **Never a test member.** `test.wy`, `tests/` and anything only they import are not in a
  release; an import of one from the entry's closure is refused.
- **No links at publish time.** `coven pack` and `publish` open the package's directory once
  and every file below it through its parent's handle, one component at a time, without
  following a symbolic link (`O_NOFOLLOW`); each must be a regular file with one name
  (`nlink == 1`) on the directory's device. A file is read once and the bytes read are the
  bytes hashed and packed. This now also holds for a package of one file.

## Who verifies what

| Reader | When | What |
|---|---|---|
| `coven pack` | publishing | reads the package's files, packs, then parses its own output |
| `coven stage`, `coven ci stage` | upload | parses the record and body before storing the candidate |
| `coven tuf seal`, `authorize`, `publish` | release | the release digest, the signatures and the approval that cover it |
| `coven tuf fetch` | fetch | the TUF chain, the release evidence and any pinned digest |
| `coven inspect` | by hand | the whole file parsed, with each file's digest |
| `grimoire lock`, `build`, `run`, `test`, `review` | every resolve | the fetched release against the lock's pins, then its files and requirements |
| compiler | build | a package's file imports nothing outside its entry's directory; each file is held to the policy by name and digest |

## Unpacking

`grimoire lock` verifies the release bytes and records the digests and requirements.
It can write the lock without also unpacking a compiler input tree. A build fetches
and verifies the locked releases again before handing any files to the compiler.

Grimoire unpacks both release formats into a new `files/` directory in its private temporary
tree for compilation. It creates each directory and file exclusively through its parent's descriptor and
writes the verified bytes returned by the release parser. Source files have mode 0400. The
generated package list points the compiler at this new tree. For format 1 the entry is
`source.wy`. The compiler uses the entry's directory as the package root.

## Review and policy

- The compiler names a package's entry `@NAME` and its other files `@NAME/PATH`, in a registry
  build and a checkout alike. `grimoire review` prints one capability line per file with a
  function `main` reaches and, for each package of several files, every file of its release
  with its size and digest, so a file with no reachable function is still shown.
- A policy holds the package file by file (what `--write-policy` drafts), or to one ceiling,
  `@NAME/: Allocator ; no unchecked ; digest sha384:D`. A line `@NAME:` covers the entry only:
  a package that grows from one file to several is refused (`@NAME/x.wy is in no line of the
  policy`) until its author writes lines for the new files.
- After an update, `review` names each file whose digest no longer matches its line. The
  build is refused until the policy does.
- **Every file of every locked release is pinned, whether or not `main` reaches it.** A
  file of constants alone (`pub let FACTOR = 6`) can change what a program does, so it
  needs a line too. `--write-policy` drafts a pinned `nothing` line for each such file, and
  `--accept` adds one. A new file that holds reached code still needs a line its reviewer writes.
- The digest of a file that embeds others covers those files too. A file that embeds nothing is
  pinned by its own SHA-384.
- `review --accept` re-pins digests and widens nothing.
