#!/usr/bin/env python3
"""Compare the compiler's loan verdicts with the Lean reference model's (OWNERSHIP-DESIGN §9).

For every program given, `witchyc emit-core` writes each function of the program's own files in
the core language of `borrowck/` with the compiler's verdict beside it, or says why the function
is outside the model. The model's checker (`witchy-borrowck`) then checks the core, and each
function lands in one category:

  agree-accept, agree-refuse
  compiler-accepts-model-refuses   the model is stricter here, or the compiler has a hole
  compiler-refuses-model-accepts   the compiler is stricter here, or the model is too weak
  outside: REASON                  emit-core left the function out (a fixed list of reasons)
  not-checked                      the compiler stopped before the function's body
  emit-error                       the model could not read what emit-core wrote: a bug

Disagreements and emit errors fail the run unless the allowlist names them, each with its
justification. An allowlist entry that no longer occurs among the programs run fails it too.

  core-compare.py [--witchyc BIN] [--checker BIN] [--allow FILE] [--jobs N] [--cache DIR] [--list CATEGORY] PATH...

A PATH is a `.wy` file or a directory searched for them. See borrowck/README.md.
"""
import argparse
import collections
import concurrent.futures
import hashlib
import json
import os
import re
import subprocess
import sys
import tempfile

HERE = os.path.dirname(os.path.abspath(__file__))
WITCHYC_DIR = os.path.dirname(HERE)
DISAGREE = ("compiler-accepts-model-refuses", "compiler-refuses-model-accepts", "emit-error")

# Compiler refusals that are not about loans: a function refused for one of these is outside the
# comparison (`outside: compiler refusal not about loans (KIND)`). Anything not matched here is
# taken as a loan refusal, so a new kind of refusal shows up as a disagreement, not as agreement.
NOT_LOANS = [
    (r"scalar expression type mismatch|type mismatch|mismatched types|integer literal exceeds|truncating conversion|is not a brand|does not implement|does not exist|gives `[^`]*` as its `Item`|unknown name|unknown variant|expected .* found", "types"),
    (r"is private to the module|is declared in a file this one does not import|this type or trait is private|in a file this one does not import|is offered only to the files of its own package", "visibility"),
    (r"is `!Move`|`!Move`:|disposed of where its scope ends, in place", "values that never move"),
    (r"sealed type|a type with an invariant|of a sealed type|inside a sealed type", "sealed types and invariants"),
    (r"proofs, assertions and guards|loop invariants require|a function with a contract|contract speaks of memory|memory contract|`requires`|`ensures`", "proofs and contracts"),
    (r"is not a type argument", "type arguments"),
    (r"duplicate or shadowed local|duplicate match arm|function can fall through|a function is at most", "program form"),
    (r"capability", "capabilities"),
    (r"assignment requires a mutable root|declared with `let mut`|bound without `mut`", "mutability"),
    (r"a value with no name owns something|makes a value with no name that owns something", "disposal of a value with no name"),
    (r"implementation is not general enough|function value|function type", "function types"),
    (r"this `Result` is dropped|`Cell<T>`|which is not copied", "use of a value's type"),
    (r"still holds an owner when it goes out of scope", "owners left at a scope's end"),
    (r"`\*` of what a call gives is read as a whole `let` value", "expression form"),
]

FUNCTION = re.compile(r"^;; function (\S+) (core|outside)=(\S+)(?: \((.*)\))? compiler=(\S+)(?: (.*))?$")
VERDICT = re.compile(r"^(\S+): (accepted|refused: (.*))$")


def programs(paths):
    found = []
    for path in paths:
        if os.path.isdir(path):
            for root, dirs, files in os.walk(path):
                dirs.sort()
                found.extend(os.path.join(root, f) for f in sorted(files) if f.endswith(".wy"))
        else:
            found.append(path)
    return found


def shown(path):
    path = os.path.abspath(path)
    if path.startswith(WITCHYC_DIR + os.sep):
        return os.path.relpath(path, WITCHYC_DIR)
    return path


# Checker results kept across runs (`--cache`). The model's verdicts depend only on the
# checker and the core it reads, and most compiler changes leave a program's core as it was.
CACHE = None
# Programs a `witchyc emit-core --batch` process reads: enough to make its start-up cost small.
BATCH = 16
_checker_digests = {}


def checker_digest(checker):
    if checker not in _checker_digests:
        with open(checker, "rb") as f:
            _checker_digests[checker] = hashlib.file_digest(f, "sha256").hexdigest()
    return _checker_digests[checker]


def split_verdicts(output, paths):
    """Main.lean labels each file in order. Accept only complete, unambiguous frames."""
    groups = []
    for line in output.splitlines(keepends=True):
        if line.startswith("== "):
            if len(groups) >= len(paths) or line != f"== {paths[len(groups)]}\n":
                return None
            groups.append([])
        elif groups and line.endswith("\n") and VERDICT.match(line):
            groups[-1].append(line)
        else:
            return None
    if len(groups) == len(paths) and all(groups):
        return ["".join(group) for group in groups]


