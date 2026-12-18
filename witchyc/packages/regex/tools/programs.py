"""Inventory Rust's non-table tests and translate the data-driven programs for suite.py."""

import re


def tests(source):
    # This is the syntax of the pinned test files. Refuse to miss a new declaration.
    functions = re.findall(r"(?m)^\s*#\[test\](?:\n\s*#\[.*?\])*\s+fn (\w+)\(\)", source)
    if len(functions) != source.count("#[test]"):
        raise ValueError("unrecognized test declaration")
    return functions


# Rust's fuzz driver only checks termination. Pin the results of Regex::find_iter
# from regex 1.13.2 too. All matches in these inputs are one byte long. None means
# the pattern was rejected during compilation.
FUZZ_STARTS = {
    "meta_stopat_specialize_start_states": [],
    "meta_stopat_specialize_start_states_min": [],
    "fail_branch_prevents_match": [0, 5],
    "slow_big_empty_chain": [
        2, 5, 7, 11, 18, 20, 22, 25, 28, 30, 34, 36, 37,
        39, 41, 42, 43, 44, 45, 46, 52, 54, 55, 56, 58, 59,
    ],
    "slow_big_empty_chain2": [],
    "slow_big_empty_chain3": [],
    "slow_big_empty_chain4": [],
    "slow_big_empty_chain5": [],
    "slow_big_empty_chain6": [],
    "minimum_len_overflow": None,
}


def fuzz_inputs(root):
    source = (root / "tests/fuzz/mod.rs").read_text()
    files = re.findall(r'fn (\w+)\(\) \{\s*let data = include_bytes!\(\s*"([^"]+)"', source)
    names = [name for name, _ in files]
    if names != tests(source) or set(names) != FUZZ_STARTS.keys():
        raise ValueError("unrecognized saved fuzz case")
    for name, path in files:
        data = (root / "tests/fuzz" / path).read_bytes()
        # tests/fuzz/mod.rs counts Unicode scalars, then splits on a character boundary.
        text = data[1:].decode()
        at = max(data[0], 1) % len(text)
        starts = FUZZ_STARTS[name]
        yield name, {
            "regex": text[:at],
            "haystack": text[at:],
            "compiles": starts is not None,
            "matches": [[i, i + 1] for i in starts or []],
        }


def searchers(root):
    source = (root / "tests/searcher.rs").read_text()
    source = re.sub(r"//[^\n]*", "", source[source.index("\nsearcher!("):])
    text = r'r"([^"]*)"'
    calls = re.findall(r'searcher!\(\s*(\w+),\s*' + text + r',\s*"([^"\\]*)"\s*,?(.*?)\);', source, re.S)
    if len(calls) != source.count("searcher!("):
        raise ValueError("unrecognized searcher case")
    for name, pattern, hay, steps in calls:
        step = r"(Match|Reject)\((\d+), (\d+)\)"
        if re.sub(step, "", steps).strip(" \t\r\n,"):
            raise ValueError(f"unrecognized step in {name}")
        expected = "".join(f"{k[0]}{a}-{b};" for k, a, b in re.findall(step, steps))
        yield name, f"x{pattern.encode().hex()} x{hay.encode().hex()} ={expected}"