def check_files(paths, checker):
    """Only a clean multi-file run has a status for every file. Retry separately otherwise."""
    if len(paths) > 1:
        try:
            batch = subprocess.run([checker, *paths], capture_output=True, text=True, timeout=300)
        except subprocess.TimeoutExpired:
            pass
        else:
            if batch.returncode == 0 and not batch.stderr:
                parts = split_verdicts(batch.stdout, paths)
                if parts is not None:
                    return [subprocess.CompletedProcess([checker, path], 0, part, "")
                            for path, part in zip(paths, parts)]
    return [subprocess.run([checker, path], capture_output=True, text=True, timeout=300) for path in paths]


def check_cores(cores, checker):
    """One verdict per input, even when only part of a batch needs checking."""
    results, missing = {}, {}
    for i, core in cores.items():
        entry = None
        if CACHE:
            key = hashlib.sha256(b"witchy.borrowck-verdict.v1\0" + checker_digest(checker).encode()
                                 + b"\0" + core.encode()).hexdigest()
            entry = os.path.join(CACHE, key[:2], key)
            try:
                with open(entry) as f:
                    kept = json.load(f)
                results[i] = subprocess.CompletedProcess([checker], kept["returncode"], kept["stdout"], kept["stderr"])
                continue
            except (OSError, ValueError, KeyError):
                pass
        missing[i] = entry
    if not missing:
        return results

    with tempfile.TemporaryDirectory(prefix="witchy-borrowck-") as directory:
        paths = []
        for i in missing:
            paths.append(os.path.join(directory, f"{i}.core"))
            with open(paths[-1], "w") as f:
                f.write(cores[i])
        for (i, entry), checked in zip(missing.items(), check_files(paths, checker), strict=True):
            results[i] = checked
            if entry and checked.returncode == 0:
                os.makedirs(os.path.dirname(entry), mode=0o700, exist_ok=True)
                with tempfile.NamedTemporaryFile("w", dir=os.path.dirname(entry), delete=False) as f:
                    json.dump({"returncode": checked.returncode, "stdout": checked.stdout, "stderr": checked.stderr}, f)
                os.replace(f.name, entry)
    return results


def emit_batch(paths, witchyc):
    """`witchyc emit-core FILE`'s result for each of `paths`, from one `--batch` process. A
    file the batch did not report (it crashed or ran out of time) is emitted on its own."""
    found = {}
    try:
        batch = subprocess.run([witchyc, "emit-core", "--batch", *paths], capture_output=True, timeout=300)
        out, at = batch.stdout, 0
        for path in paths:
            end = out.find(b"\n", at)
            header = out[at:end].split(b" ") if end >= 0 else []
            if len(header) != 2 or header[0] not in (b"ok", b"error") or not header[1].isdigit():
                break
            status, size = header[0], int(header[1])
            if end + 1 + size > len(out):
                break
            text = out[end + 1:end + 1 + size].decode()
            at = end + 1 + size
            found[path] = subprocess.CompletedProcess([witchyc, "emit-core", path], 0 if status == b"ok" else 1,
                                                      text if status == b"ok" else "", "" if status == b"ok" else text)
    except subprocess.TimeoutExpired:
        pass
    return {path: found[path] if path in found else emit(path, witchyc) for path in paths}


def emit(path, witchyc):
    """`witchyc emit-core FILE`, or None when it ran out of time."""
    try:
        return subprocess.run([witchyc, "emit-core", path], capture_output=True, text=True, timeout=300)
    except subprocess.TimeoutExpired:
        return None


def compare(path, witchyc, checker, emitted=None):
    """A standalone program, e.g. one trial of the minimiser."""
    return compare_outputs([emit(path, witchyc) if emitted is None else emitted], checker)[0]


def compare_batch(paths, witchyc, checker):
    emitted = emit_batch(paths, witchyc)
    return compare_outputs([emitted[p] if emitted[p] is not None else emit(p, witchyc) for p in paths], checker)


def compare_programs(files, witchyc, checker, jobs):
    # Adjacent fixtures often import the same large library. Spread them
    # across batches and put the reports back in discovery order.
    count = (len(files) + BATCH - 1) // BATCH
    ordered = [None] * len(files)
    with concurrent.futures.ThreadPoolExecutor(max_workers=jobs) as pool:
        batches = [pool.submit(compare_batch, files[i::count], witchyc, checker) for i in range(count)]
        for i, batch in enumerate(batches):
            ordered[i::count] = batch.result()
    return ordered


def compare_outputs(outputs, checker):
    programs = [reported_functions(out) for out in outputs]
    checked = check_cores({i: outputs[i].stdout for i, (_, cores) in enumerate(programs) if cores}, checker)
    return [compare_verdicts(rows, cores, checked[i]) if cores else rows
            for i, (rows, cores) in enumerate(programs)]


def reported_functions(emitted):
    if emitted is None:
        return [("-", "outside: emit-core timed out", "")], {}
    if emitted.returncode != 0:
        return [("-", "outside: program not read", emitted.stderr.strip().splitlines()[0] if emitted.stderr.strip() else "")], {}
    rows = []
    cores = {}
    for line in emitted.stdout.splitlines():
        m = FUNCTION.match(line)
        if not m:
            continue
        name, kind, what, why, compiler, message = m.groups()
        if compiler in ("unchecked", "refused-before-bodies"):
            rows.append((name, "not-checked", message or ""))
        elif kind == "outside":
            rows.append((name, "outside: " + what.replace("-", " "), why or ""))
        else:
            cores[what] = (name, compiler, message or "")
    return rows, cores


def compare_verdicts(rows, cores, checked):
    verdicts = {}
    for line in checked.stdout.splitlines():
        m = VERDICT.match(line)
        if m:
            verdicts[m.group(1)] = (m.group(2) == "accepted", m.group(3) or "")
    if checked.returncode != 0 or not verdicts:
        error = (checked.stdout + checked.stderr).strip().splitlines()
        for core, (name, _, _) in cores.items():
            rows.append((name, "emit-error", error[0] if error else "no verdicts"))
        return rows
    for core, (name, compiler, message) in cores.items():
        if core not in verdicts:
            rows.append((name, "emit-error", "no verdict from the model"))
            continue
        model_accepts, reason = verdicts[core]
        compiler_accepts = compiler == "accepted"
        if compiler_accepts and model_accepts:
            rows.append((name, "agree-accept", ""))
        elif not compiler_accepts and not model_accepts:
            rows.append((name, "agree-refuse", ""))
        elif compiler_accepts:
            rows.append((name, "compiler-accepts-model-refuses", reason))
        else:
            kind = next((k for pattern, k in NOT_LOANS if re.search(pattern, message)), None)
            if kind:
                rows.append((name, f"outside: compiler refusal not about loans ({kind})", message))
            else:
                rows.append((name, "compiler-refuses-model-accepts", message))
    return rows


def read_allowlist(path):
    """`PROGRAM FUNCTION CATEGORY  # why`, one per line; `#` starts a comment."""
    allowed = {}
    if not path:
        return allowed
    with open(path) as f:
        for number, line in enumerate(f, 1):
            entry, _, why = line.partition("#")
            fields = entry.split()
            if not fields:
                continue
            if len(fields) != 3 or fields[2] not in DISAGREE or not why.strip():
                sys.exit(f"{path}:{number}: expected `PROGRAM FUNCTION CATEGORY  # why` with CATEGORY one of {', '.join(DISAGREE)}")
            allowed[(fields[0], fields[1])] = (fields[2], why.strip())
    return allowed


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("paths", nargs="+")
    parser.add_argument("--witchyc", default=os.path.join(WITCHYC_DIR, "target", "release", "witchyc"))
    parser.add_argument("--checker", default=os.path.join(WITCHYC_DIR, "borrowck", ".lake", "build", "bin", "witchy-borrowck"))
    parser.add_argument("--allow", help="allowlist of justified disagreements")
    parser.add_argument("--jobs", type=int, default=os.cpu_count() or 4)
    parser.add_argument("--cache", help="keep the checker's results here, keyed by checker and core")
    parser.add_argument("--list", action="append", default=[], help="print every function of this category (or a prefix of one, e.g. `outside`)")
    args = parser.parse_args()
    global CACHE
    CACHE = args.cache
    allowed = read_allowlist(args.allow)
    files = programs(args.paths)
    ordered = compare_programs(files, args.witchyc, args.checker, args.jobs)
    results = {shown(path): program for path, program in zip(files, ordered)}
    counts = collections.Counter()
    failures = []
    seen = set()
    for program, rows in results.items():
        for name, category, detail in rows:
            counts[category] += 1
            if category in DISAGREE:
                key = (program, name)
                seen.add(key)
                if allowed.get(key, (None,))[0] != category:
                    failures.append(f"{program} {name} {category}: {detail}")
            if any(category.startswith(c) for c in args.list):
                print(f"{program} {name} {category}: {detail}")
    stale = [f"{p} {n} {c}: listed in the allowlist, not found" for (p, n), (c, _) in allowed.items() if p in results and (p, n) not in seen]
    total = sum(counts.values())
    inside = sum(v for k, v in counts.items() if not k.startswith("outside") and k != "not-checked")
    print(f"{len(files)} programs, {total} functions: {inside} inside the model ({100.0 * inside / max(total, 1):.1f}%)")
    for category in ("agree-accept", "agree-refuse", "compiler-accepts-model-refuses", "compiler-refuses-model-accepts", "emit-error", "not-checked"):
        print(f"  {category}: {counts[category]}")
    for category, n in sorted(((k, v) for k, v in counts.items() if k.startswith("outside")), key=lambda kv: -kv[1]):
        print(f"  {category}: {n}")
    allowed_here = sum(1 for key in seen if key in allowed)
    if allowed_here:
        print(f"  allowed disagreements: {allowed_here}")
    for line in failures + stale:
        print("FAIL: " + line)
    return 1 if failures or stale else 0


if __name__ == "__main__":
    sys.exit(main())