# Each exception is named. A new upstream test must acquire a Witchy test or an explanation.
UNAVAILABLE = {
    "misc/regex_string": "The compiled pattern does not retain its source for retrieval or display.",
    "misc/re_macro": "The package has no static string-pattern accessor.",
    "misc/re_bytes_macro": "The package has no static byte-pattern accessor.",
    "replace/closure_returning_reference": "Replacement templates cannot call a closure.",
    "replace/closure_returning_value": "Replacement templates cannot call a closure.",
}
RUST_ONLY = {
    **{f"replace/impl_cow_str_{kind}": "Rust `Cow<str>` conversion."
       for kind in ("borrowed", "borrowed_ref", "owned", "owned_ref")},
    **{f"bytes/test_debug_output_{kind}": "Rust `Debug` formatting of a `Match`."
       for kind in ("valid_utf8", "invalid_utf8", "various_unicode", "ascii_escape", "match_in_middle")},
}
# The two Rust String ownership variants share the same borrowed view in Witchy.
ADAPTED = {
    "regression_fuzz/todo": "nested_alternation_compiles",
    "misc/capture_index_panic_name": "capture_missing_name",
    "misc/capture_index_panic_usize": "capture_missing_number",
    "misc/unclosed_group_error": "unclosed_group_error",
    "replace/impl_string": "replace_string_view",
    "replace/impl_string_ref": "replace_string_view",
    "replace/no_expand1": "replace_no_expand1",
    "replace/no_expand2": "replace_no_expand2",
    "bytes/test_match_properties": "test_match_properties",
    "bytes/test_empty_match": "test_empty_match",
}


def inventory(root, package, header, encode):
    """Return native regressions and a mapping of every Rust program to its test or gap."""
    source = (root / "tests/lib.rs").read_text()
    if tests(source):
        raise ValueError("unclassified top-level integration tests in tests/lib.rs")
    modules = set(re.findall(r"(?m)^mod (\w+);", source))
    runners = {"suite_bytes", "suite_bytes_set", "suite_string", "suite_string_set"}
    expected = runners | {"misc", "regression", "regression_fuzz", "replace", "searcher", "fuzz"}
    if modules != expected:
        raise ValueError(f"review changed integration modules: {sorted(modules ^ expected)}")
    for name in runners:
        if tests((root / f"tests/{name}.rs").read_text()) != ["default"]:
            raise ValueError(f"review the table runner in {name}.rs")

    methods = {}
    for module in ("misc", "regression", "regression_fuzz"):
        for name in tests((root / f"tests/{module}.rs").read_text()):
            methods[f"{module}/{name}"] = name

    source = (root / "tests/replace.rs").read_text()
    source = re.sub(r"(?m)^\s*//[^\n]*", "", source[source.index("\nreplace!("):])
    replacements = re.findall(r"(?m)^replace!\(\s*(\w+),", source)
    if len(replacements) != source.count("replace!("):
        raise ValueError("unrecognized replacement macro")
    for name in replacements + tests(source):
        methods[f"replace/{name}"] = f"replace_{name}"

    for path in (root / "src").rglob("*.rs"):
        if "#[test]" not in path.read_text():
            continue
        if path != root / "src/regex/bytes.rs":
            raise ValueError(f"unclassified unit tests in {path}")
        for name in tests(path.read_text()):
            methods[f"bytes/{name}"] = name

    generated = header
    for name, case in fuzz_inputs(root):
        key = f"fuzz/{name}"
        methods[key] = f"rust_fuzz_{name}"
        row, checks, _, _ = encode(key, case)
        generated += (
            f"\ntest fn {methods[key]}(allocator: &Allocator) -> Result<(), Failure>:\n"
            f'    return verify(allocator, "{row}", {checks})\n'
        )
    for name, row in searchers(root):
        methods[f"searcher/{name}"] = f"rust_{name}"
        generated += (
            f"\ntest fn rust_{name}(allocator: &Allocator) -> Result<(), Failure>:\n"
            f'    return searcher(allocator, "{row}")\n'
        )

    exceptions = UNAVAILABLE.keys() | RUST_ONLY.keys() | ADAPTED.keys()
    if unknown := exceptions - methods.keys():
        raise ValueError(f"outdated program exceptions: {sorted(unknown)}")
    methods.update(ADAPTED)
    declared = (package / "test.wy").read_text() + (package / "tests/api.wy").read_text() + generated
    native = set(re.findall(r"(?m)^test fn (\w+)\(", declared))
    for name, test in methods.items():
        if name not in UNAVAILABLE and name not in RUST_ONLY and test not in native:
            raise ValueError(f"{name} has no corresponding Witchy test {test}")
    return generated, methods
