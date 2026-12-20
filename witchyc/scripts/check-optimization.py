"""Check optimized native IR and verified effects. Supply a release compiler
and the same proof environment as native-checked.py. Uses no timing thresholds.

Each check is a function with its own directory and output executable. They
run in parallel, one forked process each, so a check must not read what
another one writes.
"""
import csv
import os
import platform
from pathlib import Path
import re
import subprocess
import sys
import tempfile
import traceback

compiler = Path(sys.argv[1]).resolve()
fixtures = Path(__file__).resolve().parents[1] / "tests" / "fixtures"
env = {k: v for k, v in os.environ.items() if not k.startswith("WITCHY_NATIVE_")}


def run(*args, reject=None, **options):
    proc = subprocess.run(args, env=env | options, capture_output=True, timeout=120)
    if reject:
        assert proc.returncode > 0 and reject in proc.stderr, (args, proc.stderr)
    else:
        assert proc.returncode == 0, (args, proc.stderr)
    return proc


def body(source, name, *flags, **options):
    result = run(compiler, "build", source, "-o", exe, "--target=native",
                 "--profile=release", WITCHY_NATIVE_CLIF=name, **options)
    assert run(exe, "--output", *flags).stdout == source.with_suffix(".expected").read_bytes()
    marker = f"; {name} after Cranelift's mid-end\n"
    return result.stderr.decode().split(marker)[1].split("}", 1)[0]


def inspected_functions(src, expected, *flags, **options):
    result = run(compiler, "build", src, "-o", exe, "--target=native",
                 "--profile=release", WITCHY_NATIVE_CLIF="", **options)
    actual = run(exe, "--output", *flags).stdout
    assert actual == expected, (src.name, actual, expected)
    return {name: text for name, text in re.findall(
        r"; ([\w.]+) after Cranelift's mid-end\n([^}]+)", result.stderr.decode())}


def reported_body(source, name, phase, stage="post-simplify", *, decision="", related=None, **options):
    report = source.with_suffix(f".{name}.{phase}.tsv")
    code = body(source, name, WITCHY_NATIVE_OPT_REPORT=str(report), **options)
    image = exe.read_bytes()
    with report.open() as stream:
        row, = [r for r in csv.DictReader(stream, delimiter="\t")
                if r["pass"] == phase and r["stage"] == stage and r["instance_key"].startswith(name + "@")
                and decision in r["decisions"]]
    report.unlink()  # The compiler creates a fresh report for each configuration.
    if related is None:
        plain = body(source, name, **options)
    else:
        related.update(inspected_functions(source, source.with_suffix(".expected").read_bytes(), **options))
        plain = related[name]
    assert plain == code and exe.read_bytes() == image
    return code, row["decisions"]


def reported_functions(source, names, phase, stage, **options):
    """Check all consumers of one fixture against the same two executable images."""
    report = source.with_suffix(f".{phase}.tsv")
    expected = source.with_suffix(".expected").read_bytes()
    code = inspected_functions(source, expected, WITCHY_NATIVE_OPT_REPORT=str(report), **options)
    image = exe.read_bytes()
    with report.open() as stream:
        rows = [row for row in csv.DictReader(stream, delimiter="\t")
                if row["pass"] == phase and row["stage"] == stage]
    report.unlink()
    plain = inspected_functions(source, expected, **options)
    assert plain == code and exe.read_bytes() == image
    found = {}
    for name in names:
        row, = (r for r in rows if r["instance_key"].startswith(name + "@"))
        found[name] = code[name], row["decisions"]
    return found


isolated = {"WITCHY_NATIVE_INLINING": "off"}
arm_counts = platform.machine() in ("aarch64", "arm64")

def assert_scan(code, name):
    assert "load.i8x16" in code, code
    if name == "count" and arm_counts:
        assert code.count("iadd_pairwise") == 4, code
        assert "extractlane" in code and "vhigh_bits" not in code and "popcnt" not in code, code
    elif name == "first" and arm_counts and "vany_true" in code:
        assert "ctz" in code and "vhigh_bits" not in code, code
    else:
        assert "vhigh_bits" in code and ("ctz" if name == "first" else "popcnt") in code, code


def check_carried():
    # Inlining a branchy reduction forwards its invariant threshold through
    # two joins. Keep the multiply outside the loop after backend placement.
    carried = Path(tmp) / "carried.wy"
    carried.write_text("""import console

fn measure(pixels: &[U8], amount: U64) -> U64:
    let mut score: U64 = 0
    let mut cutoff = amount
    for i in 0..pixels.len():
        let pixel = U8.to_u64(pixels[i])
        if pixel < cutoff:
            score += pixel
        else:
            score += 1
    return score

fn main(console: Console<Write>):
    let mut row: [U8; 256] = [0; 256]
    for i in 0..256:
        row[i] = 37
    row[93] = 201
    row[196] = 8
    let mut result: U64 = 0
    for j in 0..1200:
        result += measure(row.slice(), 31 + j % 47)
    console.print_int(result)
""")
    carried.with_suffix(".expected").write_bytes(b"9624192\n")
    for disabled in ("", "carried"):
        ir, sites = reported_body(carried, "main", "induction", stage="post-inline",
                                  WITCHY_NATIVE_OPT_DISABLE=disabled)
        # Cranelift can now hoist the calculation independently. Check the
        # Witchy decision at its source and final placement in both modes.
        assert ("=propose-inversion" in sites) == (not disabled), sites
        assert ir.index("umulhi") < ir.index("load.i8 "), ir
    # A range proof disconnects the only writer after inlining. Revisit
    # the latch before deciding where to place the threshold computation.
    late = Path(tmp) / "late-carried.wy"
    source = carried.read_text().replace(
        "    for i in 0..256:\n        row[i] = 37\n", "").replace("[0; 256]", "[37; 256]")
    source = source.replace("if pixel < cutoff:",
                            "if pixel > 255:\n            cutoff = pixel\n        if pixel < cutoff:")
    late.write_text(source)
    late.with_suffix(".expected").write_bytes(b"9624192\n")
    for disabled in ("", "revisit", "carried"):
        trace = Path(tmp) / f"late-{disabled}.tsv"
        ir = body(late, "main", WITCHY_NATIVE_OPT_DISABLE=disabled,
                  WITCHY_NATIVE_OPT_REPORT=str(trace))
        with trace.open() as stream:
            revisits = [row for row in csv.DictReader(stream, delimiter="\t")
                        if row["stage"] == "revisit" and row["instance_key"].startswith("main@")]
        visits = [row["pass"] for row in revisits]
        inverted = any(row["pass"] == "induction" and "=propose-inversion" in row["decisions"]
                       for row in revisits)
        assert inverted == (not disabled), revisits
        if not disabled:
            assert visits.count("guards") == 1 and visits.index("induction") < visits.index("guards"), visits
        elif disabled == "revisit":
            assert not visits, visits
        assert ir.index("umulhi") < ir.index("load.i8 "), ir
    # Keep the update when a reachable byte can change the threshold.
    late.write_text(source.replace("pixel > 255", "pixel > 200"))
    expected = sum(93 * (37 if 37 < 31 + j % 47 else 1) + 1 + 161 * 37 + 8
                   for j in range(1200))
    late.with_suffix(".expected").write_text(f"{expected}\n")
    body(late, "main")
    carried.write_text(carried.read_text().replace(
        "score += pixel", "score += pixel\n            cutoff = (cutoff + 3) % 256"))
    carried.with_suffix(".expected").write_bytes(b"2913614\n")
    body(carried, "main")

    # A strip and its scalar tail compute one observable final cursor.
    cursor = Path(tmp) / "cursor.wy"
    cursor.write_text("""import console

fn finish(start: U64, end: U64) -> U64:
    let mut i = start
    while i < end:
        i += 1
    return i

fn main(console: Console<Write>):
    for i in 0..33:
        console.print_int(finish(i, 32 - i))
    console.print_int(finish(18446744073709551610, 18446744073709551615))
    console.print_int(finish(18446744073709551615, 0))
""")
    expected = [max(i, 32 - i) for i in range(33)] + [2**64 - 1] * 2
    cursor.with_suffix(".expected").write_bytes("".join(f"{x}\n" for x in expected).encode())
    for disabled in ("", "unroll", "carried"):
        ir = body(cursor, "finish", **isolated, WITCHY_NATIVE_OPT_DISABLE=disabled)
        if disabled == "carried":
            assert "brif" in ir, ir
        else:
            assert "brif" not in ir and "umax" in ir, ir


    # A descending cursor computes a minimum, including zero trips.
    descending = cursor.read_text().replace("18446744073709551615, 0", "0, 18446744073709551615")
    descending = descending.replace("18446744073709551610, 18446744073709551615",
                                    "18446744073709551615, 18446744073709551610")
    expected = [min(i, 32 - i) for i in range(33)] + [2**64 - 6, 0]
    cursor.with_suffix(".expected").write_bytes("".join(f"{x}\n" for x in expected).encode())
    for test, step in (("i > end", "i = U64.wrapping_sub(i, 1)"), ("end < i", "i -= 1")):
        cursor.write_text(descending.replace("i < end", test).replace("i += 1", step))
        ir = body(cursor, "finish", **isolated)
        assert "umin" in ir and "brif" not in ir, ir
        assert "brif" in body(cursor, "finish", **isolated, WITCHY_NATIVE_OPT_DISABLE="carried")

    # Preserve all overshoot residues, including starts beyond the endpoint.
    cursor.write_text("""import console

fn advance(start: U64) -> U64:
    let mut i = start
    while i < 17:
        i = U64.wrapping_add(i, 4)
    return i

fn retreat(start: U64) -> U64:
    let mut i = start
    while i > 7:
        i = U64.wrapping_sub(i, 8)
    return i

fn main(console: Console<Write>):
    for i in 0..34:
        console.print_int(advance(i))
        console.print_int(retreat(i))
    console.print_int(advance(18446744073709551615))
""")
    expected = []
    for start in range(34):
        up = down = start
        while up < 17:
            up += 4
        while down > 7:
            down -= 8
        expected.extend((up, down))
    expected.append(2**64 - 1)
    cursor.with_suffix(".expected").write_bytes("".join(f"{x}\n" for x in expected).encode())
    for name in ("advance", "retreat"):
        ir = body(cursor, name, **isolated)
        assert "brif" not in ir and "band" in ir, ir
        assert "brif" in body(cursor, name, **isolated, WITCHY_NATIVE_OPT_DISABLE="carried")


def check_cascade():
    cascade = Path(tmp) / "cascade.wy"
    cascade.write_text("""import console

fn route(value: U64, gate: Bool) -> U64:
    let mut mode: U64 = 3
    if gate:
        mode = 10
    if mode == 3:
        mode = 15
    else:
        mode = 2
    if mode == 15:
        mode = 7
    else:
        mode = 8
    if mode == 7:
        return value + 1
    return 120 / value

fn main(console: Console<Write>):
    console.print_int(route(0, false))
    console.print_int(route(11, false))
""")
    cascade.with_suffix(".expected").write_bytes(b"1\n12\n")
    # A discarded predecessor would divide by zero on the first call.
    for options in ({}, {"WITCHY_NATIVE_INLINING": "off"}):
        route = body(cascade, "route", **options)
        assert "brif" not in route and "udiv" not in route, route
        # Either executable-edge propagation or selecting both constants
        # can expose the dead division. Check each independently.
        for disabled in ("selects", "sparse"):
            single = body(cascade, "route", WITCHY_NATIVE_OPT_DISABLE=disabled, **options)
            assert "brif" not in single and "udiv" not in single, single
        # Edge threading can now resolve extended comparison results
        # directly. Isolate it from later waves of scalar simplification.
        direct = body(cascade, "route", WITCHY_NATIVE_OPT_DISABLE="sparse,selects,revisit", **options)
        assert "brif" not in direct and "udiv" not in direct, direct
        waves = body(cascade, "route", WITCHY_NATIVE_OPT_DISABLE="sparse,selects,relays", **options)
        assert "brif" not in waves and "udiv" not in waves, waves
        previous = body(cascade, "route", WITCHY_NATIVE_OPT_DISABLE="sparse,selects,relays,revisit", **options)
        assert "brif" in previous, previous

    # Identity folding can unify a join without changing a successor.
    # Revisit its checked consumer even if there was no guard to remove.
    joined = Path(tmp) / "joined.wy"
    joined.write_text("""import console

fn delta(x: U64, gate: Bool) -> U64:
    let mut v = x
    if gate:
        v = x | 0
    return x - v

fn difference(x: U64, gate: Bool) -> U64:
    let mut v = x
    if gate:
        v = x & 15
    return x - v

fn distance(x: U64, gate: Bool) -> U64:
    let base = x & 255
    let mut v = base
    if gate:
        v = base & 511
    return base - v

fn main(out: Console<Write>):
    for i in 0..64:
        out.print_int(delta(i, i % 2 == 0))
        out.print_int(difference(i, i % 2 == 0))
        out.print_int(distance(i, i % 2 == 0))
""")
    expected = [v for i in range(64) for v in (0, i - i % 16 if i % 2 == 0 else 0, 0)]
    joined.with_suffix(".expected").write_text("".join(f"{v}\n" for v in expected))
    for disabled in ("", "revisit", "joinbounds", "revisit,joinbounds"):
        report = Path(tmp) / f"joined-{disabled}.tsv"
        result = run(compiler, "build", joined, "-o", exe, "--target=native", "--profile=release",
                     WITCHY_NATIVE_CLIF="", WITCHY_NATIVE_OPT_REPORT=str(report),
                     WITCHY_NATIVE_OPT_DISABLE=disabled, **isolated)
        assert run(exe, "--output").stdout == joined.with_suffix(".expected").read_bytes()
        with report.open() as stream:
            revisits = [r["instance_key"].split("@")[0] for r in csv.DictReader(stream, delimiter="\t")
                        if r["pass"] == "revisit"]
        # The masked argument is at most the original on every edge.
        # The identity OR still needs the later simplification wave.
        revisit = "revisit" not in disabled
        bounds = "joinbounds" not in disabled
        for name, safe in (("delta", revisit), ("difference", bounds), ("distance", revisit or bounds)):
            kernel = result.stderr.decode().split(f"; {name} after Cranelift's mid-end\n")[1].split("}", 1)[0]
            assert ("usub_overflow" not in kernel) == safe, kernel
            assert revisits.count(name) == int(revisit and name != "difference"), revisits

    # Cross two sparse edge batches. A third wave verifies stability.
    arm = "    if mode == 7:\n        mode = 7\n    else:\n        mode = 12\n"
    cascade.write_text(cascade.read_text().replace("    if mode == 7:", arm * 68 + "    if mode == 7:"))
    for disabled, end in (("", "stable"), ("sparse,selects", "limit")):
        report = Path(tmp) / f"waves-{end}.tsv"
        code = body(cascade, "route", WITCHY_NATIVE_OPT_REPORT=str(report),
                    WITCHY_NATIVE_OPT_DISABLE=disabled, **isolated)
        with report.open() as stream:
            rows = [r["decisions"] for r in csv.DictReader(stream, delimiter="\t")
                    if r["pass"] == "revisit" and r["instance_key"].startswith("route@")]
        assert len(rows) == 3 and rows[-1].startswith(f"wave=3,edges={end},"), rows
        assert ("brif" in code) == bool(disabled), code


def check_biased_field():
    # Only the impossible sentinel can disappear. A possible value and
    # a wrap through zero both have observable calls.
    source = Path(tmp) / "biased.wy"
    source.write_text("""import console

fn emit(out: &Console<Write>, input: U64) -> U64:
    let port = U64.wrapping_add(3, input >> 60)
    if port == 1:
        out.print_int(input)
    if port == 5:
        out.print_int(port)
    return port

fn wrap(out: &Console<Write>, input: U64) -> U64:
    let port = U64.wrapping_add(1, input)
    if port == 0:
        out.print_int(input)
    return port

fn main(out: Console<Write>):
    for x in 0..16:
        out.print_int(emit(&out, x << 60))
    out.print_int(wrap(&out, 18446744073709551615))
    out.print_int(wrap(&out, 0))
""")
    numbers = [3, 4, 5, *range(5, 19), 2**64 - 1, 0, 1]
    expected = "".join(f"{n}\n" for n in numbers).encode()
    fast = inspected_functions(source, expected)
    slow = inspected_functions(source, expected, WITCHY_NATIVE_OPT_DISABLE="bitfacts")
    assert fast["emit"].count("brif ") == 1, fast["emit"]
    assert slow["emit"].count("brif ") == 2, slow["emit"]
    assert "brif " in fast["wrap"], fast["wrap"]


def check_masks():
    # Forward the payload through more wrappers than the scalar join
    # depth. Only the two checked accumulations should survive.
    relay = Path(tmp) / "range-relay.wy"
    chain = """import console

fn choose(n: U64) -> Option<U64>:
    if n < 117:
        return Some(n + 1)
    return None

"""
    target = "choose"
    for i in range(7):
        chain += f"fn step{i}(n: U64) -> Option<U64>:\n    return {target}(n)\n\n"
        target = f"step{i}"
    relay.write_text(chain + f"""fn main(console: Console<Write>):
    let mut total: U64 = 0
    for i in 0..512:
        match {target}(i % 256):
            Some(v):
                total += v * 2
            None:
                total += 7
    console.print_int(total)
""")
    relay.with_suffix(".expected").write_text(f"{2 * (117 * 118 + 139 * 7)}\n")
    code = body(relay, "main")
    assert "umul_overflow" not in code and code.count("trapnz ") == 2, code
    # Either joined scalar facts or the product interval can discharge it.
    assert "umul_overflow" not in body(relay, "main", WITCHY_NATIVE_OPT_DISABLE="joined")
    assert "umul_overflow" in body(relay, "main", WITCHY_NATIVE_OPT_DISABLE="joined,callranges")

    masks = Path(tmp) / "masks.wy"
    masks.write_text("""import console

fn tagged(x: U64) -> U64:
    return (x & 245) | 8

fn distance(x: U64, gate: Bool) -> U64:
    let mut low = x & 7
    let mut high: U64 = 12
    if gate:
        low = (x & 15) | 128
        high = 150
    if low > high:
        return 100 / x
    return high - low

fn merged_masks(x: U64, gate: Bool) -> U64:
    let mut field = (x & 245) | 8
    if gate:
        field = (x & 61) | 16
    if field == 10:
        return 120 / x
    return field

fn through_join(x: U64, gate: Bool) -> U64:
    let mut field = (x & 245) | 8
    if gate:
        field = x
    if field == 10:
        return 120 / x
    return field

fn impossible(x: U64) -> U64:
    let field = tagged(x)
    if field == 10:
        return x % 997
    return field

fn possible(x: U64) -> U64:
    let field = (x & 245) | 8
    if field == 12:
        return x % 997
    return field

fn main(console: Console<Write>):
    for i in 0..256:
        console.print_int(distance(i, i > 127))
        console.print_int(merged_masks(i, i < 128))
        console.print_int(through_join(i, false))
        console.print_int(impossible(i))
        console.print_int(possible(i))
""")
    answers = []
    for i in range(256):
        field = (i & 245) | 8
        answers.append(150 - ((i & 15) | 128) if i > 127 else 12 - (i & 7))
        answers.append(((i & 61) | 16) if i < 128 else field)
        answers.extend((field, field, i if field == 12 else field))
    masks.with_suffix(".expected").write_text("".join(f"{n}\n" for n in answers))
    assert "udiv" not in body(masks, "distance", **isolated)
    assert "udiv" in body(masks, "distance", **isolated, WITCHY_NATIVE_OPT_DISABLE="joined")
    assert "udiv" not in body(masks, "merged_masks", **isolated, WITCHY_NATIVE_OPT_DISABLE="selects")
    assert "udiv" in body(masks, "merged_masks", **isolated, WITCHY_NATIVE_OPT_DISABLE="selects,joined")
    for disabled in ("selects", "selects,sparse"):
        code = body(masks, "through_join", **isolated, WITCHY_NATIVE_OPT_DISABLE=disabled)
        assert "brif" not in code and "udiv" not in code, code
    assert "udiv" in body(masks, "through_join", **isolated, WITCHY_NATIVE_OPT_DISABLE="selects,joined")
    assert "brif" not in body(masks, "impossible")
    assert "brif" in body(masks, "impossible", WITCHY_NATIVE_OPT_DISABLE="joined")
    assert "brif" in body(masks, "impossible", WITCHY_NATIVE_OPT_DISABLE="bitfacts")
    assert "brif" in body(masks, "possible")

    # A second join forwards both fields together on one arm. Check
    # comparison agreement and subtraction safety independently.
    original = masks.read_text()
    for override, division in ((35, False), (52, True)):
        updated = original.replace("    if low > high:",
            f"    if x == 81:\n        low = {override}\n        high = 42\n    if low > high:")
        masks.write_text(updated)
        answers[81 * 5] = 1 if division else 7
        masks.with_suffix(".expected").write_text("".join(f"{n}\n" for n in answers))
        code = body(masks, "distance", **isolated)
        assert ("udiv" in code) == division, code
        if not division:
            assert "udiv" in body(masks, "distance", **isolated, WITCHY_NATIVE_OPT_DISABLE="joined")
            masks.write_text(updated.replace("    if low > high:\n        return 100 / x\n", ""))
            assert "usub_overflow" not in body(masks, "distance", **isolated)
            assert "usub_overflow" in body(masks, "distance", **isolated, WITCHY_NATIVE_OPT_DISABLE="joined")


def check_columns():
    # Only the unreachable arm distinguishes the incoming values.
    live = Path(tmp) / "live-columns.wy"
    example = """import console

fn distance(a: U64, b: U64, flag: Bool) -> U64:
    let mut x = a
    let mut y = a
    if a < b:
        if flag:
            x = b
            y = b
        if a >= b:
            y = 0
    return x - y

fn main(out: Console<Write>):
    for i in 0..32:
        out.print_int(distance(i, 16, i % 2 == 0))
"""
    live.write_text(example)
    live.with_suffix(".expected").write_bytes(b"0\n" * 32)
    # Range dispatch can also remove the unreachable predecessor. Keep
    # the normal build and isolate the contribution of each earlier pass.
    assert "usub_overflow" not in body(live, "distance", **isolated)
    for disabled in ("", "revisit", "columns", "guards"):
        code = body(live, "distance", **isolated, WITCHY_NATIVE_RANGES="no-dispatch",
                    WITCHY_NATIVE_OPT_DISABLE=disabled)
        assert ("usub_overflow" in code) == bool(disabled), code
    live.write_text(example.replace("if a >= b:", "if a < 8:"))
    expected = [(16 if i % 2 == 0 else i) if i < 8 else 0 for i in range(32)]
    live.with_suffix(".expected").write_text("".join(f"{x}\n" for x in expected))
    body(live, "distance", **isolated)

    columns = Path(tmp) / "columns.wy"
    columns.write_text("""import console

fn paired(x: U64, y: U64, reverse: Bool) -> U64:
    let mut a = x
    let mut b = x
    if reverse:
        a = y
        b = y
    if a == b:
        return a
    return 100 / x

fn compare(x: U64, y: U64) -> U64:
    let first = x < y
    let second = y > x
    if first != second:
        return 19
    return 7

fn composed(x: U64, y: U64) -> U64:
    let a = x + 0
    let first = a < y
    let second = y > x
    if first != second:
        return 31
    return 0

fn crossed(x: U64, y: U64, reverse: Bool) -> U64:
    let mut a = x
    let mut b = x
    if reverse:
        a = y
        b = 1
    return a - b

fn main(console: Console<Write>):
    for i in 0..64:
        console.print_int(paired(i, 63 - i, i > 4))
        console.print_int(crossed(i, 128, i > 4))
        console.print_int(compare(i, 64 - i))
        console.print_int(composed(i, 64 - i))
""")
    answers = []
    for i in range(64):
        answers.extend((63 - i if i > 4 else i, 127 if i > 4 else 0, 7, 0))
    for disabled in ("", "columns", "selects", "columns,selects"):
        result = run(compiler, "build", columns, "-o", exe, "--target=native",
                     "--profile=release", WITCHY_NATIVE_CLIF="",
                     WITCHY_NATIVE_OPT_DISABLE=disabled, WITCHY_NATIVE_ARGUMENTS="off",
                     WITCHY_NATIVE_INLINING="off")
        assert list(map(int, run(exe, "--output").stdout.splitlines())) == answers
        dump = result.stderr.decode()
        if not disabled:
            for name in ("compare", "composed"):
                comparison = dump.split(f"; {name} after Cranelift's mid-end\n")[1].split("}", 1)[0]
                assert "icmp" not in comparison and "brif" not in comparison, comparison
        ir = dump.split("paired as lowered\n")[1].split("}", 1)[0]
        assert ("icmp eq" in ir) == ("columns" in disabled), ir
        if "selects" not in disabled:
            assert ir.count("select ") == (2 if disabled else 1), ir


    # The second join becomes redundant only after reusing the first
    # pair of incoming values. Neither step removes a checked operation.
    columns.write_text("""import console

fn score(x: U64, y: U64, flag: Bool) -> U64:
    let mut a = x & 31
    let mut b = 31 & x
    if flag:
        a = y | 8
        b = 8 | y
    let mut c = a | 2
    let mut d = 2 | b
    if x < y:
        c = a & 17
        d = 17 & b
    return c ^ d

fn main(console: Console<Write>):
    console.print_int(score(31, 91, true))
    console.print_int(score(17, 12, false))
""")
    columns.with_suffix(".expected").write_bytes(b"0\n0\n")
    report = Path(tmp) / "chain.tsv"
    ir = body(columns, "score", WITCHY_NATIVE_OPT_REPORT=str(report), **isolated)
    assert "bxor" not in ir, ir
    with report.open() as stream:
        stages = [row["stage"] for row in csv.DictReader(stream, delimiter="\t")
                  if row["instance_key"].startswith("score@") and row["pass"] == "columns"
                  and row["status"] == "applied"]
    assert stages == ["post-scalar", "revisit"], stages
    assert "dead-arguments=2" in report.read_text()
    assert all(op not in ir for op in ("brif", "band", "bor")), ir
    for switch in ("revisit", "columns"):
        assert "bxor" in body(columns, "score", WITCHY_NATIVE_OPT_DISABLE=switch, **isolated)
    columns.write_text(columns.read_text().replace("17 & b", "16 & b"))
    columns.with_suffix(".expected").write_bytes(b"1\n0\n")
    body(columns, "score", **isolated)


def byte_program(text, *, streams, **options):
    source = Path(tmp) / "program.wy"
    source.write_text(text)
    report = source.with_suffix(".tsv")
    report.unlink(missing_ok=True)
    trace = run(compiler, "build", source, "-o", exe, "--target=native", "--profile=release",
                WITCHY_NATIVE_OPT_REPORT=str(report), WITCHY_NATIVE_CLIF="main", **options)
    with report.open() as stream:
        rows = list(csv.DictReader(stream, delimiter="\t"))
    assert [r["decisions"] for r in rows if r["pass"] == "stdio"] == [streams]
    return trace.stderr.split(b"; main after Cranelift's mid-end\n")[1], rows


def checked_failures(expected):
    """Input zero succeeds. The other three exercise distinct checked failures."""
    data = Path(tmp).resolve() / "mode"
    outcomes = []
    for mode in range(4):
        data.write_bytes(bytes([mode]))
        proc = subprocess.run([exe, "--output", "--input=" + str(data)],
                              capture_output=True, env=env, timeout=10)
        if mode:
            assert proc.returncode and not proc.stdout, (mode, proc.stderr)
        else:
            assert proc.returncode == 0 and proc.stdout == expected
        outcomes.append(proc.returncode)
    return outcomes


def check_byte_tables():
    # The argument has a side effect. The cold failure on 255 must prevent
    # tabulation even when no byte in an actual input triggers that failure.
    text = """fn classify(v: U8) -> U8:
    if v < 20:
        return 42
    if v <= 63:
        return 5
    if v == 70:
        return 0
    if v > 175:
        return 91
    if v == 128:
        return 2
    if v >= 161:
        return 89
    return v

fn main(input: Console<Read>, output: Console<Write>):
    for i in 0..256:
        output.print_byte(classify(U8.truncate(input.next_byte())))
    output.print_int(input.next_byte())
"""
    data = Path(tmp).resolve() / "all"
    data.write_bytes(bytes(range(256)) + b"!")
    expected = bytes(42 if v < 20 else 5 if v <= 63 else 0 if v == 70 else 91 if v > 175
                     else 2 if v == 128 else 89 if v >= 161 else v for v in range(256))
    for option, status in [({}, "applied"), (dict(WITCHY_NATIVE_OPT_DISABLE="bytetable"), "disabled"),
                           (dict(WITCHY_NATIVE_OPT_BUDGET="64"), "budget"), (None, "unsupported")]:
        if option is None:
            text = text.replace("    if v < 20:", "    if v == 255:\n        unreachable\n    if v < 20:")
            data.write_bytes(bytes(range(255)) + b"\0!")
            expected = expected[:-1] + expected[:1]
        code, rows = byte_program(text, streams="input=buffered,output=local", **(option or {}))
        assert [r["status"] for r in rows if r["pass"] == "bytetable"] == [status]
        assert (b"load.i8 readonly" in code) == (status == "applied")
        assert run(exe, "--output", "--input=" + str(data)).stdout == expected + b"33\n"

    # Two disjoint input ranges feed the same literal offset. Other bytes
    # exercise the original return, including bytes above the ASCII range.
    literal = """fn translate(v: U8) -> U8:
    let alphabet: Text = "abcdefghij"
    let n = U8.to_u64(v)
    let mut index: U64 = 10
    if n >= 48 && n < 58:
        index = n - 48
    else if n >= 65 && n < 75:
        index = n - 65
    if index == 10:
        return v
    match alphabet.byte_at(index):
        Ok(code):
            return code
        Err(problem):
            return v

fn main(input: Console<Read>, output: Console<Write>):
    for i in 0..256:
        output.print_byte(translate(U8.truncate(input.next_byte())))
"""
    data.write_bytes(bytes(range(256)))
    mapping = bytes.maketrans(b"0123456789ABCDEFGHIJ", b"abcdefghij" * 2)
    _, rows = byte_program(literal, streams="input=buffered,output=local")
    assert [r["status"] for r in rows if r["pass"] == "bytetable"] == ["applied"]
    assert run(exe, "--output", "--input=" + str(data)).stdout == data.read_bytes().translate(mapping)

    # Unrelated symbols enlarge the dispatch leaf. Select just the
    # constant return, remapping its symbol into the classifier.
    extras = "".join(f'    let item{i}: Text = "example-{i}"\n    output.write(item{i}.as_str())\n'
                     for i in range(14))
    expected = data.read_bytes().translate(mapping) + b"".join(f"example-{i}".encode() for i in range(14))
    for disabled in ("", "specialize", "literals"):
        _, rows = byte_program("import console\n" + literal + extras, streams="input=buffered,output=local",
                               WITCHY_NATIVE_OPT_DISABLE=disabled)
        table, = [r for r in rows if r["pass"] == "bytetable"]
        assert (table["status"] == "applied") == (not disabled), table
        assert any("=static-result" in r["decisions"] for r in rows
                   if r["pass"] == "specialize" and r["instance"] == table["instance"]) == (not disabled)
        assert run(exe, "--output", "--input=" + str(data)).stdout == expected

    # A wider result is eligible only when the table represents it exactly.
    rank = """fn rank(b: U8) -> U64:
    if b == 0 || b == 1:
        return 0
    if b == 30 || b == 250:
        return 1
    if b == 90:
        return 255
    return 2

fn main(input: Console<Read>, output: Console<Write>):
    for i in 0..256:
        output.print_int(rank(U8.truncate(input.next_byte())))
"""
    for last, status in [(255, "applied"), (256, "unsupported")]:
        _, rows = byte_program(rank.replace("return 255", f"return {last}"), streams="input=buffered,output=local")
        assert [r["status"] for r in rows if r["pass"] == "bytetable"] == [status]
        values = {0: 0, 1: 0, 30: 1, 250: 1, 90: last}
        expected = "".join(f"{values.get(i, 2)}\n" for i in range(256)).encode()
        assert run(exe, "--output", "--input=" + str(data)).stdout == expected


def check_permutations():
    # Vary the interval, keep the cursors live on exit and read back every
    # cell, including a partial final vector and values that cannot narrow.
    text = """import console

fn update(out: &Console<Write>, start: U64, stop: U64, value: U64, times: U64):
    let mut seed: [U64; 9] = [0; 9]
    for i in 0..9:
        seed[i] = i * 13
    seed[8] = value
    let mut a = start
    let mut b = stop
    let mut k: U64 = 0
    let mut data = seed
    while k < times:
        a = start
        b = stop
        while b > a:
            let x = data[a]
            data[a] = data[b]
            data[b] = x
            a = a + 1
            b = b - 1
        k += 1
    out.print_int(a)
    out.print_int(b)
    for i in 0..9:
        out.print_int(data[i])

fn permute(out: &Console<Write>, n: U64):
    let mut seed: [U64; 8] = [0; 8]
    for i in 0..8:
        seed[i] = (i + 5) % 8
    let mut data = seed
    let mut step: U64 = 0
    while step < n:
        let mut lo: U64 = 0
        let mut hi = data[2]
        while lo < hi:
            let v = data[lo]
            data[lo] = data[hi]
            data[hi] = v
            lo += 1
            hi -= 1
        step += 1
    for i in 0..8:
        out.print_int(data[i])

fn change(out: &Console<Write>, n: U64):
    let mut data: [U64; 4] = [255; 4]
    let mut k: U64 = 0
    while k < n:
        let mut lo: U64 = 0
        let mut hi: U64 = 3
        while lo < hi:
            let v = data[lo]
            data[lo] = data[hi]
            data[hi] = v + 1
            lo += 1
            hi -= 1
        k += 1
    out.print_int(data[3])

fn main(out: Console<Write>, input: Console<Read>):
    let end = input.next_byte()
    if end != 256:
        update(&out, 1, end, 3, 1)
    for i in 0..9:
        for j in 0..9:
            update(&out, i, j, 255, 3)
            update(&out, i, j, 256, 1)
    update(&out, 9, 10, 7, 0)
    update(&out, 15, 11, 7, 1)
    permute(&out, 7)
    change(&out, 1)
"""
    want = []
    def update(start, stop, value, times):
        data = [i * 13 for i in range(8)] + [value]
        a, b = start, stop
        for _ in range(times):
            a, b = start, stop
            while a < b:
                data[a], data[b] = data[b], data[a]
                a, b = a + 1, b - 1
        want.extend([a, b, *data])

    for i in range(9):
        for j in range(9):
            update(i, j, 255, 3)
            update(i, j, 256, 1)
    update(9, 10, 7, 0)
    update(15, 11, 7, 1)
    data = [(i + 5) % 8 for i in range(8)]
    for _ in range(7):
        stop = data[2] + 1
        data[:stop] = reversed(data[:stop])
    want.extend([*data, 256])
    expected = "".join(f"{v}\n" for v in want).encode()
    path = Path(tmp).resolve() / "end"
    errors = []
    for disabled in ("", "fixedloops"):
        _, rows = byte_program(text, streams="input=buffered,output=local", WITCHY_NATIVE_OPT_DISABLE=disabled)
        methods = {r["instance_key"].split("@")[0] for r in rows
                   if r["pass"] == "scan" and "=permutation" in r["decisions"]}
        assert methods == ({"update", "permute"} if arm_counts and not disabled else set()), methods
        path.write_bytes(b"")
        cmd = [exe, "--input=" + str(path), "--output"]
        assert run(*cmd).stdout == expected
        path.write_bytes(b"\x09")
        bad = subprocess.run(cmd, capture_output=True, timeout=10)
        assert bad.returncode != 0 and not bad.stdout
        errors.append(bad.returncode)
    assert errors[0] == errors[1]


def check_packed_tables():
    # Identity and constant defaults. Exercise all byte values, both types
    # of right cursor, and the same-element center of an odd-length reversal.
    text = """import console

fn recode(x: U8) -> U8:
    if x == 0:
        return 37
    if x == 14:
        return 253
    if x == 47:
        return 19
    if x == 140:
        return 255
    if x == 255:
        return 0
    return x

fn bucket(x: U8) -> U8:
    if x == 32:
        return 1
    if x == 33:
        return 5
    if x == 64:
        return 99
    if x == 128:
        return 0
    if x == 240:
        return 127
    return 11

fn apply(view: &mut [U8], first: U64):
    let mut i = first
    while i < view.len():
        let x = bucket(view[i])
        view[i] = x
        i += 1

fn ends(view: &mut [U8], first: U64, end: U64) -> U64:
    let mut lo = first
    let mut hi = end
    while lo < hi:
        hi -= 1
        let a = recode(view[lo])
        let b = bucket(view[hi])
        view[lo] = b
        view[hi] = a
        lo += 1
    return lo + hi

fn reverse(view: &mut [U8], last: U64):
    let mut lo: U64 = 0
    let mut hi = last
    while lo < hi:
        let a = view[lo]
        let b = view[hi]
        view[lo] = b
        view[hi] = a
        lo = lo + 1
        hi = hi - 1

fn main(out: Console<Write>, input: Console<Read>):
    let mut cells: [U8; 256] = [0; 256]
    let bound = input.next_byte()
    if bound != 256:
        out.print_int(ends(cells.slice_mut(), 0, bound + 2))
    for n in 0..251:
        for i in 0..256:
            cells[i] = U8.truncate(i * 193 + n * 13)
        out.print_int(ends(cells.slice_mut(), n % 5, n + n % 5))
        reverse(cells.slice_mut(), n)
        out.write_bytes(cells.slice())
        apply(cells.slice_mut(), n)
        out.write_bytes(cells.slice())
"""
    recode = {0: 37, 14: 253, 47: 19, 140: 255, 255: 0}
    bucket = {32: 1, 33: 5, 64: 99, 128: 0, 240: 127}
    expected = bytearray()
    for n in range(251):
        cells = bytearray((i * 193 + n * 13) % 256 for i in range(256))
        lo, hi = n % 5, n + n % 5
        while lo < hi:
            hi -= 1
            cells[lo], cells[hi] = bucket.get(cells[hi], 11), recode.get(cells[lo], cells[lo])
            lo += 1
        expected += f"{lo + hi}\n".encode()
        cells[:n + 1] = reversed(cells[:n + 1])
        expected += cells
        cells[n:] = [bucket.get(x, 11) for x in cells[n:]]
        expected += cells
    path = Path(tmp).resolve() / "end"
    errors = []
    for disabled in ("", "maps"):
        _, rows = byte_program(text, streams="input=buffered,output=local", WITCHY_NATIVE_OPT_DISABLE=disabled)
        methods = {r["instance_key"].split("@")[0] for r in rows
                   if r["pass"] == "scan" and r["status"] == "applied"}
        assert methods == ({"apply", "reverse", "ends"} if arm_counts and not disabled else set()), methods
        path.write_bytes(b"")
        cmd = [exe, "--input=" + str(path), "--output"]
        assert run(*cmd).stdout == expected
        path.write_bytes(b"\xff")
        bad = subprocess.run(cmd, capture_output=True, timeout=10)
        assert bad.returncode != 0 and not bad.stdout
        errors.append(bad.returncode)
    assert errors[0] == errors[1]


def check_byte_output():
    # The cursor crosses a branch, a join and two full-window drains.
    # The same primitive also writes stderr and must preserve that route.
    source = Path(tmp) / "write.wy"
    source.write_text("""import console

fn loop_out(out: &Console<Write>, n: U64):
    let mut i: U64 = 0
    while i < n:
        if i % 2 == 0:
            out.print_byte(U8.truncate(i))
        else:
            out.print_byte(45)
        if i % 93 == 0:
            out.print_byte(10)
        i += 1

fn main(out: Console<Write>, err: Stderr):
    err.print_byte(64)
    loop_out(&out, 0)
    loop_out(&out, 32779)
    out.print_word(0)
    out.print_byte(255)
    // Adjacent writes to different grants cannot be combined.
    let tail: [U8; 2] = [65, 66]
    for i in 0..3:
        out.write_bytes(tail.slice())
        err.print_byte(58)
    err.print_byte(10)
""")
    manifest = source.with_suffix(".grants.toml")
    manifest.write_text("[launch]\nversion = 1\n[stderr]\nerr = true\n")
    report = source.with_suffix(".tsv")
    expected = bytearray()
    for i in range(32779):
        expected.append(45 if i % 2 else i & 255)
        if i % 93 == 0:
            expected.append(10)
    expected += bytes(8) + b"\xff" + b"AB" * 3
    for option in [{}, dict(WITCHY_NATIVE_OPT_DISABLE="byteoutput"),
                   dict(WITCHY_NATIVE_CHECKED="1")]:
        report.unlink(missing_ok=True)
        trace = run(compiler, "build", source, "-o", exe, "--target=native", "--profile=release",
                    "--manifest=" + str(manifest), WITCHY_NATIVE_OPT_REPORT=str(report),
                    WITCHY_NATIVE_CLIF="loop_out", **option)
        with report.open() as stream:
            applied = {r["instance_key"].split("@")[0] for r in csv.DictReader(stream, delimiter="\t")
                       if r["pass"] == "byteoutput" and r["status"] == "applied"}
        assert ("loop_out" in applied) == (not option), applied
        code = trace.stderr.split(b"; loop_out after Cranelift's mid-end\n")[1]
        # CLIF omits the type suffix for a definition in the same block.
        writes = re.findall(rb"\bstore(?:\.i8)? v\d+, v\d+\+16\b", code)
        assert len(writes) == (0 if option else 3), writes
        assert code.count(b"call ") == 3
        result = run(exe)
        assert result.stdout == expected and result.stderr == b"@:::\n"
    once = """import console

fn main(out: Console<Write>):
    out.print_byte(65)
    out.print_byte(10)
"""
    _, rows = byte_program(once, streams="input=absent,output=local")
    writes = [r["status"] for r in rows if r["pass"] == "byteoutput"]
    assert writes and set(writes) == {"no-loop-byte"}, writes
    assert run(exe, "--output").stdout == b"A\n"
    # Separate calls, paired calls, an odd-sized full chunk and a final
    # partial chunk. No bytes outside the requested slice may be printed.
    chunks = """import console

fn main(out: Console<Write>):
    let row: [U8; 99] = [90; 99]
    for k in 0..371:
        out.write_bytes(row.slice().part(7, 38))
        let mut at: U64 = 0
        while at < row.slice().len():
            let mut n: U64 = 43
            if row.slice().len() - at < n:
                n = row.slice().len() - at
            out.write_bytes(row.slice().part(at, at + n))
            out.print_byte(47)
            at += n
"""
    expected = (b"Z" * 31 + (b"Z" * 43 + b"/") * 2 + b"Z" * 13 + b"/") * 371
    for disabled in ("", "outputcopies"):
        code, rows = byte_program(chunks, streams="input=absent,output=local",
                                  WITCHY_NATIVE_OPT_DISABLE=disabled)
        writes = [r["decisions"] for r in rows if r["pass"] == "byteoutput"]
        assert any("copies=2" in row for row in writes) == (not disabled), writes
        assert (b"load.i8x16" in code) == (not disabled), code
        for flags in ([], ["--stream-output"]):
            assert run(exe, "--output", *flags).stdout == expected
    idle = """import parallel

fn main(out: Console<Write>, heap: Allocator):
    let Ok(pool): Parallel<U64> = Parallel.new(&heap, 1, 1, 4096) else Err(code):
        unreachable
    out.print_byte(87)
    pool.discard()
"""
    _, rows = byte_program(idle, streams="input=absent,output=local")
    assert not any(r["pass"] == "byteoutput" for r in rows)
    assert run(exe, "--allocator", "--output").stdout == b"W"


def check_byte_input():
    text = """fn take(input: &Console<Read>, out: &Console<Write>) -> Bool:
    let next = input.next_byte()
    if next == 256:
        return false
    out.print_byte(U8.truncate(next))
    return true

fn main(input: Console<Read>, output: Console<Write>):
    while take(&input, &output):
        let next = input.next_byte()
        if next == 256:
            break
        output.print_byte(U8.truncate(next))
    if input.next_byte() != 256:
        unreachable
"""
    data = Path(tmp).resolve() / "bytes"
    payload = bytes(range(256)) * 65 + b"\0\xff\x80"
    for option, route in [({}, "buffered,output=local"),
                          (dict(WITCHY_NATIVE_OPT_DISABLE="relays"), "buffered,output=local"),
                          (dict(WITCHY_NATIVE_OPT_DISABLE="byteinput"), "local,output=local"),
                          (dict(WITCHY_NATIVE_INLINING="off"), "local,output=local"),
                          (dict(WITCHY_NATIVE_OPT="off"), "shared,output=shared"),
                          (dict(WITCHY_NATIVE_CHECKED="1"), "shared,output=shared")]:
        code, _ = byte_program(text, streams="input=" + route, **option)
        assert (b"load.i8 " in code) == route.startswith("buffered")
        if route.startswith("buffered"):
            # A byte cannot be the EOF sentinel on the incoming load edge.
            assert (b"iconst.i64 256" in code) == bool(option)
        data.write_bytes(payload)
        assert run(exe, "--output", "--input=" + str(data)).stdout == payload
        if not option:
            run(exe, "--output", reject=b"requires --input")
            run(exe, "--input-stdin", reject=b"requires --output")
            data.write_bytes(b"\x00\n\t\xff")
            actual = run(exe, "--output", "--stream-output", "--plain-output", "--input=" + str(data))
            assert actual.stdout == b"| \\x00\n| \t\\xff"


def check_stream_sharing():
    # A helper reached from a worker consumes the main thread's read-ahead.
    worker = """import console
import thread

fn read_one(input: &Console<Read>, output: &Console<Write>) -> U64:
    let next = input.next_byte()
    output.print_int(next)
    return input.next_byte()

fn receive(input: Console<Read>, output: Console<Write>) -> U64:
    return read_one(&input, &output)

fn main(input: Console<Read>, output: Console<Write>, allocator: Allocator):
    output.print_int(input.next_byte())
    let out: Console<Write> = output.share()
    let job: Thread<U64> = Thread.spawn(&allocator, once fn() -> U64: receive(input, out))
    output.print_int(job.join())
"""
    data = Path(tmp).resolve() / "input"
    data.write_bytes(b"xyz")
    _, rows = byte_program(worker, streams="input=shared,output=shared")
    assert not any(r["pass"] in ("byteoutput", "workeroutput") for r in rows)
    assert run(exe, "--allocator", "--output", "--input=" + str(data)).stdout == b"120\n121\n122\n"
    # Mixing large, small and partial reads must never split the cursor.
    mixed = """import console
import vec
import console_bytes

fn main(output: Console<Write>, input: Console<Read>, allocator: Allocator):
    output.print_byte(U8.truncate(input.next_byte()))
    let Ok(data): Vec<U8> = Vec.filled(&allocator, 8192, 170) else Err(code):
        return
    let mut payload = data
    if let Err(_) = input.read_exact(payload.as_mut_slice()):
        unreachable
    output.write_bytes(payload.as_slice())
    let last = input.next_run()
    if last >> 56 != 1 || U8.truncate(last) != 10:
        unreachable
    output.print_byte(10)
    if let Err(ShortConsoleInput(n)) = input.read_exact(payload.as_mut_slice()):
        output.write_bytes(payload.as_slice().part(0, n))
        if payload.as_slice()[100] == 101 && input.next_byte() == 256:
            output.line("done")
    payload.close()
"""
    byte_program(mixed, streams="input=local,output=local")
    payload = bytes(range(256)) * 32 + b"z\n" + bytes(range(43))
    data.write_bytes(payload)
    assert run(exe, "--allocator", "--output", "--input=" + str(data)).stdout == payload + b"done\n"

    # The worker cannot print. Private output must retain its order across
    # empty, exact-capacity, direct and single-byte writes after a spawn.
    emit = """import console
import thread
import vec

fn answer() -> U64:
    return 42

fn main(out: Console<Write>, input: Console<Read>, allocator: Allocator):
    out.line("ready")
    let ch = input.next_byte()
    let work: Thread<U64> = Thread.spawn(&allocator, once fn() -> U64: answer())
    out.print_int(ch)
    let Ok(data): Vec<U8> = Vec.filled(&allocator, 32773, 106) else Err(code):
        unreachable
    let bytes = data.as_slice()
    out.write_bytes(bytes.part(0, 0))
    out.write_bytes(bytes.part(0, 16366))
    out.print_byte(0)
    out.write_bytes(bytes.part(0, 16384))
    out.print_byte(10)
    out.write_bytes(bytes)
    let tag: [U8; 5] = [99, 65, 0, 255, 98]
    for n in 0..4097:
        out.write_bytes(tag.slice().part(1, 4))
        out.print_byte(46)
    for n in 0..32769:
        out.print_byte(97)
    out.print_int(work.join())
    data.close()
"""
    code, rows = byte_program(emit, streams="input=buffered,output=local")
    # A worker can exit the process and drain a prefix. The producer
    # must use atomic publication or leave the writes in the runtime.
    assert not any(r["pass"] == "byteoutput" for r in rows)
    publishes = [r for r in rows if r["pass"] == "workeroutput" and r["status"] == "applied"]
    assert any("pairs=1" in r["decisions"] for r in publishes), publishes
    # Both the slice and its following byte publish a complete prefix.
    assert code.count(b"atomic_load") == 2 * int(arm_counts), code
    assert code.count(b"atomic_store") == 3 * int(arm_counts), code
    data.write_bytes(b"[")
    expected = (b"ready\n91\n" + b"j" * 16366 + b"\0" + b"j" * 16384
                + b"\n" + b"j" * 32773 + b"A\0\xff." * 4097 + b"a" * 32769 + b"42\n")
    for flags in ([], ["--stream-output"], ["--measure-sandbox"]):
        actual = run(exe, "--allocator", "--output", "--input=" + str(data), *flags).stdout
        if "--measure-sandbox" in flags:
            actual, header, ns = actual.rpartition(b"witchy sandbox ns ")
            assert header and int(ns) >= 0
        assert actual == expected
    flags = ["--allocator", "--output", "--input=" + str(data)]
    plain = run(exe, *flags, "--stream-output", "--plain-output").stdout
    for disabled in ("workeroutput", "byteoutput", "outputpairs", "outputcopies"):
        code, rows = byte_program(emit, streams="input=buffered,output=local",
                                  WITCHY_NATIVE_OPT_DISABLE=disabled)
        writes = [r for r in rows if r["pass"] == "workeroutput"]
        if disabled == "outputpairs":
            assert not any("pairs=1" in r["decisions"] for r in writes)
            assert code.count(b"atomic_load") == code.count(b"atomic_store") == 3 * int(arm_counts), code
        elif disabled == "outputcopies":
            assert any("pairs=1,copies=0" in r["decisions"] for r in writes)
            assert code.count(b"atomic_load") == code.count(b"atomic_store") == int(arm_counts), code
        else:
            assert b"atomic_store" not in code and not writes
        assert run(exe, *flags).stdout == expected
        assert run(exe, *flags, "--stream-output", "--plain-output").stdout == plain


def check_choices():
    choices = Path(tmp) / "choices.wy"
    choices.write_text("""import console

fn choose(x: U64, y: U64, test: Bool) -> U64:
    let mut picked = y
    if test:
        picked = x
    return picked

fn larger(x: U64, y: U64) -> U64:
    if x < y:
        return y
    return x

fn quotient(x: U64) -> U64:
    if x == 0:
        return 17
    return 98 / x

fn bias(x: U64) -> U64:
    let mut n: U64 = 0
    if x > 12:
        n = 21
    else:
        n = 7
    return n

fn guarded(x: U64) -> U64:
    let mut n: U64 = 7
    if x > 0:
        n = 99 / x
    return n

fn step(x: U64, y: U64) -> U64:
    let mut v = y
    if x < y:
        v = U64.wrapping_add(x, 5)
    return v

fn checked(x: U64, take: Bool) -> U64:
    if take:
        return x + 1
    return x

type Item:
    price: U64
    quantity: U64

fn restock(rows: &[Item], index: U64, minimum: U64) -> U64:
    return if rows[index].quantity >= minimum: rows[index].quantity else: minimum

fn sample(bytes: &[U8], i: U64, low: U8) -> U8:
    return if bytes[i] > low: bytes[i] else: low

fn guarded_read(bytes: &[U8], i: U64, ok: Bool) -> U64:
    return if ok: U8.to_u64(bytes[i]) else: 77

fn adjust(stock: &mut [U64], i: U64) -> U64:
    let old = stock[i]
    if old > 4:
        stock[i] = 4
    return stock[i]

fn main(console: Console<Write>):
    for i in 0..21:
        console.print_int(choose(i, 16, i > 4))
        console.print_int(larger(i, 11))
        console.print_int(quotient(i))
        console.print_int(bias(i))
        console.print_int(guarded(i))
        console.print_int(step(i, 9))
        console.print_int(checked(i, true))
    console.print_int(checked(18446744073709551615, false))
    let rows = [Item(20, 3), Item(9, 7)]
    let bytes: [U8; 2] = [15, 2]
    let mut stock: [U64; 2] = [3, 7]
    for i in 0..2:
        console.print_int(restock(rows.slice(), i, 5))
        console.print_int(U8.to_u64(sample(bytes.slice(), i, 8)))
        console.print_int(adjust(stock.slice_mut(), i))
    console.print_int(guarded_read(bytes.slice(), 20, false))
""")
    answers = []
    for i in range(21):
        answers.extend((i if i > 4 else 16, max(i, 11), 98 // i if i else 17, 21 if i > 12 else 7, 99 // i if i else 7))
        answers.extend((i + 5 if i < 9 else 9, i + 1))
    answers.append(2**64 - 1)
    answers.extend((5, 15, 3, 7, 8, 4, 77))
    expected = "".join(f"{v}\n" for v in answers).encode()
    for mode in ("auto", "selects", "compositional", "budget", "revisit", "readreuse"):
        opts = dict(WITCHY_NATIVE_ARGUMENTS="off", WITCHY_NATIVE_INLINING="off")
        if mode == "budget":
            opts["WITCHY_NATIVE_OPT_BUDGET"] = "1"
        elif mode != "auto":
            opts["WITCHY_NATIVE_OPT_DISABLE"] = mode
        result = run(compiler, "build", choices, "-o", exe, "--target=native",
                     "--profile=release", WITCHY_NATIVE_CLIF="", **opts)
        assert run(exe, "--output").stdout == expected
        if mode in ("auto", "readreuse"):
            def lowered_body(name):
                return result.stderr.decode().split(f"; : {name} as lowered\n")[1].split("}", 1)[0]

            # The backend already eliminates the second load, too late to
            # expose the choice. Check both sides of that boundary.
            for name in ("restock", "sample"):
                code = lowered_body(name)
                assert code.count("load.") == (1 if mode == "auto" else 2), code
                assert code.count("trapnz") == 1, code
                assert ("select " in code) == (mode == "auto"), code
                optimized = result.stderr.decode().split(f"; {name} after Cranelift's mid-end\n")[1].split("}", 1)[0]
                assert ("brif " in optimized) == (mode == "readreuse"), optimized
            assert lowered_body("adjust").count("load.") == 2
            guarded = lowered_body("guarded_read")
            assert guarded.index("brif ") < guarded.index("trapnz") < guarded.index("load."), guarded
        for name in ("choose", "bias", "larger", "quotient", "guarded", "step", "checked"):
            marker = f"; {name} after Cranelift's mid-end\n"
            ir = result.stderr.decode().split(marker)[1].split("}", 1)[0]
            selected = name not in ("guarded", "quotient", "checked") and (
                mode in ("auto", "readreuse") or (mode == "revisit" and name != "larger")
            )
            if name == "larger":
                lowered = result.stderr.decode().split("; : larger as lowered\n")[1].split("}", 1)[0]
                assert ("select " in lowered) == selected, lowered
                assert ("umax " in ir) == selected and ("brif" in ir) != selected, ir
            else:
                assert ("select" in ir) == selected and ("brif" in ir) != selected, ir


def check_table_search():
    src = Path(tmp) / "tables.wy"
    # Exercise every first lane, a miss, and all four packing widths.
    sizes = (2, 3, 4, 8, 9, 15, 16, 17)
    widths, calls, indices = [], [], []
    for n in sizes:
        widths.append(f"""
fn position{n}(t: &[F64; {n}], key: F64) -> U64:
    for i in 0..{n}:
        if (*t)[i] == key:
            return i
    return {n}
""")
        numbers = ", ".join(f"{i}.0" for i in range(n))
        calls.append(f"""    let table{n}: [F64; {n}] = [{numbers}]
    for i in 0..{n + 1}:
        out.print_int(position{n}(&table{n}, F64.from_u64(i)))""")
        indices.extend(range(n + 1))
    src.write_text("""import console
import float\n""" + "".join(widths) + """\nfn locate(t: &[U64; 7], n: U64, key: U64) -> U64:
    let mut answer: U64 = 99
    let mut i: U64 = 0
    while i < n:
        if (*t)[i] <= key:
            i += 1
        else:
            answer = i
            i = n
    return answer

fn immediate(t: &[U64; 7], n: U64, key: U64) -> U64:
    for i in 0..n:
        if (*t)[i] == key:
            return i
    return n

fn early(t: &[U64; 7], n: U64, key: U64) -> U64:
    let mut chosen: U64 = 99
    for m in 0..n:
        if key < (*t)[m]:
            chosen = m
            break
    return chosen + 1

fn direct(t: &[U64; 7], key: U64) -> U64:
    let mut at: U64 = 0
    while at < 7:
        if (*t)[at] >= key:
            return at
        at += 1
    return 99

fn excess(t: &[U64; 7], n: U64, key: U64) -> U64:
    for i in 0..n:
        if (*t)[i] == key:
            return i
    return n

fn progress(t: &[U64; 7], key: U64, visits: &mut U64) -> U64:
    for i in 0..7:
        *visits += 1
        if (*t)[i] == key:
            return i
    return 7

fn lower(t: &[I64; 6], n: U64, key: I64) -> U64:
    for i in 0..n:
        if (*t)[i] < key:
            return i
    return n

fn first_at_least(t: &[F64; 7], key: F64, n: U64) -> U64:
    let mut i: U64 = 0
    while i < n:
        if (*t)[i] >= key:
            return i
        i += 1
    return n

fn stop(t: &[F64; 7], key: F64) -> U64:
    let mut i: U64 = 0
    let mut answer: U64 = 7
    while i < 7:
        if key < (*t)[i]:
            i += 1
        else:
            answer = i
            i = 7
    return answer

fn observed(t: &[F64; 7], key: F64, visits: &mut U64) -> U64:
    for i in 0..7:
        *visits += 1
        if (*t)[i] != key:
            return i
    return 7

fn ranked(t: &[F64; 5], n: U64, size: U64) -> U64:
    let mut score: U64 = 0
    for i in 0..size:
        let x = F64.from_u64(i % 29) / 13.0
        let mut chosen: U64 = 99
        let mut j: U64 = 0
        while j < n:
            if x < (*t)[j]:
                chosen = j
                j = n
            else:
                j += 1
        score += chosen
    return score

fn main(out: Console<Write>):
    let t: [U64; 7] = [3, 7, 7, 1, 15, 19, 23]
    let neg: [I64; 6] = [9, 6, 5, 3, 1, -3]
    let cut: [F64; 5] = [0.0, 0.25, 0.25, 0.75, 1.0]
    let mut visits: U64 = 0
    for i in 0..25:
        out.print_int(locate(&t, 7, i))
        out.print_int(locate(&t, 3, i))
        out.print_int(direct(&t, i))
        out.print_int(early(&t, 4, i))
        out.print_int(early(&t, 7, i))
        out.print_int(immediate(&t, 7, i))
        out.print_int(immediate(&t, 0, i))
        out.print_int(progress(&t, i, &mut visits))
    out.print_int(visits)
    out.print_int(excess(&t, 9, 3))
    out.print_int(excess(&t, 2, 90))
    out.print_int(lower(&neg, 6, -1))
    out.print_int(lower(&neg, 3, 1))
    out.print_int(ranked(&cut, 5, 53))
    out.print_int(ranked(&cut, 2, 31))
    let nan = F64.from_bits(9221120237041090561)
    let inf = F64.from_bits(9218868437227405312)
    let levels: [F64; 7] = [4.0, 4.0, -0.0, nan, 0.0, 3.0, inf]
    for i in 0..7:
        out.print_int(first_at_least(&levels, levels[i], 7))
        out.print_int(first_at_least(&levels, levels[i], 0))
        out.print_int(stop(&levels, levels[i]))
    out.print_int(stop(&levels, -1.0))
    visits = 0
    out.print_int(observed(&levels, 4.0, &mut visits))
    out.print_int(visits)
""" + "\n".join(calls) + "\n")
    table = [3, 7, 7, 1, 15, 19, 23]
    expected = []
    visits = 0
    for x in range(25):
        def above(n):
            return next((i for i, val in enumerate(table[:n]) if val > x), 99)
        eq = table.index(x) if x in table else len(table)
        visits += min(len(table), eq + 1)
        expected.extend([above(7), above(3), next((i for i, v in enumerate(table) if v >= x), 99),
                         above(4) + 1, above(7) + 1, eq, 0, eq])
    expected.extend([visits, 0, 2, 5, 3])
    for n, size in [(5, 53), (2, 31)]:
        cuts = [0, 0.25, 0.25, 0.75, 1][:n]
        expected.append(sum(next((j for j, t in enumerate(cuts) if (i % 29) / 13 < t), 99)
                            for i in range(size)))
    levels = [4.0, 4.0, -0.0, float("nan"), 0.0, 3.0, float("inf")]
    for key in levels:
        expected.extend([next((i for i, x in enumerate(levels) if x >= key), 7),
                         0, next((i for i, x in enumerate(levels) if not key < x), 7)])
    expected.extend([3, 2, 3])
    expected.extend(indices)
    output = "".join(f"{v}\n" for v in expected).encode()
    for disabled in ("", "tablesearch"):
        functions = inspected_functions(src, output, **isolated, WITCHY_NATIVE_OPT_DISABLE=disabled)
        for name in ("locate", "direct", "early", "immediate", "lower", "ranked"):
            code = functions[name]
            assert ("load.i64x2" in code and "ctz " in code) == (arm_counts and not disabled), (name, code)
        for name in ("first_at_least", "stop"):
            code = functions[name]
            assert ("load.f64x2" in code and "ctz " in code) == (arm_counts and not disabled), (name, code)
        for n in sizes:
            code = functions[f"position{n}"]
            assert ("ctz " in code and "extractlane" in code) == (arm_counts and not disabled and n <= 16), (n, code)
        assert "load.f64x2" not in functions["observed"], functions["observed"]
        for name in ("excess", "progress"):
            assert "load.i64x2" not in functions[name], functions[name]
        assert "trap" in functions["excess"], functions["excess"]


def check_thresholds():
    # Exercise ties, the neighboring binary64 values, zero, NaN and
    # infinity. Nested comparisons use different threshold orders.
    import math
    import struct

    def bits(x):
        return struct.unpack("Q", struct.pack("d", x))[0]
    ts = [0.0, -0.0, -1.0, 1 / 13, 7 / 13, math.inf, math.nan]
    ts += [struct.unpack("d", struct.pack("Q", bits(5 / 13) + n))[0] for n in (-1, 0, 1)]
    values = ", ".join(f"F64.from_bits({bits(t)})" for t in ts)
    source = Path(tmp) / "cutoffs.wy"
    source.write_text("""import console
import float

fn bucket(sample: U64) -> U64:
    if F64.from_u64(sample % 31) / 10.0 <= 0.3:
        return 1
    return 0

fn near(x: F64) -> Bool:
    return x > 0.5

fn via_helper(sample: U64) -> U64:
    if near(F64.from_u64(sample % 31) / 10.0):
        return 1
    return 0

fn above(t: F64, n: U64) -> U64:
    let mut total: U64 = 0
    for i in 0..n:
        if t <= F64.from_u64(i % 19) / 13.0:
            total += 1
    return total

fn search(thresholds: &[F64; 10], n: U64, m: U64) -> U64:
    let mut score: U64 = 0
    for i in 0..n:
        let key = F64.from_u64(i % 19) / 13.0
        for j in 0..m:
            if key < (*thresholds)[j]:
                score += j
    return score

fn update(thresholds: &mut [F64; 10], n: U64, m: U64) -> U64:
    let mut score: U64 = 0
    for i in 0..n:
        let key = F64.from_u64(i % 19) / 13.0
        for j in 0..m:
            if key < (*thresholds)[j]:
                score += j
            (*thresholds)[j] = key
    return score

fn full_width(raw: U64) -> U64:
    if F64.from_u64(raw) / 10.0 > 0.3:
        return 1
    return 0

fn main(out: Console<Write>):
    let mut table: [F64; 10] = [""" + values + """]
    for i in 0..32:
        out.print_int(bucket(i))
        out.print_int(via_helper(i))
    for j in 0..10:
        out.print_int(above(table[j], 53))
    out.print_int(search(&table, 0, 10))
    out.print_int(search(&table, 53, 5))
    out.print_int(search(&table, 53, 10))
    out.print_int(update(&mut table, 53, 10))
    out.print_int(full_width(18446744073709551615))
""")
    expected = [int(ok) for i in range(32) for ok in ((i % 31) / 10 <= 0.3, (i % 31) / 10 > 0.5)]
    keys = [(i % 19) / 13 for i in range(53)]
    expected += [sum(t <= k for k in keys) for t in ts]
    expected += [0, *(sum(j for k in keys for j, t in enumerate(ts[:n]) if k < t) for n in (5, 10))]
    score = 0
    for k in keys:
        score += sum(j for j, t in enumerate(ts) if k < t)
        ts = [k] * len(ts)
    expected += [score, 1]
    output = "".join(f"{v}\n" for v in expected).encode()
    for disabled in ("", "thresholds"):
        report = source.with_suffix("." + disabled + ".tsv")
        functions = inspected_functions(source, output, **isolated, WITCHY_NATIVE_ARGUMENTS="off",
                                        WITCHY_NATIVE_OPT_DISABLE=disabled,
                                        WITCHY_NATIVE_OPT_REPORT=str(report))
        with report.open() as stream:
            sites = {r["instance_key"].split("@")[0]: r["decisions"] for r in csv.DictReader(stream, delimiter="\t")
                     if r["pass"] == "thresholds" and r["status"] == "applied"}
        assert ("fdiv" in functions["bucket"]) == bool(disabled), functions["bucket"]
        if disabled:
            assert not sites
        else:
            assert set(sites) == {"bucket", "above", "search"}, sites
            assert "literal" in sites["bucket"] and "parameter" in sites["above"], sites
            assert "array(10)" in sites["search"] and "fcvt_to_uint_sat" in functions["search"], sites
            assert functions["search"].count("load.f64") == 1, functions["search"]
    helper = inspected_functions(source, output, WITCHY_NATIVE_ARGUMENTS="off")["via_helper"]
    assert "fdiv" not in helper and "call " not in helper, helper


def check_divisions():
    divisions = Path(tmp) / "divisions.wy"
    divisions.write_text("""import console

fn combined(a: U64, b: U64) -> U64:
    return a / b + a % b

fn main(console: Console<Write>):
    console.print_int(combined(79, 7))
    console.print_int(combined(100, 9))
""")
    divisions.with_suffix(".expected").write_bytes(b"13\n12\n")
    for disabled in ("", "intervals"):
        ir = body(divisions, "combined", WITCHY_NATIVE_INLINING="off",
                  WITCHY_NATIVE_OPT_DISABLE=disabled)
        assert "udiv" in ir and ("trapnz" in ir) == bool(disabled), ir


def check_continuation():
    # Two private helpers inline into separate blocks. The summed field
    # survives the middle call but the call itself must still execute.
    stable = Path(tmp) / "continuation.wy"
    stable.write_text("""import console

type Bounds:
    low: U64
    high: U64

fn limit(x: &Bounds) -> U64:
    return x.high

fn hash_value(x: &Bounds, n: U64) -> U64:
    let mut h = x.low
    for i in 0..n:
        h = (h * 31 + i) % 65521
        if h > 12000:
            h = (h + x.low) % 256
        if h == 0:
            h = 3
        if h % 7 == 5:
            h = h / 2
        if h < 17:
            h += 1
    return h

fn score(x: &Bounds, n: U64) -> U64:
    let a = limit(x)
    let b = hash_value(x, n)
    return a + b + limit(x)

fn main(console: Console<Write>):
    let x = Bounds(5, 19)
    let y = Bounds(11, 31)
    console.print_int(score(&x, 0))
    console.print_int(score(&y, 1))
""")
    stable.with_suffix(".expected").write_bytes(b"43\n232\n")
    for disable, count in [("", 1), ("continuations", 2)]:
        ir = body(stable, "score", WITCHY_NATIVE_OPT_DISABLE=disable)
        assert ir.count("load.i64") == count and ir.count("call fn") == 1, ir


def check_grid():
    # Carry a nested array through a loop and preserve the zero-trip result.
    grid = Path(tmp) / "grid.wy"
    grid.write_text("""import console

type Row:
    values: [U64; 3]
    index: U64

fn run(n: U64, bias: U64) -> U64:
    let mut row = Row([bias, 4, 7], 0)
    let mut total: U64 = 0
    while row.index < n:
        row.values[2] = (row.values[0] + row.values[1]) & 65535
        row.values[0] = row.values[1]
        row.values[1] = row.values[2]
        row.index += 1
        total += row.values[2]
    return total

fn main(console: Console<Write>):
    console.print_int(run(0, 7))
    console.print_int(run(3, 13))
""")
    grid.with_suffix(".expected").write_bytes(b"0\n76\n")
    for disable, stack in [("", False), ("nested", True)]:
        ir = body(grid, "run", WITCHY_NATIVE_OPT_DISABLE=disable)
        assert ("explicit_slot" in ir) == stack, ir
        assert ("load.i64" in ir) == stack and ("store " in ir) == stack, ir


def check_bins():
    # Both sides update a different field of the same mutable loan.
    bins = Path(tmp) / "bins.wy"
    bins.write_text("""import console

type Stats:
    threshold: U64
    low: U64
    high: U64

fn classify(stats: &mut Stats, weight: U64) -> U64:
    let threshold = stats.threshold
    if weight < threshold:
        stats.low += weight
    else:
        stats.high += weight
    return stats.threshold + weight

fn count(stats: &mut Stats, rounds: U64) -> U64:
    let mut result: U64 = 0
    let mut weight: U64 = 29
    for i in 0..rounds:
        weight = (weight * 37 + 19) & 65535
        result += classify(&mut *stats, weight)
    return result

fn main(console: Console<Write>):
    let mut s = Stats(22000, 0, 0)
    console.print_int(count(&mut s, 0))
    console.print_int(count(&mut s, 5))
    console.print_int(s.low)
    console.print_int(s.high)
""")
    bins.with_suffix(".expected").write_bytes(b'0\n264522\n1092\n153430\n')
    # The two stores are disjoint from threshold on every incoming
    # path. Either field propagation or scalar read reuse suffices.
    for disable, loads in [("", 3), ("diamonds", 3), ("readreuse", 3), ("diamonds,readreuse", 4)]:
        ir = body(bins, "count", WITCHY_NATIVE_OPT_DISABLE=disable)
        assert ir.count("load.i64") == loads, ir


def check_assigned():
    # Different available field values become one demanded block parameter.
    assigned = Path(tmp) / "assigned.wy"
    assigned.write_text("""import console

type Pair:
    x: U64
    y: U64

fn route(row: &mut Pair, n: U64) -> U64:
    if n < 8:
        row.x = n + 7
    else:
        row.x = n * 3
    return row.x + 1

fn main(console: Console<Write>):
    let mut row = Pair(5, 7)
    console.print_int(route(&mut row, 3))
    console.print_int(row.x)
    console.print_int(route(&mut row, 11))
    console.print_int(row.x)
""")
    assigned.with_suffix(".expected").write_bytes(b"11\n10\n34\n33\n")
    for disabled in ("", "diamonds"):
        ir = body(assigned, "route", WITCHY_NATIVE_INLINING="off",
                  WITCHY_NATIVE_OPT_DISABLE=disabled)
        assert ir.count("store ") == 2 and ir.count("load.i64") == int(bool(disabled)), ir
    original = assigned.read_text()
    # Independent fields need two columns. Identical incoming SSA
    # values share one column without dropping either observable store.
    for same in (False, True):
        pair = original.replace("return row.x + 1", "return row.x + row.y")
        for expr in ("n + 7", "n * 3"):
            other = "value" if same or expr == "n + 7" else "n"
            pair = pair.replace("row.x = " + expr,
                                f"let value = {expr}\n        row.x = value\n        row.y = {other}")
        assigned.write_text(pair)
        assigned.with_suffix(".expected").write_bytes(
            b"20\n10\n66\n33\n" if same else b"20\n10\n44\n33\n")
        report = Path(tmp) / f"pair-{same}.tsv"
        ir = body(assigned, "route", **isolated, WITCHY_NATIVE_OPT_REPORT=str(report))
        assert "load.i64" not in ir and len(re.findall(r"^ +store(?:\.i64)? ", ir, re.M)) == 4, ir
        with report.open() as stream:
            assert any(row["pass"] == "regions" and row["instance_key"].startswith("route@")
                       and f"parameters={1 if same else 2}" in row["decisions"]
                       and row["decisions"].count("=forward(") == 2
                       for row in csv.DictReader(stream, delimiter="\t"))
    assigned.with_suffix(".expected").write_bytes(b"11\n10\n34\n33\n")
    helper = original.replace("fn route", "fn tick(row: &mut Pair):\n    row.y += 1\n\nfn route")
    helper = helper.replace("return row.x + 1", "tick(row)\n    return row.x + 1")
    assigned.write_text(helper)
    for disabled in ("", "diamonds"):
        ir = body(assigned, "route", **isolated, WITCHY_NATIVE_OPT_DISABLE=disabled)
        assert "call fn" in ir and ir.count("load.i64") == int(bool(disabled)), ir
    if arm_counts or platform.machine() in ("x86_64", "AMD64"):
        # Nine checked products survive the call. Keeping the field in
        # another register competes with them for callee-saved registers.
        products = "\n".join(f"    let p{i} = n * {i}" for i in range(5, 14))
        uses = " + ".join(f"p{i}" for i in range(5, 14))
        assigned.with_suffix(".expected").write_bytes(b"253\n10\n924\n33\n")
        # Compare values from a predecessor, local live-through values,
        # and a control where the products are evaluated after the call.
        for label, site, crowded in (("incoming", "if n < 8:", True),
                                     ("local", "tick(row)", True),
                                     ("later", "return row.x + 1", False)):
            assigned.write_text(helper.replace("    " + site, products + "\n    " + site)
                                .replace("return row.x + 1", f"return {uses} + row.x"))
            report = Path(tmp) / f"pressure-{label}.tsv"
            ir = body(assigned, "route", **isolated, WITCHY_NATIVE_OPT_REPORT=str(report))
            assert "call fn" in ir and ("load.i64" in ir) == crowded, ir
            with report.open() as stream:
                assert any(row["pass"] == "regions" and row["instance_key"].startswith("route@")
                           and ("pressure=1" in row["decisions"]) == crowded
                           and ("=pressure" in row["decisions"]) == crowded
                           for row in csv.DictReader(stream, delimiter="\t"))
    assigned.write_text(helper.replace("row.y += 1", "row.x += 1"))
    assigned.with_suffix(".expected").write_bytes(b"12\n11\n35\n34\n")
    assert "load.i64" in body(assigned, "route", **isolated)
    assigned.write_text(original)
    assigned.write_text(assigned.read_text().replace("row.x = n * 3", "row.y = n * 3"))
    assigned.with_suffix(".expected").write_bytes(b"11\n10\n11\n10\n")
    assert "load.i64" in body(assigned, "route", WITCHY_NATIVE_INLINING="off")


def check_stable_loop():
    # A pre-loop field survives every latch only if no path writes it.
    stable_loop = Path(tmp) / "stable-loop.wy"
    stable_loop.write_text("""import console

type Acc:
    rate: U64
    hits: U64

fn tick(row: &mut Acc, amount: U64):
    row.hits += amount

fn accumulate(row: &mut Acc, n: U64) -> U64:
    let mut sum = row.rate
    for i in 0..n:
        tick(row, i)
        sum += row.rate
    return sum

fn main(console: Console<Write>):
    let mut row = Acc(7, 1)
    console.print_int(accumulate(&mut row, 0))
    console.print_int(accumulate(&mut row, 5))
    console.print_int(row.hits)
""")
    stable_loop.with_suffix(".expected").write_bytes(b"7\n42\n11\n")
    for disabled in ("", "diamonds"):
        ir = body(stable_loop, "accumulate", WITCHY_NATIVE_INLINING="off",
                  WITCHY_NATIVE_OPT_DISABLE=disabled)
        assert "call fn" in ir and ir.count("load.i64") == (2 if disabled else 1), ir
    original = stable_loop.read_text()
    stable_loop.write_text(original.replace("row.hits += amount",
                                            "row.hits += amount\n    if amount == 2:\n        row.rate += 1"))
    stable_loop.with_suffix(".expected").write_bytes(b"7\n45\n11\n")
    ir = body(stable_loop, "accumulate", WITCHY_NATIVE_INLINING="off")
    assert ir.count("load.i64") == 2, ir
    stable_loop.write_text(original.replace("tick(row, i)", """if i == 2:
            row.rate += 1
            continue
        tick(row, i)"""))
    stable_loop.with_suffix(".expected").write_bytes(b"7\n37\n9\n")
    # Both paths consume the incoming rate. The continue edge carries
    # the updated value, while tick only changes hits on the other path.
    # Either propagation pass suffices. Keep the original full fallback
    # when both are disabled.
    for disabled in ("", "diamonds", "fieldcycle", "diamonds,fieldcycle"):
        ir = body(stable_loop, "accumulate", **isolated, WITCHY_NATIVE_OPT_DISABLE=disabled)
        assert "store " in ir and "call fn" in ir and "trapnz" in ir, ir
        assert ir.count("load.i64") == (3 if disabled == "diamonds,fieldcycle" else 1), ir


def check_cursor():
    # Carry the stored value around the loop without moving any stores.
    cursor = Path(tmp) / "cursor.wy"
    cursor.write_text("""import console

type Cursor:
    count: U64
    other: U64

fn advance(row: &mut Cursor, n: U64) -> U64:
    let before = row.count
    for i in 0..n:
        row.count += i + 1
    return before

fn main(console: Console<Write>):
    let mut row = Cursor(7, 11)
    console.print_int(advance(&mut row, 0))
    console.print_int(row.count)
    console.print_int(advance(&mut row, 5))
    console.print_int(row.count)
""")
    cursor.with_suffix(".expected").write_bytes(b"7\n7\n7\n22\n")
    for disabled in ("", "diamonds", "diamonds,fieldcycle"):
        ir = body(cursor, "advance", WITCHY_NATIVE_INLINING="off",
                  WITCHY_NATIVE_OPT_DISABLE=disabled)
        assert ir.count("load.i64") == (2 if disabled == "diamonds,fieldcycle" else 1), ir
        assert "store " in ir and "uadd_overflow" in ir, ir
    original = cursor.read_text()
    cursor.write_text(original.replace("row.count +=", "row.other = i\n        row.count +="))
    for disabled in ("", "diamonds", "diamonds,fieldcycle"):
        ir = body(cursor, "advance", **isolated, WITCHY_NATIVE_OPT_DISABLE=disabled)
        assert ir.count("load.i64") == (2 if disabled == "diamonds,fieldcycle" else 1), ir
        assert len(re.findall(r"^ +store(?:\.i64)? ", ir, re.M)) == 2, ir
    # Exchange the two carried fields simultaneously on every latch.
    cursor.write_text(original.replace("let before = row.count", "let before = row.count + row.other")
                      .replace("row.count += i + 1",
                               "let old = row.count\n        row.count = row.other\n        row.other = old"))
    cursor.with_suffix(".expected").write_bytes(b"18\n7\n18\n11\n")
    ir = body(cursor, "advance", **isolated)
    assert ir.count("load.i64") == 2 and len(re.findall(r"^ +store(?:\.i64)? ", ir, re.M)) == 2, ir
    cursor.write_text(original.replace("row.count +=", "if i == 2:\n            continue\n        row.count +="))
    cursor.with_suffix(".expected").write_bytes(b"7\n7\n7\n19\n")
    body(cursor, "advance", WITCHY_NATIVE_INLINING="off")
    cursor.write_text(original.replace("Cursor(7,", "Cursor(18446744073709551612,"))
    outcomes = []
    for disabled in ("", "diamonds"):
        run(compiler, "build", cursor, "-o", exe, "--target=native", "--profile=release",
            WITCHY_NATIVE_INLINING="off", WITCHY_NATIVE_OPT_DISABLE=disabled)
        result = subprocess.run([exe, "--output"], capture_output=True, timeout=10)
        assert result.returncode
        outcomes.append((result.returncode, result.stdout))
    assert outcomes[0] == outcomes[1]


def check_exact_tails():
    source = Path(tmp) / "exact.wy"
    cases = [(2, 12), (3, 13), (0, 14), (0, 15), (2**64 - 16, 15), (3, 35)]
    source.write_text("import console\n" + "".join(f"""
fn fixed_{k}(seed: U64) -> U64:
    let mut total = seed
    let mut i: U64 = {start}
    while i < {start + count}:
        total += i % 17
        i += 1
    return total
""" for k, (start, count) in enumerate(cases)) +
        "\nfn main(console: Console<Write>):\n" +
        "".join(f"    console.print_int(fixed_{k}(7))\n" for k in range(len(cases))))
    expected = [7 + sum(i % 17 for i in range(start, start + count)) for start, count in cases]
    for factor in ("auto", "2", "4"):
        report = Path(tmp) / f"tails-{factor}.tsv"
        result = run(compiler, "build", source, "-o", exe, "--target=native", "--profile=release",
                     WITCHY_NATIVE_CLIF="fixed_", WITCHY_NATIVE_OPT_REPORT=str(report),
                     WITCHY_NATIVE_UNROLL=factor, **isolated)
        assert list(map(int, run(exe, "--output").stdout.split())) == expected
        decisions = {row["instance_key"].split("@")[0]: row["decisions"]
                     for row in csv.DictReader(report.open(), delimiter="\t") if row["pass"] == "unroll"}
        for k, (_, count) in enumerate(cases):
            width = (4, 4, 2, 2, 2, 4)[k] if factor == "auto" else int(factor)
            decision = decisions[f"fixed_{k}"]
            assert f"partial-{width}," in decision and f"tail={count % width}" in decision, decision
            code = result.stderr.decode().split(f"; fixed_{k} after Cranelift's mid-end\n")[1].split("}", 1)[0]
            assert code.count("brif") == 1, code


    # A break must skip the scalar tail too. A continue after the step
    # enters the next copy. The maximum endpoint must not wrap.
    exits = Path(tmp) / "counted-exits.wy"
    template = """fn NAME(start: U64, end: U64, stop: U64, skip: U64) -> U64:
    let mut total: U64 = 0
    let mut i = START
    while i < END:
        if i == stop:
            break
        i += 1
        if i == skip:
            continue
        total += i % 17
    return total

"""
    source = "import console\n\n"
    for name, start, end in (("dynamic", "start", "end"), ("small", "0", "4"), ("odd", "0", "11")):
        source += template.replace("NAME", name).replace("START", start).replace("END", end)
    source += """fn main(console: Console<Write>):
    for n in 0..12:
        for stop in 0..13:
            for skip in 0..13:
                console.print_int(dynamic(0, n, stop, skip))
                console.print_int(small(0, n, stop, skip))
                console.print_int(odd(0, n, stop, skip))
    console.print_int(dynamic(18446744073709551608, 18446744073709551615, 0, 0))
"""
    exits.write_text(source)
    answers = [sum((i + 1) % 17 for i in range(min(limit, stop)) if i + 1 != skip)
               for n in range(12) for stop in range(13) for skip in range(13) for limit in (n, 4, 11)]
    answers.append(sum(i % 17 for i in range(2**64 - 7, 2**64)))
    exits.with_suffix(".expected").write_text("".join(f"{v}\n" for v in answers))
    for factor in ("auto", "1", "2", "4"):
        report = Path(tmp) / f"exits-{factor}.tsv"
        body(exits, "dynamic", **isolated, WITCHY_NATIVE_UNROLL=factor, WITCHY_NATIVE_OPT_REPORT=str(report))
        with report.open() as stream:
            rows = {r["instance_key"].split("@")[0]: r for r in csv.DictReader(stream, delimiter="\t")
                    if r["pass"] == "unroll"}
        if factor == "1":
            assert rows["dynamic"]["status"] == "disabled"
            continue
        width = "2" if factor == "auto" else factor
        for name in ("dynamic", "small", "odd"):
            decision = rows[name]["decisions"]
            shape = "full" if name == "small" and factor == "auto" else "partial-" + width
            assert shape in decision and "exits=2" in decision, decision
        assert f"tail={11 % int(width)}" in rows["odd"]["decisions"]


    # Predicate summaries must work even without inlining or unswitching.
    helper = "fn same(a: U64, b: U64) -> Bool:\n    return a == b\n\n"
    wrapped = source.replace("fn dynamic", helper + "fn dynamic").replace(
        "if i == stop:", "let done = same(i, stop)\n        if done:").replace(
        "if i == skip:", "if same(i, skip):")
    exits.write_text(wrapped)
    log = Path(tmp) / "wrapped-exits.tsv"
    body(exits, "dynamic", **isolated, WITCHY_NATIVE_OPT_DISABLE="unswitch", WITCHY_NATIVE_OPT_REPORT=str(log))
    with log.open() as stream:
        decision = next(r["decisions"] for r in csv.DictReader(stream, delimiter="\t")
                        if r["pass"] == "unroll" and r["instance_key"].startswith("dynamic@"))
    assert "partial-2" in decision and "exits=2" in decision, decision

    # An early return consumes the accumulated state at that lane.
    # Cover full copies, dynamic tails and a constant odd remainder.
    exits.write_text(source.replace("            break", "            return total"))
    log = Path(tmp) / "return-exits.tsv"
    body(exits, "dynamic", **isolated, WITCHY_NATIVE_OPT_REPORT=str(log))
    with log.open() as stream:
        returns = {r["instance_key"].split("@")[0]: r["decisions"]
                   for r in csv.DictReader(stream, delimiter="\t") if r["pass"] == "unroll"}
    for name, shape in (("dynamic", "partial-2"), ("small", "full"), ("odd", "tail=1")):
        assert shape in returns[name] and "exits=2" in returns[name], returns

    # A nested terminal branch can reach the next lane through continue.
    # A separate break must still bypass the tail and the pending addition.
    nested = source[:source.index("        if i == stop:")] + """        i += 1
        if i == skip:
            if i == stop:
                return total + 100
            else:
                continue
        if i == stop:
            break
        total += i % 17
    return total

fn main(console: Console<Write>):
    for n in 0..12:
        for stop in 0..13:
            for skip in 0..13:
                console.print_int(dynamic(0, n, stop, skip))
"""
    exits.write_text(nested)
    scores = [sum(i % 17 for i in range(1, n + 1) if (not stop or i < stop) and i != skip)
              + 100 * (0 < stop <= n and stop == skip)
              for n in range(12) for stop in range(13) for skip in range(13)]
    exits.with_suffix(".expected").write_text("".join(f"{v}\n" for v in scores))
    log = Path(tmp) / "nested-exits.tsv"
    body(exits, "dynamic", **isolated, WITCHY_NATIVE_OPT_REPORT=str(log))
    assert "partial-2" in log.read_text() and "exits=3" in log.read_text()

    # The skipped update would divide by zero in the first copy.
    guarded = "import console\n\n" + template.replace("NAME", "dynamic").replace(
        "START", "start").replace("END", "end").replace("i % 17", "12 / (i - 2)")
    guarded += """fn main(console: Console<Write>):
    console.print_int(dynamic(1, 10, 5, 2))
    console.print_int(dynamic(1, 10, 1, 3))
"""
    exits.write_text(guarded)
    exits.with_suffix(".expected").write_bytes(b"22\n0\n")
    log = Path(tmp) / "exit-failure.tsv"
    body(exits, "dynamic", **isolated, WITCHY_NATIVE_OPT_REPORT=str(log))
    assert "exits=2" in log.read_text()
    exits.write_text(guarded.replace("10, 5, 2", "10, 5, 3"))
    failures = []
    for factor in ("1", "auto", "4"):
        run(compiler, "build", exits, "-o", exe, "--target=native", "--profile=release",
            WITCHY_NATIVE_UNROLL=factor, **isolated)
        failed = subprocess.run([exe, "--output"], capture_output=True, timeout=10)
        assert failed.returncode and not failed.stdout, failed
        failures.append(failed.returncode)
    assert len(set(failures)) == 1

    # A continue before the step can leave the same counter at the header.
    exits.write_text(guarded.replace("        i += 1\n", "").replace(
        "        total +=", "        i += 1\n        total +="))
    log = Path(tmp) / "exit-unstable.tsv"
    run(compiler, "build", exits, "-o", exe, "--target=native", "--profile=release",
        WITCHY_NATIVE_OPT_REPORT=str(log), **isolated)
    with log.open() as stream:
        row = next(r for r in csv.DictReader(stream, delimiter="\t")
                   if r["pass"] == "unroll" and r["instance_key"].startswith("dynamic@"))
    assert "unsupported-body" in row["decisions"], row


def check_arithmetic():
    arithmetic = Path(tmp) / "arithmetic.wy"
    arithmetic.write_text("""import console

fn weighted(total: U64, i: U64) -> U64:
    return total + i * 7 + 11

fn rolling(total: U64, i: U64) -> U64:
    return (total * 11 + i) % 65521

fn fractions(total: U64, i: U64) -> U64:
    return total + i / (i + 1) + i % (i + 2)

fn choose_value(total: U64, i: U64) -> U64:
    if i < 3:
        return total
    return total + i

""" + "".join(f"""fn accumulate_{name}(n: U64, start: U64) -> U64:
    let mut total = start
    for i in 0..n:
        total = {name}(total, i)
    return total

""" for name in ("weighted", "rolling", "fractions", "choose_value")) +
        "fn main(console: Console<Write>):\n" +
        "".join(f"    console.print_int(accumulate_{name}({n}, 17))\n"
                for name in ("weighted", "rolling", "fractions", "choose_value") for n in (0, 3, 4, 9)))
    answers = []
    for step in (lambda t, i: t + i * 7 + 11, lambda t, i: (t * 11 + i) % 65521,
                 lambda t, i: t + i // (i + 1) + i % (i + 2), lambda t, i: t if i < 3 else t + i):
        for n in (0, 3, 4, 9):
            total = 17
            for i in range(n):
                total = step(total, i)
            answers.append(total)
    for setting in ("", "arithmetic", "joined"):
        report = Path(tmp) / ("arithmetic-" + setting + ".tsv")
        result = run(compiler, "build", arithmetic, "-o", exe, "--target=native",
                     "--profile=release", WITCHY_NATIVE_CLIF="accumulate_",
                     WITCHY_NATIVE_OPT_DISABLE=setting, WITCHY_NATIVE_OPT_REPORT=str(report))
        assert list(map(int, run(exe, "--output").stdout.split())) == answers
        loops = {row["instance_key"].split("@")[0]: row["status"]
                 for row in csv.DictReader(report.open(), delimiter="\t") if row["pass"] == "unroll"}
        assert loops["accumulate_fractions"] != "applied"
        assert loops["accumulate_choose_value"] != "applied"
        for name, copies in (("weighted", 4), ("rolling", 2)):
            unrolled = setting != "arithmetic"
            assert (loops["accumulate_" + name] == "applied") == unrolled
            marker = f"; accumulate_{name} after Cranelift's mid-end\n"
            code = result.stderr.decode().split(marker)[1].split("}", 1)[0]
            assert "call " not in code
            # The initial seed and every residue fit the multiplication.
            # The tail inherits that bound through the main loop header.
            sites = copies + 1 if unrolled else 1
            reduced = name == "rolling" and setting != "joined"
            assert code.count("umul_overflow") == (0 if reduced else sites), code
            if name == "rolling":
                multiplies = sum(" = imul" in line and line.endswith(" = 11") for line in code.splitlines())
                assert multiplies == (sites if reduced else 0), code
                assert code.count("trapnz") == (sites if reduced else 2 * sites), code

    # A large seed can overflow before the first reduction. Keep both
    # entry checks even if the driver only executes the zero-trip path.
    arithmetic.write_text(arithmetic.read_text().replace(
        "accumulate_rolling(0, 17)", "accumulate_rolling(0, 18446744073709551615)"))
    arithmetic.with_suffix(".expected").write_text("".join(
        str(18446744073709551615 if i == 4 else value) + "\n" for i, value in enumerate(answers)))
    code = body(arithmetic, "accumulate_rolling")
    assert code.count("umul_overflow") == 2, code

    recurrence = Path(tmp) / "recurrence.wy"
    recurrence.write_text("""import console

fn evolve(n: U64, seed: U64) -> U64:
    let mut a = seed
    let mut b = seed
    for i in 0..n:
        a = (a * 5 + 3) & 65535
        b = (3 + 5 * b) & 65535
    return a + b

fn main(console: Console<Write>):
    for i in 0..64:
        console.print_int(evolve(i, i + 1))
""")
    expected = []
    for n in range(64):
        value = n + 1
        for _ in range(n):
            value = (value * 5 + 3) & 65535
        expected.append(2 * value)
    recurrence.with_suffix(".expected").write_text("".join(f"{x}\n" for x in expected))
    for disabled in ("", "carried", "induction"):
        code = body(recurrence, "evolve", **isolated, WITCHY_NATIVE_OPT_DISABLE=disabled)
        assert code.count("umul_overflow") == (2 if disabled else 1), code

    # An inlined return and a branch join both forward a latch value.
    # One different arm must keep the accumulators separate.
    for delta in (3, 4):
        recurrence.write_text(f"""import console

fn step(x: U64) -> U64:
    return (3 + 5 * x) & 65535

fn evolve(n: U64, seed: U64) -> U64:
    let mut a = seed
    let mut b = seed
    for i in 0..n:
        a = (a * 5 + 3) & 65535
        if i < 8:
            b = step(b)
        else:
            b = (b * 5 + {delta}) & 65535
    return a + b

fn main(console: Console<Write>):
    for i in 0..64:
        console.print_int(evolve(i, i + 1))
""")
        expected = []
        for n in range(64):
            a = b = n + 1
            for i in range(n):
                a = (a * 5 + 3) & 65535
                b = (b * 5 + (3 if i < 8 else delta)) & 65535
            expected.append(a + b)
        recurrence.with_suffix(".expected").write_text("".join(f"{x}\n" for x in expected))
        code = body(recurrence, "evolve")
        assert code.count("umul_overflow") == (1 if delta == 3 else 3), code
        assert "call " in body(recurrence, "evolve", **isolated)

    # Equivalent recurrences must retain their carried latency through
    # temporary locals, compound writes and private helpers.
    chains = Path(tmp) / "chains.wy"
    variants = {
        "direct": "total = total * 3",
        "compound": "total *= 3",
        "temporary": "let product = total * 3\n        total = product",
        "wrapped": "let product = triple(total)\n        total = product",
        "independent": "let product = i * 3\n        total += product",
    }
    chains.write_text("""import console

fn triple(x: U64) -> U64:
    return x * 3

""" + "".join(f"""fn chain_{name}(n: U64, seed: U64) -> U64:
    let mut total = seed
    for i in 0..n:
        {expr}
    return total

""" for name, expr in variants.items()) +
        "fn main(console: Console<Write>):\n" +
        "".join(f"    console.print_int(chain_{name}({n}, 2))\n"
                for name in variants for n in (0, 1, 5, 9)))
    expected = [2 + 3 * n * (n - 1) // 2 if name == "independent" else 2 * 3 ** n
                for name in variants for n in (0, 1, 5, 9)]
    for setting in ("auto", "4"):
        report = Path(tmp) / f"chains-{setting}.tsv"
        run(compiler, "build", chains, "-o", exe, "--target=native", "--profile=release",
            WITCHY_NATIVE_UNROLL=setting, WITCHY_NATIVE_OPT_REPORT=str(report))
        assert list(map(int, run(exe, "--output").stdout.split())) == expected
        decisions = {row["instance_key"].split("@")[0]: row["decisions"]
                     for row in csv.DictReader(report.open(), delimiter="\t") if row["pass"] == "unroll"}
        for name in variants:
            decision = decisions["chain_" + name]
            depth = 1 if name == "independent" else 3
            width = 4 if setting == "4" or depth == 1 else 2
            assert f"chain={depth}," in decision and f"partial-{width}," in decision, decision

    # Each update consumes the previous iteration's other accumulator.
    # The last variant overwrites one input and breaks the cycle.
    cycles = Path(tmp) / "cycles.wy"
    updates = {"double": "prior * 2", "copy": "prior", "open": "i * 2"}
    cycles.write_text("""import console

""" + "".join(f"""fn rotate_{name}(start: U64) -> U64:
    let mut a: U64 = 2
    let mut b: U64 = 3
    let mut i = start
    while i < 10:
        let prior = a
        a = b * 3
        b = {expr}
        i += 1
    return a + b

""" for name, expr in updates.items()) +
        "fn main(console: Console<Write>):\n" +
        "".join(f"    console.print_int(rotate_{name}({n}))\n"
                for name in updates for n in (10, 9, 5, 0)))
    expected = []
    for name in updates:
        for start in (10, 9, 5, 0):
            a, b = 2, 3
            for i in range(start, 10):
                a, b = b * 3, {"double": a * 2, "copy": a, "open": i * 2}[name]
            expected.append(a + b)
    report = Path(tmp) / "cycles.tsv"
    run(compiler, "build", cycles, "-o", exe, "--target=native", "--profile=release",
        WITCHY_NATIVE_OPT_REPORT=str(report))
    assert list(map(int, run(exe, "--output").stdout.split())) == expected
    decisions = {row["instance_key"].split("@")[0]: row["decisions"]
                 for row in csv.DictReader(report.open(), delimiter="\t") if row["pass"] == "unroll"}
    for name, depth, width in (("double", 3, 2), ("copy", 2, 4), ("open", 1, 4)):
        decision = decisions["rotate_" + name]
        assert f"chain={depth}," in decision and f"partial-{width}," in decision, decision

    # Distinguish simultaneously live names from distinct SSA values.
    # The generated range index and explicit copies cost no arithmetic.
    pressure = Path(tmp) / "pressure.wy"
    pressure.write_text("""import console

fn serial(n: U64) -> U64:
    let mut total: U64 = 0
    let mut i: U64 = 0
    while i < n:
        let x = i + 1
        let y = x + 1
        let z = y + 1
        total += z
        i += 1
    return total

fn together(n: U64) -> U64:
    let mut total: U64 = 0
    let mut i: U64 = 0
    while i < n:
        let x = i + 1
        let y = i
        let z = i
        total += x + y + z
        i += 1
    return total

fn ranged(n: U64) -> U64:
    let mut total: U64 = 0
    for i in 0..n:
        let x = i + 1
        let y = x + 1
        let z = y + 1
        total += z
    return total

fn distinct(n: U64, x: U64, y: U64, z: U64) -> U64:
    let mut total: U64 = 0
    let mut i: U64 = 0
    while i < n:
        total += x + y + z
        i += 1
    return total

fn snapshot(n: U64) -> U64:
    let mut total: U64 = 0
    let mut i: U64 = 0
    while i < n:
        let old = i
        i += 1
        total += old + i
    return total

fn main(console: Console<Write>):
    console.print_int(serial(0))
    console.print_int(serial(13))
    console.print_int(together(0))
    console.print_int(together(13))
    console.print_int(ranged(0))
    console.print_int(ranged(13))
    console.print_int(distinct(13, 1, 2, 3))
    console.print_int(distinct(0, 3, 2, 1))
    console.print_int(snapshot(13))
    console.print_int(snapshot(0))
""")
    report = Path(tmp) / "pressure.tsv"
    run(compiler, "build", pressure, "-o", exe, "--target=native", "--profile=release",
        WITCHY_NATIVE_OPT_REPORT=str(report))
    assert run(exe, "--output").stdout == b"0\n117\n0\n247\n0\n117\n78\n0\n169\n0\n"
    decisions = {row["instance_key"].split("@")[0]: row["decisions"]
                 for row in csv.DictReader(report.open(), delimiter="\t") if row["pass"] == "unroll"}
    for name, count, live, values, width in (("serial", 6, 4, 4, 4), ("together", 6, 6, 4, 4),
                                             ("ranged", 7, 4, 4, 4), ("distinct", 6, 6, 6, 2),
                                             ("snapshot", 4, 4, 4, 4)):
        decision = decisions[name]
        assert f"locals={count}," in decision and f"partial-{width}," in decision, decision
        assert f"live={live},values={values}," in decision, decision

    # Count variable divisions on both sides of an abstraction boundary.
    split = Path(tmp) / "split.wy"
    split.write_text("""import console

fn quotient(n: U64, d: U64) -> U64:
    return n / d

fn parts(n: U64, d: U64) -> U64:
    return n / d + n % d

""" + "".join(f"""fn sum_{kind}(n: U64) -> U64:
    let mut total: U64 = 0
    for i in 0..n:
        let radix = 1 + i % 13
        total += {expr}
    return total

""" for kind, expr in (("direct", "i / radix + i % radix"),
                       ("mixed", "quotient(i, radix) + i % radix"),
                       ("wrapped", "parts(i, radix)"))) +
        "fn main(console: Console<Write>):\n" +
        "".join(f"    console.print_int(sum_{kind}({n}))\n"
                for kind in ("direct", "mixed", "wrapped") for n in (0, 1, 35)))
    expected = [sum(i // (1 + i % 13) + i % (1 + i % 13) for i in range(n))
                for n in (0, 1, 35)]
    split.with_suffix(".expected").write_text("".join(f"{value}\n" for value in expected * 3))
    for kind in ("direct", "mixed", "wrapped"):
        report = Path(tmp) / f"{kind}.tsv"
        code = body(split, "sum_" + kind, WITCHY_NATIVE_OPT_REPORT=str(report))
        decision = next(row["decisions"] for row in csv.DictReader(report.open(), delimiter="\t")
                        if row["pass"] == "unroll" and row["instance_key"].startswith("sum_" + kind + "@"))
        assert "pressure-or-division" in decision and "divisions=2" in decision, decision
        assert code.count("udiv") == 1, code
    forced = body(split, "sum_direct", WITCHY_NATIVE_UNROLL="2")
    assert forced.count("udiv") == 3, forced


def check_mixed_invariants():
    source = Path(tmp) / "mixed.wy"
    source.write_text("""import console
import iter

fn mix(x: U8, key: U8, mask: U8) -> U8:
    return (x & 63) ^ U8.truncate(U8.to_u64(key ^ 11) * U8.to_u64(mask))

fn paint(dst: &mut [U8], src: &[U8], key: U8, mask: U8):
    for i in 0..dst.len():
        dst[i] = mix(src[i], key, mask)

fn sum(src: &[U8], key: U8, mask: U8) -> U64:
    let mut total: U64 = 0
    for i in 0..src.len():
        total += U8.to_u64(mix(src[i], key, mask))
    return total

fn pipeline(src: &[U8], stop: U64, key: U8, mask: U8) -> U64:
    let mut total: U64 = 0
    for byte in map(0..stop, fn(i: U64) -> U8: src[i]):
        total += U8.to_u64(mix(byte, key, mask))
    return total

fn producer(src: &[U8], stop: U64, key: U8, mask: U8) -> U64:
    let mut total: U64 = 0
    for byte in map(0..stop, fn(i: U64) -> U8: mix(src[i], key, mask)):
        total += U8.to_u64(byte)
    return total

fn screened(src: &[U8], stop: U64, key: U8, mask: U8, cutoff: U8) -> U64:
    let mut total: U64 = 0
    for byte in filter(map(0..stop, fn(i: U64) -> U8: mix(src[i], mask, key)), fn(x: U8) -> Bool: x > cutoff):
        total += U8.to_u64(byte)
    return total

fn three_captures(src: &[U8], n: U64, a: U8, b: U8, c: U8) -> U64:
    let mut total: U64 = 0
    for byte in map(0..n, fn(i: U64) -> U8: ((src[i] ^ a) | b) & c):
        total += U8.to_u64(byte)
    return total

fn three(dst: &mut [U8], src: &[U8], a: U8, b: U8, c: U8):
    for i in 0..dst.len():
        dst[i] = ((src[i] ^ a) | b) & c

fn main(console: Console<Write>):
    let mut src: [U8; 35] = [79; 35]
    src[17] = 99
    let mut dst: [U8; 35] = [0; 35]
    for i in 0..36:
        let key = U8.truncate(i + 197)
        let mask = U8.truncate(i + 129)
        paint(dst.slice_mut(), src.slice(), key, mask)
        console.print_int(U8.to_u64(dst[17]))
        console.print_int(U8.to_u64(dst[34]))
        console.print_int(sum(src.slice(), key, mask))
        console.print_int(pipeline(src.slice(), i, key, mask))
        console.print_int(producer(src.slice(), i, key, mask))
        console.print_int(screened(src.slice(), i, key, mask, 96))
        console.print_int(three_captures(src.slice(), i, key, mask, U8.truncate(i)))
    three(dst.slice_mut(), src.slice(), 18, 23, 91)
    console.print_int(U8.to_u64(dst[17]))
""")
    expected = []
    for n in range(36):
        invariant = ((n + 197) ^ 11) * (n + 129) % 256
        values = [(79 & 63) ^ invariant] * 35
        values[17] = (99 & 63) ^ invariant
        expected.extend([values[17], values[34], sum(values), sum(values[:n]), sum(values[:n])])
        swapped = ((n + 129) ^ 11) * (n + 197) % 256
        filtered = [(v ^ invariant) ^ swapped for v in values[:n]]
        expected.append(sum(v for v in filtered if v > 96))
        expected.append(sum((((99 if j == 17 else 79) ^ (n + 197)) | (n + 129)) & n for j in range(n)))
    expected.append(((99 ^ 18) | 23) & 91)
    source.with_suffix(".expected").write_text("".join(f"{v}\n" for v in expected))
    for name in ("paint", "sum", "pipeline", "producer", "screened"):
        ir = body(source, name, **isolated)
        assert ir.count("load.i8x16") == 1, ir
        prefix = ir.split("load.i8x16")[0]
        assert "imul " in prefix and "splat.i8x16" in prefix, ir
        assert "load.i8x16" not in body(source, name, WITCHY_NATIVE_OPT_DISABLE="zipmaps", **isolated)
    for name in ("three", "three_captures"):
        assert "load.i8x16" not in body(source, name, **isolated)


def check_computed_fill():
    source = Path(tmp) / "computed-fill.wy"
    source.write_text("""import console

fn shade(x: U8) -> U8:
    return U8.truncate(U8.to_u64(x) * U8.to_u64(x)) ^ 91

fn painted(dst: &mut [U8], n: U64, key: U8):
    for i in 0..n:
        dst[i] = shade(key)

fn staged_fill(dst: &mut [U8], n: U64, key: U8):
    let mut i: U64 = 1
    while i < n:
        let low = key & 63
        let high = low | 128
        dst[i] = high ^ 7
        i += 1

fn checked_fill(dst: &mut [U8], n: U64, key: U8):
    for i in 0..n:
        dst[i] = U8.truncate(U8.to_u64(key) - 1)

fn main(console: Console<Write>):
    let mut d: [U8; 49] = [0; 49]
    checked_fill(d.slice_mut(), 0, 0)
    for n in 0..49:
        painted(d.slice_mut(), n, U8.truncate(n + 207))
        if n > 0:
            console.print_int(U8.to_u64(d[n - 1]))
        staged_fill(d.slice_mut(), n, U8.truncate(n + 201))
        console.print_int(U8.to_u64(d[0]))
        console.print_int(U8.to_u64(d[n]))
        if n > 1:
            console.print_int(U8.to_u64(d[n - 1]))
    checked_fill(d.slice_mut(), 49, 5)
    console.print_int(U8.to_u64(d[48]))
""")
    expected = []
    for n in range(49):
        shade = (n + 207) ** 2 % 256 ^ 91
        if n:
            expected.append(shade)
        expected.extend([shade if n else 0, 0])
        if n > 1:
            expected.append((((n + 201) & 63) | 128) ^ 7)
    source.with_suffix(".expected").write_text("".join(f"{x}\n" for x in expected + [4]))
    for name in ("painted", "staged_fill"):
        ir = body(source, name, **isolated)
        assert "splat.i8x16" in ir and "load.i8x16" not in ir, ir
        assert "splat.i8x16" in ir.split("brif ", 1)[0] and ir.count("store.i8x16") == 1, ir
        assert "i8x16" not in body(source, name, WITCHY_NATIVE_OPT_DISABLE="maps", **isolated)
    assert "i8x16" not in body(source, "checked_fill", **isolated)


def check_map_extents():
    source = Path(tmp) / "map-extents.wy"
    source.write_text("""import console

fn from_input(dst: &mut [U8], src: &[U8], start: U64):
    let mut i = start
    while i < src.len():
        dst[i] = src[i] | src[i]
        i += 1

fn from_second(dst: &mut [U8], a: &[U8], b: &[U8]):
    let mut i: U64 = 1
    while i < b.len():
        dst[i] = a[i] ^ b[i]
        i += 1

fn constant_end(dst: &mut [U8], a: &[U8]):
    let mut i: U64 = 2
    while i < 34:
        dst[i] = a[i]
        i += 1

fn main(console: Console<Write>):
    let a: [U8; 35] = [11; 35]
    let b: [U8; 33] = [14; 33]
    let mut d: [U8; 36] = [42; 36]
    from_input(d.slice_mut(), a.slice(), 18446744073709551615)
    console.print_int(U8.to_u64(d[3]))
    from_input(d.slice_mut(), a.slice(), 2)
    console.print_int(U8.to_u64(d[1]))
    console.print_int(U8.to_u64(d[2]))
    console.print_int(U8.to_u64(d[34]))
    console.print_int(U8.to_u64(d[35]))
    from_second(d.slice_mut(), a.slice(), b.slice())
    console.print_int(U8.to_u64(d[32]))
    console.print_int(U8.to_u64(d[33]))
    constant_end(d.slice_mut(), a.slice())
    console.print_int(U8.to_u64(d[1]))
    console.print_int(U8.to_u64(d[32]))
""")
    source.with_suffix(".expected").write_bytes(b"42\n42\n11\n11\n42\n5\n11\n5\n11\n")
    for name, loads in (("from_input", 1), ("from_second", 2), ("constant_end", 1)):
        ir = body(source, name, **isolated)
        assert ir.count("load.i8x16") == loads and "store " in ir, ir
    assert "i8x16" not in body(source, "from_input", **isolated, WITCHY_NATIVE_OPT_DISABLE="maps")

    # The outer guard is implied by the header. Restrict the skipped
    # branch to the vector prefix and keep the original checked tail.
    guarded = source.read_text().replace(
        "        dst[i] = a[i] ^ b[i]",
        "        if b.len() > i:\n            dst[i] = a[i] ^ b[i]")
    source.write_text(guarded)
    assert body(source, "from_second", **isolated).count("load.i8x16") == 2
    assert "i8x16" not in body(source, "from_second", WITCHY_NATIVE_OPT_DISABLE="conditions", **isolated)
    # The other source has a different extent despite supplying the same lanes.
    source.write_text(guarded.replace("if b.len() > i:", "if a.len() > i:"))
    assert "i8x16" not in body(source, "from_second", **isolated)


def check_map_select():
    source = Path(tmp) / "byte-select.wy"
    program = """import console

fn classify(x: U8, threshold: U8, key: U8) -> U8:
    if x < threshold:
        return x ^ key
    return x & 127

fn route(key: U8, byte: U8, threshold: U8) -> U8:
    return classify(byte, threshold, key)

fn paint(dst: &mut [U8], src: &[U8], threshold: U8, key: U8):
    for i in 0..dst.len():
        dst[i] = route(key, src[i], threshold)

fn main(console: Console<Write>):
    let mut src: [U8; 67] = [0; 67]
    let mut dst: [U8; 67] = [0; 67]
    for i in 0..67:
        src[i] = U8.truncate(i * 31)
    paint(dst.slice_mut(), src.slice(), 124, 91)
    for i in 0..67:
        console.print_int(U8.to_u64(dst[i]))
"""
    raw = [i * 31 & 255 for i in range(67)]

    def check(text, expected):
        source.write_text(text)
        source.with_suffix(".expected").write_text("".join(f"{n}\n" for n in expected))
        return body(source, "paint", **isolated)

    code = check(program, [x ^ 91 if x < 124 else x & 127 for x in raw])
    assert "load.i8x16" in code and "bitselect" in code, code
    # A complete chunk returns directly to the packed body.
    loop = next(b for b in code.split("\nblock") if "load.i8x16" in b)
    header = re.match(r"\d+", loop).group()
    assert re.search(r"brif [^\n]*\bblock" + header + r"\b", loop), loop
    assert "load.i8x16" not in body(source, "paint", WITCHY_NATIVE_OPT_DISABLE="mapcalls", **isolated)
    # The second call keeps the predicate operands dynamic across private calls.
    helpers = """fn widened(x: U8) -> U64:
    return U8.to_u64(x)

fn widen(x: U8) -> U64:
    return widened(x)

fn above(a: U8, b: U8) -> Bool:
    return widen(b) < widen(a)

"""
    nested = program.replace("fn classify", helpers + "fn classify").replace(
        "x < threshold", "above(threshold, x)").replace(
        "    paint(dst.slice_mut()", "    paint(dst.slice_mut(), src.slice(), 89, 11)\n    paint(dst.slice_mut()")
    source.write_text(nested)
    code = body(source, "paint")
    assert "load.i8x16" in code and "bitselect" in code, code
    for switch in ("latemaps", "lateconditions", "dependencies", "mapcalls"):
        assert "load.i8x16" not in body(source, "paint", WITCHY_NATIVE_OPT_DISABLE=switch), switch

    # With a single caller, private demand removes the threshold parameter.
    single = nested.replace("    paint(dst.slice_mut(), src.slice(), 89, 11)\n", "")
    code = check(single, [x ^ 91 if x < 124 else x & 127 for x in raw])
    assert "load.i8x16" in code and "bitselect" in code, code
    assert "load.i8x16" not in body(source, "paint", WITCHY_NATIVE_OPT_DISABLE="conditions", **isolated)
    shifted = single.replace("widen(b) < widen(a)", "widen(b) < widen(a) + 1")
    assert "load.i8x16" not in check(shifted, [x ^ 91 if x < 125 else x & 127 for x in raw])

    # The wrapper can precede the specialized comparison in discovery order.
    compound = single.replace("above(threshold, x)", "meets(threshold, x)").replace(
        "fn classify", "fn meets(a: U8, b: U8) -> Bool:\n    return above(a, b) || a == b\n\nfn classify")
    code = check(compound, [x ^ 91 if x <= 124 else x & 127 for x in raw])
    assert "load.i8x16" in code and "bitselect" in code, code
    for options in ({"WITCHY_NATIVE_OPT_DISABLE": "revisitconditions"}, {"WITCHY_NATIVE_OPT_BUDGET": "1"}):
        assert "load.i8x16" not in body(source, "paint", **options, **isolated)
    # A fixed wrapper operand can feed both positions of a dynamic callee.
    equal = compound.replace("above(a, b) || a == b", "!above(a, b) && !above(b, a)")
    code = check(equal, [x ^ 91 if x == 124 else x & 127 for x in raw])
    assert "load.i8x16" in code and "bitselect" in code, code
    shifted = compound.replace("widen(b) < widen(a)", "widen(b) + 1 < widen(a)")
    assert "load.i8x16" not in check(shifted, [x ^ 91 if x + 1 < 124 or x == 124 else x & 127 for x in raw])

    direct = """import console

fn paint(dst: &mut [U8], src: &[U8], threshold: U8, key: U8):
    for i in 0..dst.len():
        let x = src[i]
        let mut value = x & 127
        if x < threshold:
            value = x ^ key
        dst[i] = value

fn main(console: Console<Write>):
    let mut src: [U8; 67] = [0; 67]
    let mut dst: [U8; 67] = [0; 67]
    for i in 0..67:
        src[i] = U8.truncate(i * 31)
    paint(dst.slice_mut(), src.slice(), 124, 91)
    for i in 0..67:
        console.print_int(U8.to_u64(dst[i]))
"""
    expected = [x ^ 91 if x < 124 else x & 127 for x in raw]
    code = check(direct, expected)
    assert "load.i8x16" in code and "bitselect" in code, code
    assert "load.i8x16" not in body(source, "paint", WITCHY_NATIVE_OPT_DISABLE="conditions", **isolated)
    guarded = direct.replace("if x < threshold:", "if i < dst.len() && x < threshold:")
    code = check(guarded, expected)
    assert "load.i8x16" in code and "bitselect" in code, code
    # A shorter varying predicate still matters on lanes after the cutoff.
    code = check(guarded.replace("i < dst.len()", "i < 19"),
                 [x ^ 91 if i < 19 and x < 124 else x & 127 for i, x in enumerate(raw)])
    assert "load.i8x16" not in code, code
    both = direct.replace("value = x & 127", "value = x").replace(
        "value = x ^ key", "value = value ^ key\n        else:\n            value = value & 127")
    code = check(both, expected)
    assert "load.i8x16" in code and "bitselect" in code, code

    # If the conditional stream is short, the original branch controls whether it traps.
    short = """import console

fn paint(dst: &mut [U8], src: &[U8], limit: U8, flags: &[U8]):
    for i in 0..dst.len():
        let x = src[i]
        let mut value = x & 127
        if x < limit:
            value = flags[i]
        dst[i] = value

fn main(console: Console<Write>):
    let mut src: [U8; 67] = [0; 67]
    let mut dst: [U8; 67] = [0; 67]
    for i in 0..67:
        src[i] = U8.truncate(i)
    // Exercise both sides of the extent guard with one compiled function.
    let full: [U8; 67] = [99; 67]
    paint(dst.slice_mut(), src.slice(), 17, full.slice())
    let flags: [U8; 17] = [99; 17]
    paint(dst.slice_mut(), src.slice(), 17, flags.slice())
    for i in 0..67:
        console.print_int(U8.to_u64(dst[i]))
"""
    code = check(short, [99] * 17 + list(range(17, 67)))
    assert code.count("load.i8x16") == 2 and "bitselect" in code, code
    source.write_text(short.replace("17, flags.slice()", "18, flags.slice()"))
    failures = []
    for mode in ("off", "on"):
        run(compiler, "build", source, "-o", exe, "--target=native", "--profile=release",
            WITCHY_NATIVE_OPT=mode, **isolated)
        result = subprocess.run([exe, "--output"], capture_output=True, timeout=10)
        assert result.returncode != 0 and not result.stdout, result
        failures.append(result.returncode)
    assert failures[0] == failures[1]

    # Resolve the same ordering through a branchy callee and reversed arguments.
    earlier = program.replace("fn classify(", """fn earlier(limit: U8, x: U8) -> Bool:
    if x == limit:
        return false
    return limit > x

fn classify(""").replace("x < threshold", "earlier(threshold, x)")
    code = check(earlier, [x ^ 91 if x < 124 else x & 127 for x in raw])
    assert "load.i8x16" in code and "bitselect" in code, code
    for disabled in ("predicates", "conditions"):
        assert "load.i8x16" not in body(source, "paint", WITCHY_NATIVE_OPT_DISABLE=disabled, **isolated)
    combined = earlier.replace("if earlier(threshold, x):", "if earlier(threshold, x) || x == threshold:")
    code = check(combined, [x ^ 91 if x <= 124 else x & 127 for x in raw])
    assert "load.i8x16" in code and "bitselect" in code, code
    # The same summary must reach an iterator producer before stream planning.
    pipeline = earlier.split("fn paint")[0].replace("import console", "import console\nimport iter")
    pipeline += """fn screened(src: &[U8], stop: U64, threshold: U8, key: U8, cutoff: U8) -> U64:
    let mut total: U64 = 0
    for byte in filter(map(0..stop, fn(i: U64) -> U8: route(key, src[i], threshold)), fn(x: U8) -> Bool: x > cutoff):
        total += U8.to_u64(byte)
    return total

fn main(console: Console<Write>):
    let mut src: [U8; 67] = [0; 67]
    for i in 0..67:
        src[i] = U8.truncate(i * 31)
    for n in 0..68:
        console.print_int(screened(src.slice(), n, 124, 91, 65))
"""
    mapped = [x ^ 91 if x < 124 else x & 127 for x in raw]
    source.write_text(pipeline)
    source.with_suffix(".expected").write_text("".join(
        f"{sum(x for x in mapped[:n] if x > 65)}\n" for n in range(68)))
    code = body(source, "screened", **isolated)
    assert "load.i8x16" in code and "bitselect" in code, code

    # A third independent operand cannot use a two-value ordering table.
    three = combined.replace("|| x == threshold", "|| x == key").replace("124, 91", "124, 155")
    code = check(three, [x ^ 155 if x < 124 or x == 155 else x & 127 for x in raw])
    assert "load.i8x16" not in code, code

    # An earlier caller operation shifts the select's mask index.
    changed = program.replace("src[i], threshold", "src[i] ^ 7, threshold")
    changed = changed.replace("return x ^ key", "return key").replace("return x & 127", "return 33")
    code = check(changed, [91 if (x ^ 7) < 124 else 33 for x in raw])
    assert "load.i8x16" in code and "bitselect" in code, code
    # The condition is invariant while the selected values vary by lane.
    code = check(program.replace("x < threshold", "key >= threshold"), [x & 127 for x in raw])
    assert "load.i8x16" in code, code

    # Speculating either subtraction across the branch could introduce a trap.
    safe = program.replace("return x ^ key", "return U8.truncate(U8.to_u64(threshold) - U8.to_u64(x))")
    safe = safe.replace("return x & 127", "return U8.truncate(U8.to_u64(x) - U8.to_u64(threshold))")
    code = check(safe, [abs(x - 124) for x in raw])
    assert "load.i8x16" not in code, code


def check_map_formals():
    source = Path(tmp) / "map-formals.wy"
    program = """import console

fn mix(x: U8, a: U8, y: U8, b: U8) -> U8:
    return (x & a) ^ (y | b)

fn route(a: U8, y: U8, b: U8, x: U8, ignored: U8) -> U8:
    return mix(x, a, y, b)

fn paint(dst: &mut [U8], src: &[U8], flags: &[U8], lo: U8, hi: U8):
    for i in 0..dst.len():
        dst[i] = route(lo, flags[i], hi, src[i], src[i])

fn main(console: Console<Write>):
    let mut src: [U8; 35] = [71; 35]
    let mut flags: [U8; 35] = [13; 35]
    let mut dst: [U8; 35] = [0; 35]
    src[16] = 33
    flags[34] = 85
    paint(dst.slice_mut(), src.slice(), flags.slice(), 63, 128)
    for i in 0..35:
        console.print_int(U8.to_u64(dst[i]))
"""
    source.write_text(program)
    expected = [((33 if i == 16 else 71) & 63) ^ ((85 if i == 34 else 13) | 128)
                for i in range(35)]
    source.with_suffix(".expected").write_bytes("".join(f"{n}\n" for n in expected).encode())
    code = body(source, "paint", **isolated)
    assert code.count("load.i8x16") == 2 and "bxor" in code, code
    assert "load.i8x16" not in body(source, "paint", WITCHY_NATIVE_OPT_DISABLE="mapcalls", **isolated)
    direct = program.replace("route(lo, flags[i], hi, src[i], src[i])",
                             "(src[i] & lo) ^ (flags[i] | hi)")
    source.write_text(direct)
    assert body(source, "paint", **isolated).count("load.i8x16") == 2

    # Only the ignored actual reads the short stream. Its bounds check must survive.
    short = program.replace("flags[i], hi, src[i], src[i]", "src[i], hi, src[i], flags[i]")
    short = short.replace("[13; 35]", "[13; 17]").replace("flags: [U8; 35]", "flags: [U8; 17]")
    source.write_text(short.replace("flags[34]", "flags[16]"))
    outcomes = []
    for mode in ("off", "on"):
        run(compiler, "build", source, "-o", exe, "--target=native", "--profile=release",
            WITCHY_NATIVE_OPT=mode, **isolated)
        result = subprocess.run([exe, "--output"], capture_output=True, timeout=10)
        assert result.returncode != 0
        outcomes.append((result.returncode, result.stdout))
    assert outcomes[0] == outcomes[1], outcomes


def check_map_expressions():
    source = Path(tmp) / "expressions.wy"
    source.write_text("""import console

fn square_byte(x: U8) -> U8:
    return U8.truncate(U8.to_u64(x) * U8.to_u64(x))

fn encode(key: U8, x: U8) -> U8:
    return square_byte((x & 63) ^ key) | 128

fn staged(dst: &mut [U8], src: &[U8], key: U8):
    for i in 0..dst.len():
        let byte = src[i]
        let masked = byte & 63
        let toggled = masked ^ key
        let product = square_byte(toggled)
        dst[i] = product | 128

fn named_encode(key: U8, x: U8) -> U8:
    let masked = x & 63
    let toggled = masked ^ key
    let product = square_byte(toggled)
    return product | 128

fn named(dst: &mut [U8], src: &[U8], key: U8):
    for i in 0..dst.len():
        dst[i] = named_encode(key, src[i])

fn oversized(key: U8, x: U8) -> U8:
    return encode(key, x) ^ 7

fn packed(dst: &mut [U8], src: &[U8], key: U8):
    for i in 0..dst.len():
        dst[i] = encode(key, src[i])

fn direct(dst: &mut [U8], src: &[U8], key: U8):
    for i in 0..dst.len():
        dst[i] = U8.truncate(U8.to_u64((src[i] & 63) ^ key) * U8.to_u64((src[i] & 63) ^ key)) | 128

fn mixed(dst: &mut [U8], src: &[U8], key: U8):
    for i in 0..dst.len():
        dst[i] = square_byte((src[i] & 63) ^ key) | 128

fn fallback(dst: &mut [U8], src: &[U8], key: U8):
    for i in 0..dst.len():
        dst[i] = oversized(key, src[i])

fn project(key: U8, x: U8) -> U8:
    return x

fn earlier(x: U8) -> U8:
    let result = x ^ 17
    let ignored = result & 63
    return result

fn constant_byte(x: U8) -> U8:
    return 42

fn projected(dst: &mut [U8], src: &[U8], key: U8):
    for i in 0..dst.len():
        dst[i] = earlier(project(key, src[i]))

fn copied(dst: &mut [U8], src: &[U8], key: U8):
    for i in 0..dst.len():
        dst[i] = project(key, src[i])

fn constant_map(dst: &mut [U8], src: &[U8]):
    for i in 0..dst.len():
        dst[i] = constant_byte(src[i])

fn main(console: Console<Write>):
    let mut a: [U8; 35] = [0; 35]
    let mut b: [U8; 35] = [0; 35]
    for i in 0..35:
        a[i] = U8.truncate(i * 23)
    packed(b.slice_mut(), a.slice(), 75)
    for i in 0..35:
        console.print_int(U8.to_u64(b[i]))
    direct(b.slice_mut(), a.slice(), 75)
    for i in 0..35:
        console.print_int(U8.to_u64(b[i]))
    mixed(b.slice_mut(), a.slice(), 75)
    for i in 0..35:
        console.print_int(U8.to_u64(b[i]))
    staged(b.slice_mut(), a.slice(), 75)
    for i in 0..35:
        console.print_int(U8.to_u64(b[i]))
    named(b.slice_mut(), a.slice(), 75)
    for i in 0..35:
        console.print_int(U8.to_u64(b[i]))
    fallback(b.slice_mut(), a.slice(), 75)
    for i in 0..35:
        console.print_int(U8.to_u64(b[i]))
    projected(b.slice_mut(), a.slice(), 75)
    for i in 0..35:
        console.print_int(U8.to_u64(b[i]))
    copied(b.slice_mut(), a.slice(), 75)
    for i in 0..35:
        console.print_int(U8.to_u64(b[i]))
    constant_map(b.slice_mut(), a.slice())
    for i in 0..35:
        console.print_int(U8.to_u64(b[i]))
""")
    encoded = [((((i * 23) & 63) ^ 75) ** 2 & 255) | 128 for i in range(35)]
    raw = [i * 23 & 255 for i in range(35)]
    expected = encoded * 5 + [v ^ 7 for v in encoded] + [v ^ 17 for v in raw] + raw + [42] * 35
    source.with_suffix(".expected").write_text("".join(f"{v}\n" for v in expected))
    for name in ("projected", "copied", "constant_map"):
        ir = body(source, name, **isolated)
        assert "i8x16" in ir, ir
        assert "i8x16" not in body(source, name, **isolated, WITCHY_NATIVE_OPT_DISABLE="mapcalls")
    for name in ("direct", "mixed", "packed", "named", "staged"):
        ir = body(source, name, **isolated)
        assert ir.count("load.i8x16") == 1 and "bxor" in ir and "bor" in ir, ir
    assert "load.i8x16" in body(source, "direct", **isolated, WITCHY_NATIVE_OPT_DISABLE="mapcalls")
    assert "load.i8x16" not in body(source, "mixed", **isolated, WITCHY_NATIVE_OPT_DISABLE="mapcalls")
    assert "load.i8x16" not in body(source, "packed", **isolated, WITCHY_NATIVE_OPT_DISABLE="mapcalls")
    assert "load.i8x16" not in body(source, "staged", **isolated, WITCHY_NATIVE_OPT_DISABLE="mapcalls")
    assert "load.i8x16" not in body(source, "named", **isolated, WITCHY_NATIVE_OPT_DISABLE="mapcalls")
    assert "load.i8x16" not in body(source, "fallback", **isolated)


    source.write_text("""import console

fn checked_byte(key: U8, x: U8) -> U8:
    let ignored = U8.truncate(U8.to_u64(x) - U8.to_u64(key))
    return x ^ key

fn transform(dst: &mut [U8], src: &[U8], key: U8):
    for i in 0..dst.len():
        dst[i] = checked_byte(key, src[i])

fn main(console: Console<Write>):
    let mut dst: [U8; 32] = [0; 32]
    let src: [U8; 32] = [1; 32]
    transform(dst.slice_mut(), src.slice(), 2)
    console.print_int(U8.to_u64(dst[0]))
""")
    failures = []
    for disabled in ("", "mapcalls"):
        result = run(compiler, "build", source, "-o", exe, "--target=native", "--profile=release",
                     WITCHY_NATIVE_CLIF="transform", WITCHY_NATIVE_OPT_DISABLE=disabled, **isolated)
        assert b"load.i8x16" not in result.stderr
        stopped = subprocess.run([exe, "--output"], capture_output=True, timeout=10)
        assert stopped.returncode != 0 and not stopped.stdout, stopped
        failures.append(stopped.returncode)
    assert failures[0] == failures[1]


def check_maps():
    maps = Path(tmp) / "maps.wy"
    maps.write_text("""import console

fn transform(bytes: &mut [U8], key: U8):
    let mut i: U64 = 0
    while i < bytes.len():
        bytes[i] = bytes[i] ^ key
        i += 1

fn merge(dst: &mut [U8], src: &[U8], flags: U8):
    for i in 0..dst.len():
        dst[i] = flags | src[i]

fn reset(dst: &mut [U8], value: U8):
    for i in 0..dst.len():
        dst[i] = value

fn carry(bytes: &mut [U8], key: U8):
    let mut i: U64 = 1
    while i < bytes.len():
        bytes[i] = bytes[i - 1] ^ key
        i += 1

fn duplicate(dst: &mut [U8], src: &[U8]):
    for i in 0..dst.len():
        dst[i] = src[i]

fn zip_bytes(dst: &mut [U8], src: &[U8], mask: &[U8]):
    for i in 0..dst.len():
        dst[i] = src[i] ^ mask[i]

fn mix(left: U8, right: U8) -> U8:
    return left ^ right

fn swap_mix(x: U8, y: U8) -> U8:
    return mix(y, x)

fn same_operand(x: U8, y: U8) -> U8:
    return x | x

fn wrapped(dst: &mut [U8], src: &[U8], mask: &[U8]):
    for i in 0..dst.len():
        dst[i] = swap_mix(src[i], mask[i])

fn keyed(dst: &mut [U8], src: &[U8], mask: &[U8], key: U8):
    for i in 0..dst.len():
        dst[i] = (src[i] ^ mask[i]) | key

fn keyed_helper(dst: &mut [U8], src: &[U8], mask: &[U8], key: U8):
    for i in 0..dst.len():
        let flags = key | mask[i]
        dst[i] = swap_mix(flags, src[i])

fn combine(left: U8, right: U8, flags: U8) -> U8:
    return mix(left, right | flags)

fn permute(flags: U8, mask: U8, x: U8) -> U8:
    return combine(x, mask, flags)

fn extracted(dst: &mut [U8], src: &[U8], mask: &[U8], key: U8):
    for i in 0..dst.len():
        dst[i] = permute(key, mask[i], src[i])

fn repeated_input(dst: &mut [U8], src: &[U8], key: U8):
    for i in 0..dst.len():
        dst[i] = same_operand(src[i], key)

fn twice(x: U8) -> U8:
    return U8.truncate(U8.to_u64(x) + U8.to_u64(x))

fn second(x: U8, y: U8) -> U8:
    return twice(y)

fn route(x: U8, y: U8) -> U8:
    return second(y, x)

fn unary(dst: &mut [U8], src: &[U8]):
    for i in 0..dst.len():
        dst[i] = twice(src[i])

fn routed(dst: &mut [U8], src: &[U8], check: &[U8]):
    for i in 0..dst.len():
        dst[i] = route(src[i], check[i])

fn main(console: Console<Write>):
    let mut a: [U8; 35] = [65; 35]
    let mut b: [U8; 35] = [0; 35]
    transform(a.slice_mut(), 32)
    merge(b.slice_mut(), a.slice(), 8)
    reset(a.slice_mut(), 42)
    console.print_int(U8.to_u64(b[32]) + U8.to_u64(a[14]))
    carry(b.slice_mut(), 1)
    console.print_int(U8.to_u64(b[31]))
    let mut c: [U8; 35] = [0; 35]
    duplicate(c.slice_mut(), a.slice())
    console.print_int(U8.to_u64(c[34]))
    zip_bytes(c.slice_mut(), b.slice(), a.slice())
    console.print_int(U8.to_u64(c[31]))
    console.print_int(U8.to_u64(c[34]))
    wrapped(c.slice_mut(), b.slice(), a.slice())
    console.print_int(U8.to_u64(c[34]))
    keyed(c.slice_mut(), b.slice(), a.slice(), 16)
    console.print_int(U8.to_u64(c[31]))
    console.print_int(U8.to_u64(c[34]))
    keyed_helper(c.slice_mut(), b.slice(), a.slice(), 80)
    console.print_int(U8.to_u64(c[31]))
    console.print_int(U8.to_u64(c[34]))
    extracted(c.slice_mut(), b.slice(), a.slice(), 80)
    console.print_int(U8.to_u64(c[31]))
    console.print_int(U8.to_u64(c[34]))
    repeated_input(c.slice_mut(), a.slice(), 255)
    console.print_int(U8.to_u64(c[31]))
    console.print_int(U8.to_u64(c[34]))
    unary(c.slice_mut(), a.slice())
    console.print_int(U8.to_u64(c[32]))
    routed(c.slice_mut(), b.slice(), a.slice())
    console.print_int(U8.to_u64(c[31]))
    console.print_int(U8.to_u64(c[34]))
""")
    for disabled in ("", "maps", "mapcalls"):
        result = run(compiler, "build", maps, "-o", exe, "--target=native",
                     "--profile=release", WITCHY_NATIVE_CLIF="", WITCHY_NATIVE_OPT_DISABLE=disabled)
        assert run(exe, "--output").stdout == b"147\n104\n42\n66\n67\n67\n82\n83\n18\n19\n18\n19\n42\n42\n84\n208\n210\n"
        for name in ("transform", "merge", "reset", "carry", "duplicate", "zip_bytes", "wrapped",
                     "keyed", "keyed_helper", "extracted", "repeated_input", "unary", "routed"):
            marker = f"; {name} after Cranelift's mid-end\n"
            ir = result.stderr.decode().split(marker)[1].split("}", 1)[0]
            packed = name != "carry" and disabled != "maps"
            if name in ("wrapped", "keyed_helper", "extracted", "repeated_input", "unary", "routed") and disabled == "mapcalls":
                packed = False
            if name in ("duplicate", "zip_bytes", "wrapped", "keyed", "keyed_helper", "extracted"):
                packed = packed and platform.machine() in ("arm64", "aarch64", "x86_64", "AMD64")
            assert ("i8x16" in ir) == packed, (name, ir)
            if packed:
                assert "store " in ir
                assert ("load.i8x16" in ir) == (name != "reset")
                if name in ("zip_bytes", "wrapped", "keyed", "keyed_helper", "extracted"):
                    assert ir.count("load.i8x16") == 2 and "bxor" in ir, ir

    # The ignored input still has a checked read. Its short extent
    # must force scalar execution before the second complete chunk.
    maps.write_text(maps.read_text().split("fn main(")[0] + """fn main(console: Console<Write>):
    let mut dst: [U8; 35] = [0; 35]
    let src: [U8; 35] = [7; 35]
    let short: [U8; 31] = [1; 31]
    routed(dst.slice_mut(), src.slice(), short.slice())
    console.print_int(U8.to_u64(dst[31]))
""")
    failures = []
    for disabled in ("", "mapcalls"):
        result = run(compiler, "build", maps, "-o", exe, "--target=native", "--profile=release",
                     WITCHY_NATIVE_CLIF="routed", WITCHY_NATIVE_OPT_DISABLE=disabled, **isolated)
        assert (b"i8x16" in result.stderr) == (not disabled)
        stopped = subprocess.run([exe, "--output"], capture_output=True, timeout=10)
        assert stopped.returncode != 0 and not stopped.stdout, stopped
        failures.append(stopped.returncode)
    assert failures[0] == failures[1]


def check_arithmetic_maps():
    arithmetic_maps = Path(tmp) / "arithmetic-maps.wy"
    arithmetic_maps.write_text("""import console

fn subtract(a: U8, b: U8) -> U8:
    return U8.truncate(U64.wrapping_sub(U8.to_u64(a), U8.to_u64(b)))

fn reverse(a: U8, b: U8) -> U8:
    return subtract(b, a)

fn biased(a: U8) -> U8:
    return reverse(a, 197)

fn invert(a: U8) -> U8:
    return a ^ 165

fn shift_bytes(dst: &mut [U8], src: &[U8]):
    for i in 0..dst.len():
        dst[i] = biased(src[i])

fn mask_bytes(dst: &mut [U8], src: &[U8]):
    for i in 0..dst.len():
        dst[i] = invert(src[i])

fn mix(dst: &mut [U8], key: U8):
    for i in 0..dst.len():
        let value = reverse(dst[i], key)
        dst[i] = value

fn product(dst: &mut [U8], x: &[U8], y: &[U8]):
    for i in 0..dst.len():
        dst[i] = U8.truncate(U8.to_u64(x[i]) * U8.to_u64(y[i]))

fn plus(dst: &mut [U8], x: &[U8], key: U8):
    for i in 0..dst.len():
        dst[i] = U8.truncate(U8.to_u64(x[i]) + U8.to_u64(key))

fn delta(dst: &mut [U8], x: &[U8], key: U8):
    for i in 0..dst.len():
        dst[i] = U8.truncate(U64.wrapping_sub(U8.to_u64(key), U8.to_u64(x[i])))

fn checked(dst: &mut [U8], x: &[U8], key: U8):
    for i in 0..dst.len():
        dst[i] = U8.truncate(U8.to_u64(key) - U8.to_u64(x[i]))

fn main(console: Console<Write>):
    let mut a: [U8; 35] = [250; 35]
    let mut b: [U8; 35] = [13; 35]
    let mut c: [U8; 35] = [0; 35]
    a[15] = 0
    a[31] = 255
    b[17] = 97
    product(c.slice_mut(), a.slice(), b.slice())
    for i in 0..35:
        console.print_int(U8.to_u64(c[i]))
    plus(c.slice_mut(), a.slice(), 63)
    for i in 0..35:
        console.print_int(U8.to_u64(c[i]))
    delta(c.slice_mut(), a.slice(), 3)
    for i in 0..35:
        console.print_int(U8.to_u64(c[i]))
    checked(c.slice_mut(), a.slice(), 255)
    for i in 0..35:
        console.print_int(U8.to_u64(c[i]))
    shift_bytes(c.slice_mut(), a.slice())
    for i in 0..35:
        console.print_int(U8.to_u64(c[i]))
    mask_bytes(c.slice_mut(), a.slice())
    for i in 0..35:
        console.print_int(U8.to_u64(c[i]))
    mix(a.slice_mut(), 3)
    for i in 0..35:
        console.print_int(U8.to_u64(a[i]))
""")
    x, y = [250] * 35, [13] * 35
    x[15], x[31], y[17] = 0, 255, 97
    expected = ([a * b for a, b in zip(x, y)] + [a + 63 for a in x] +
                [3 - a for a in x] + [255 - a for a in x] + [197 - a for a in x] +
                [a ^ 165 for a in x] + [3 - a for a in x])
    for disabled in ("", "mapcalls", "zipmaps", "maps"):
        result = run(compiler, "build", arithmetic_maps, "-o", exe, "--target=native",
                     "--profile=release", WITCHY_NATIVE_CLIF="", WITCHY_NATIVE_OPT_DISABLE=disabled)
        assert list(map(int, run(exe, "--output").stdout.splitlines())) == [v % 256 for v in expected]
        for name in ("product", "plus", "delta", "mix", "checked", "shift_bytes", "mask_bytes"):
            marker = f"; {name} after Cranelift's mid-end\n"
            ir = result.stderr.decode().split(marker)[1].split("}", 1)[0]
            packed = (platform.machine() in ("arm64", "aarch64", "x86_64", "AMD64") and
                      disabled not in ("maps", "zipmaps") and name != "checked" and
                      not (disabled == "mapcalls" and name in ("mix", "shift_bytes", "mask_bytes")))
            assert ("load.i8x16" in ir) == packed, (name, ir)
    arithmetic_maps.write_text(arithmetic_maps.read_text().replace("a.slice(), 255)", "a.slice(), 250)"))
    traps = []
    for disabled in ("maps", ""):
        run(compiler, "build", arithmetic_maps, "-o", exe, "--target=native",
            "--profile=release", WITCHY_NATIVE_OPT_DISABLE=disabled)
        result = subprocess.run([exe, "--output"], capture_output=True, timeout=10)
        assert result.returncode
        traps.append((result.returncode, result.stdout))
    assert traps[0] == traps[1]


def check_stream_trips():
    # A large slice can have a statically short interior range. Test
    # the same decision through a count, a store and an iterator filter.
    ranges = Path(tmp) / "vector-trips.wy"
    example = """import console
import iter

fn count(bytes: &[U8], needle: U8) -> U64:
    let mut total: U64 = 0
    for i in 17..32:
        if bytes[i] == needle:
            total += 1
    return total

fn paint(bytes: &mut [U8], key: U8):
    for i in 17..32:
        bytes[i] = bytes[i] ^ key

fn filtered(bytes: &[U8], needle: U8) -> U64:
    let mut total: U64 = 0
    for i in filter(17..32, fn(at: U64) -> Bool: bytes[at] == needle):
        total += 1
    return total

fn main(console: Console<Write>):
    let mut row: [U8; 40] = [4; 40]
    console.print_int(count(row.slice(), 4))
    paint(row.slice_mut(), 3)
    console.print_int(filtered(row.slice(), 7))
"""
    for start, budget, outcome in ((17, 4096, "short"), (16, 4096, "applied"),
                                   (35, 4096, "short"), (16, 0, "budget")):
        ranges.write_text(example.replace("17..32", f"{start}..32"))
        report = Path(tmp) / f"range-{start}-{budget}.tsv"
        opts = dict(WITCHY_NATIVE_INLINING="off", WITCHY_NATIVE_OPT_BUDGET=str(budget))
        result = run(compiler, "build", ranges, "-o", exe, "--target=native", "--profile=release",
                     WITCHY_NATIVE_CLIF="", WITCHY_NATIVE_OPT_REPORT=str(report), **opts)
        assert run(exe, "--output").stdout == f"{max(0, 32 - start)}\n".encode() * 2
        with report.open() as stream:
            rows = {r["instance_key"].split("@")[0]: r for r in csv.DictReader(stream, delimiter="\t")
                    if r["pass"] == "scan"}
        for name in ("count", "paint", "filtered"):
            row = rows[name]
            assert row["status"] == outcome, row
            assert (int(row["expansion_bound"]) > 0) == (outcome == "applied"), row
            code = result.stderr.decode().split(f"; {name} after Cranelift's mid-end")[1].split("}", 1)[0]
            assert ("load.i8x16" in code) == (outcome == "applied"), code

    # A shared nested comparison becomes available only after inlining.
    # The filter reads its two captures in the reverse operand order.
    helpers = """fn widened(x: U8) -> U64:
    return U8.to_u64(x)

fn widen(x: U8) -> U64:
    return widened(x)

fn below(a: U8, b: U8) -> Bool:
    return widen(a) < widen(b)

"""
    nested = example.replace("fn count", helpers + "fn count").replace("17..32", "1..40")
    nested = nested.replace("bytes[i] == needle", "below(needle, bytes[i])").replace(
        "bytes[at] == needle", "below(needle, bytes[at])")
    nested = nested.replace("    console.print_int(count", """    row[0] = 10
    row[1] = 10
    row[17] = 8
    row[39] = 9
    console.print_int(count""")
    ranges.write_text(nested)
    ranges.with_suffix(".expected").write_bytes(b"3\n3\n")
    # Private iterator fields exposed after inlining give the later
    # vectorizer a second opportunity even without the source stream.
    for switch in ("", "recordtemps", "lateconditions", "lateconditions,recordtemps",
                   "streamconditions", "streamconditions,recordtemps", "stream", "stream,recordtemps"):
        codes = inspected_functions(ranges, b"3\n3\n", WITCHY_NATIVE_OPT_DISABLE=switch)
        disabled = set(switch.split(","))
        source_scan = not disabled.intersection({"lateconditions", "streamconditions", "stream"})
        promoted = "recordtemps" not in disabled
        assert ("load.i8x16" in codes["count"]) == ("lateconditions" not in disabled), switch
        assert ("load.i8x16" in codes["filtered"]) == (source_scan or promoted), switch
    # Finish on the last visit, but never publish a partially evaluated filter.
    ranges.write_text(nested.replace("widen(a) < widen(b)", "a < b").replace(
        "below(needle, bytes[at])", "below(needle, bytes[at]) && true"))
    for limit, outcome in ((4, "budget"), (5, "applied")):
        report = Path(tmp) / f"filter-work-{limit}.tsv"
        body(ranges, "filtered", WITCHY_NATIVE_OPT_REPORT=str(report), WITCHY_NATIVE_OPT_BUDGET=str(limit))
        with report.open() as stream:
            row, = (r for r in csv.DictReader(stream, delimiter="\t")
                    if r["pass"] == "conditions" and r["stage"] == "stream")
        assert row["status"] == outcome and int(row["visits"]) == limit - 2, row
        assert "remaining=0" in row["decisions"], row
    # A checked operation on the selected byte is not a bare operand.
    ranges.write_text(nested.replace("below(needle, bytes[at])", "below(needle, bytes[at] + 1)"))
    ranges.with_suffix(".expected").write_bytes(b"3\n39\n")
    assert "load.i8x16" not in body(ranges, "filtered")


def check_streams():
    streams = Path(tmp) / "streams.wy"
    streams.write_text("""import console
import iter

fn find(bytes: &[U8], needle: U8, stop: U64) -> U64:
    for i in 0..stop:
        let item = bytes[i]
        if item == needle:
            return i
    return stop

fn captured(bytes: &[U8], needle: U8) -> U64:
    let accepts = fn(item: U8) -> Bool: needle < item
    let mut count: U64 = 0
    for i in 0..bytes.len():
        if accepts(bytes[i]):
            count += 1
    return count

fn mapped(bytes: &[U8], needle: U8) -> U64:
    let mut count: U64 = 0
    for byte in map(0..bytes.len(), fn(i: U64) -> U8: bytes[i]):
        if byte == needle:
            count += 1
    return count

fn filtered(bytes: &[U8], needle: U8, stop: U64) -> U64:
    let mut count: U64 = 0
    for i in filter(0..stop, fn(at: U64) -> Bool: bytes[at] == needle):
        count += 1
    return count

fn changing(bytes: &[U8], needle: U8, limit: U64) -> U64:
    let mut count = limit
    let mut i: U64 = 0
    while i < count:
        if bytes[i] == needle:
            count += 1
        i += 1
    return count

fn main(console: Console<Write>):
    let mut data: [U8; 35] = [3; 35]
    data[18] = 5
    console.print_int(find(data.slice(), 5, 36))
    console.print_int(find(data.slice(), 4, 35))
    console.print_int(captured(data.slice(), 3))
    console.print_int(mapped(data.slice(), 3))
    console.print_int(filtered(data.slice(), 3, 33))
    console.print_int(changing(data.slice(), 5, 23))
""")
    streams.with_suffix(".expected").write_bytes(b"18\n35\n1\n34\n32\n24\n")
    report = Path(tmp) / "streams.tsv"
    scan = body(streams, "mapped", WITCHY_NATIVE_OPT_REPORT=str(report))

    assert_scan(scan, "count")
    with report.open() as stream:
        selected = {r["instance_key"].split("@")[0]: r["decisions"]
                    for r in csv.DictReader(stream, delimiter="\t")
                    if r["pass"] == "scan" and r["status"] == "applied"}
    lane_note = ",lane-counts=1" if arm_counts else ""
    for name, summary, kind in (
        ("mapped", "range=0,stream=1" + lane_note, "stream-count"),
        ("filtered", "range=0,stream=1" + lane_note, "stream-count"),
        ("find", "range=1,stream=0", "first"),
        ("captured", "range=1,stream=0" + lane_note, "count"),
    ):
        prefix, sites = selected[name].split(",sites=")
        assert prefix == summary, selected[name]
        assert re.fullmatch(r"(?:loop|local\d+|\d+)#1=" + kind, sites), sites
    assert "changing" not in selected
    ordinary = exe.read_bytes()
    for limit in ("0", "1", "39"):
        exhausted = Path(tmp) / f"limit-{limit}.tsv"
        ir = body(streams, "mapped", WITCHY_NATIVE_OPT_BUDGET=limit,
                  WITCHY_NATIVE_OPT_REPORT=str(exhausted))
        assert "load.i8x16" not in ir
        with exhausted.open() as trace:
            rows = list(csv.DictReader(trace, delimiter="\t"))
        assert any(r["status"] == "budget" for r in rows)
        assert sum(int(r["expansion_bound"]) for r in rows if r["pass"] == "unroll") <= int(limit)
    body(streams, "mapped", WITCHY_NATIVE_OPT_BUDGET="99999999")
    assert ordinary == exe.read_bytes()
    run(compiler, "build", streams, "-o", exe, "--target=native", "--profile=release",
        WITCHY_NATIVE_OPT_BUDGET="-1", reject=b"expected a nonnegative integer")
    assert "load.i8x16" not in body(streams, "mapped", WITCHY_NATIVE_OPT_DISABLE="stream")
    assert "load.i8x16" not in body(streams, "captured", WITCHY_NATIVE_OPT_DISABLE="rangescan")

    # A padded environment holds both the byte predicate and the slice.
    # Its scalar tail must not reload the captured descriptor.
    filtered = body(streams, "filtered")
    assert "explicit_slot" not in filtered and "load.i64" not in filtered, filtered
    unpromoted = body(streams, "filtered", WITCHY_NATIVE_OPT_DISABLE="fragments")
    assert "explicit_slot" in unpromoted and "load.i64" in unpromoted, unpromoted

    streams.write_text(streams.read_text().replace("count += 1", "count = 1 + count"))
    expected = streams.with_suffix(".expected").read_bytes()
    for switch in ("", "recordtemps", "canonical", "canonical,recordtemps"):
        codes = inspected_functions(streams, expected, WITCHY_NATIVE_OPT_DISABLE=switch)
        for name in ("mapped", "filtered"):
            if "canonical" not in switch:
                assert_scan(codes[name], "count")
            else:
                assert ("load.i8x16" in codes[name]) == (name == "filtered" and switch == "canonical")


def check_closure_conditions():
    source = Path(tmp) / "closure-conditions.wy"
    source.write_text("""import console
import iter

fn same(x: U8, y: U8) -> Bool:
    let mut keep = false
    if x <= y:
        keep = y <= x
    return keep

fn captured(bytes: &[U8], needle: U8) -> U64:
    let accepts = fn(item: U8) -> Bool: same(needle, item)
    let mut count: U64 = 0
    for i in 0..bytes.len():
        if accepts(bytes[i]):
            count += 1
    return count

fn filtered(data: &[U8], cutoff: U8) -> U64:
    let mut total: U64 = 0
    for byte in filter(map(0..data.len(), fn(i: U64) -> U8: data[i]), fn(x: U8) -> Bool: x >= cutoff && !same(x, cutoff)):
        total += U8.to_u64(byte)
    return total

fn main(console: Console<Write>):
    let mut data: [U8; 35] = [3; 35]
    data[18] = 5
    data[34] = 255
    console.print_int(captured(data.slice(), 3))
    console.print_int(filtered(data.slice(), 3))
""")
    for disabled in ("", "conditions", "predicates", "compositional"):
        result = run(compiler, "build", source, "-o", exe, "--target=native", "--profile=release",
                     WITCHY_NATIVE_CLIF="", WITCHY_NATIVE_OPT_DISABLE=disabled, **isolated)
        assert run(exe, "--output").stdout == b"33\n260\n"
        for name in ("filtered", "captured"):
            marker = f"; {name} after Cranelift's mid-end\n"
            ir = result.stderr.decode().split(marker)[1].split("}", 1)[0]
            assert ("load.i8x16" in ir) == (not disabled), ir

    # Two byte locals exchange sources on one ordering. Both a captured
    # call and an iterator filter must retain the resulting relation.
    original = source.read_text()
    joined = original.replace("""    let mut keep = false
    if x <= y:
        keep = y <= x
    return keep""", """    let mut low = x
    let mut high = y
    if x > y:
        low = y
        high = x
    return low == high""")
    source.write_text(joined)
    source.with_suffix(".expected").write_bytes(b"33\n260\n")
    for name in ("captured", "filtered"):
        assert "load.i8x16" in body(source, name, **isolated)
        assert "load.i8x16" not in body(source, name, WITCHY_NATIVE_OPT_DISABLE="conditions", **isolated)

    # A returned byte can itself be the input to another selection.
    helpers = """fn smaller(a: U8, b: U8) -> U8:
    if a < b:
        return a
    return b

fn larger(a: U8, b: U8) -> U8:
    let mut value = b
    if a > b:
        value = a
    return value

fn same(x: U8, y: U8) -> Bool:
    let low = smaller(y, x)
    return low == larger(x, larger(y, x))

"""
    extracted = original[:original.index("fn same")] + helpers + original[original.index("fn captured"):]
    source.write_text(extracted)
    for name in ("captured", "filtered"):
        assert "load.i8x16" in body(source, name, **isolated)
        assert "load.i8x16" not in body(source, name, WITCHY_NATIVE_OPT_DISABLE="conditions", **isolated)

    # Arithmetic on the selected arm can trap. A byte source alone is
    # insufficient to model it, even on a sample where the addition fits.
    source.write_text(joined.replace("high = x", "high = x + 1").replace("data[34] = 255", "data[34] = 254"))
    source.with_suffix(".expected").write_bytes(b"33\n259\n")
    for name in ("captured", "filtered"):
        assert "load.i8x16" not in body(source, name, **isolated)
    source.write_text(original)

    # Both callbacks reach a checked addition. Keep their scalar evaluation
    # even when the particular sample stops short of overflow.
    source.write_text(source.read_text().replace("keep = y <= x", "keep = y + 1 <= x + 1")
                      .replace("data[34] = 255", "data[34] = 254"))
    source.with_suffix(".expected").write_bytes(b"33\n259\n")
    for name in ("filtered", "captured"):
        assert "load.i8x16" not in body(source, name, **isolated)


def check_private_fields():
    private_fields = Path(tmp) / "private-fields.wy"
    private_fields.write_text("""import console

type Bounds:
    high: U8
    low: U8

fn adjust(bounds: &mut Bounds, value: U8) -> U64:
    if value > bounds.high:
        bounds.high = value
    if value < bounds.low:
        bounds.low = value
    return U8.to_u64(bounds.high) - U8.to_u64(bounds.low)

fn spreads(bytes: &[U8], initial: U8) -> U64:
    let mut bounds = Bounds(initial, initial)
    let mut total: U64 = 0
    for i in 0..bytes.len():
        total += adjust(&mut bounds, bytes[i])
    return total

fn exchange(last: &mut [U8; 2], value: U8) -> U64:
    if value > 80:
        last[1] = value
    else:
        last[0] = value
    return U8.to_u64(last[1]) + U8.to_u64(last[0])

fn samples(bytes: &[U8], initial: U8) -> U64:
    let mut last: [U8; 2] = [initial; 2]
    let mut total: U64 = 0
    for i in 0..bytes.len():
        total += exchange(&mut last, bytes[i])
    return total

fn dynamic(bytes: &[U8], at: U64) -> U64:
    let mut last: [U8; 2] = [77; 2]
    for i in 0..bytes.len():
        last[i % 2] = bytes[i]
    return U8.to_u64(last[at])

fn main(console: Console<Write>):
    let input: [U8; 4] = [13, 100, 44, 3]
    console.print_int(spreads(input.slice(), 35))
    console.print_int(samples(input.slice(), 35))
    console.print_int(dynamic(input.slice(), 0))
    console.print_int(dynamic(input.slice(), 1))
""")
    private_fields.with_suffix(".expected").write_bytes(b"293\n408\n44\n3\n")
    expected = private_fields.with_suffix(".expected").read_bytes()
    fast = inspected_functions(private_fields, expected)
    slow = inspected_functions(private_fields, expected, WITCHY_NATIVE_OPT_DISABLE="fragments")
    for name in ("spreads", "samples"):
        carried = fast[name]
        assert carried.count("load.i8 ") == 1 and "store " not in carried
        memory = slow[name]
        assert memory.count("load.i8 ") > 1 and "store " in memory
    assert "store " in fast["dynamic"]

    # The inlined constructor splits the initialization across two jumps.
    # Promote the borrowed slice and its bound before entering the loop.
    view = Path(tmp) / "window.wy"
    view.write_text("""import console

type Window<'a>:
    bytes: &'a [U8]
    length: U64

fn opened(bytes: &[U8]) -> Window:
    return Window(bytes, bytes.len())

fn item(window: &Window, index: U64) -> U64:
    if index >= window.length:
        return 0
    let bytes = (*window).bytes
    return U8.to_u64(bytes[index])

fn tally(bytes: &[U8], n: U64) -> U64:
    let view = opened(bytes)
    let mut total: U64 = 0
    for i in 0..n:
        total += item(&view, i)
    return total

fn main(out: Console<Write>):
    let values: [U8; 4] = [1, 3, 7, 15]
    out.print_int(tally(values.slice(), 6))
""")
    view.with_suffix(".expected").write_bytes(b"26\n")
    assert "explicit_slot" not in body(view, "tally")
    for switch in ("linear", "recordtemps"):
        assert "explicit_slot" not in body(view, "tally", WITCHY_NATIVE_OPT_DISABLE=switch)
    assert "explicit_slot 24" in body(view, "tally", WITCHY_NATIVE_OPT_DISABLE="linear,recordtemps")

    # The helper sees a mutable loan. After inlining, each destination
    # is a private byte. Carry both fields even when a complete, dense
    # constant write precedes the loop.
    helper = Path(tmp) / "helper-fields.wy"
    helper.write_text(private_fields.read_text()
                      .replace("fn spreads(", """fn assign(bounds: &mut Bounds):
    *bounds = Bounds(35, 35)

fn spreads(""")
                      .replace("    let mut bounds = Bounds(initial, initial)",
                               "    let mut bounds = Bounds(initial, initial)\n    assign(&mut bounds)"))
    helper.with_suffix(".expected").write_bytes(private_fields.with_suffix(".expected").read_bytes())
    carried = body(helper, "spreads")
    assert carried.count("load.i8 ") == 1 and "store " not in carried, carried
    if platform.machine() in ("arm64", "aarch64", "x86_64", "AMD64"):
        setter, decision = reported_body(helper, "assign", "pairs", "lower")
        assert "constant-store(2)" in decision and setter.count("store") == 1, (setter, decision)

    # Initializers move into the outer loop when the helper is inlined.
    # Check the caller too, since the linker can discard both standalone bodies.
    # Both intervening stores touch disjoint fields. Retain the
    # first write if an early return can expose it.
    positions = Path(tmp) / "positions.wy"
    positions.write_text("""import console

type Position:
    x: U64
    y: U64
    last: U64

fn advance(p: &mut Position, count: U64) -> U64:
    let mut i: U64 = 0
    while i < count:
        let old = p.x
        p.x = i
        p.y = old
        p.last = i
        p.x = old ^ i
        i += 1
    return p.x

fn main(console: Console<Write>):
    let mut p = Position(91, 0, 0)
    console.print_int(advance(&mut p, 64))
    console.print_int(p.y)
    console.print_int(p.last)
""")
    positions.with_suffix(".expected").write_bytes(b"91\n100\n63\n")
    opts = {"WITCHY_NATIVE_INLINING": "off"}
    compact = body(positions, "advance", **opts)
    full = body(positions, "advance", WITCHY_NATIVE_OPT_DISABLE="overwrites", **opts)
    assert compact.count("store") + 1 == full.count("store"), (compact, full)
    positions.write_text(positions.read_text().replace(
        "        p.x = old ^ i", "        if i == 1:\n            return p.x\n        p.x = old ^ i"))
    positions.with_suffix(".expected").write_bytes(b"1\n91\n1\n")
    body(positions, "advance", **opts)

    repeated = Path(tmp) / "repeated-fields.wy"
    repeated.write_text(private_fields.read_text().split("fn main(")[0] + """fn main(console: Console<Write>):
    let input: [U8; 4] = [13, 100, 44, 3]
    let mut total: U64 = 0
    for i in 0..25:
        total += spreads(input.slice(), 35)
        total += samples(input.slice(), 35)
    console.print_int(total)
""")
    repeated.with_suffix(".expected").write_bytes(b"17525\n")
    promoted = body(repeated, "main")
    unpromoted = body(repeated, "main", WITCHY_NATIVE_OPT_DISABLE="fragments")
    assert promoted.count("load.i8 ") == 2 and unpromoted.count("load.i8 ") > 2
    assert promoted.count("store ") < unpromoted.count("store ")


def check_tagged():
    # The exchanged temporary is initialized and consumed within one arm.
    exchange = Path(tmp) / "private-exchange.wy"
    exchange.write_text("""import console

fn replace(slot: &mut Option<U64>, enabled: Bool) -> U64:
    if enabled:
        let mut next: Option<U64> = None
        memory.exchange(slot, &mut next)
        match next:
            Some(n):
                return n
            None:
                return 0
    return 1

fn main(console: Console<Write>):
    let mut slot: Option<U64> = Some(71)
    console.print_int(replace(&mut slot, false))
    console.print_int(replace(&mut slot, true))
    console.print_int(replace(&mut slot, true))
""")
    exchange.with_suffix(".expected").write_bytes(b"1\n71\n0\n")
    promoted = body(exchange, "replace", **isolated)
    assert "stack_addr" not in promoted and promoted.count("load.i64") == 2, promoted
    assert promoted.count("    store ") == 2, promoted
    for switch in ("localfields", "fragments", "compositional"):
        original = body(exchange, "replace", WITCHY_NATIVE_OPT_DISABLE=switch, **isolated)
        assert "stack_addr" in original and original.count("load.i64") > 2, original

    # Multiple definitions in entry retain the exact value at each read.
    straight = """import console

fn replace(slot: &mut Option<U64>, enabled: Bool) -> U64:
    let mut next: Option<U64> = None
    memory.exchange(slot, &mut next)
    match next:
        Some(n):
            return n
        None:
            return 0

fn main(console: Console<Write>):
    let mut slot: Option<U64> = Some(71)
    console.print_int(replace(&mut slot, false))
    console.print_int(replace(&mut slot, true))
    console.print_int(replace(&mut slot, true))
"""
    exchange.write_text(straight)
    exchange.with_suffix(".expected").write_bytes(b"71\n0\n0\n")
    promoted = body(exchange, "replace", **isolated)
    assert "stack_addr" not in promoted and promoted.count("load.i64") == 2, promoted
    original = body(exchange, "replace", WITCHY_NATIVE_OPT_DISABLE="localfields", **isolated)
    assert "stack_addr" in original, original
    # A write on one arm cannot supply a value on both paths to the join.
    split = straight.replace("    match next:", "    if enabled:\n        next = Some(17)\n    match next:")
    exchange.write_text(split)
    exchange.with_suffix(".expected").write_bytes(b"71\n17\n17\n")
    assert "stack_addr" in body(exchange, "replace", **isolated)

    # Single-use fields can expose a constant tag on each edge.
    tagged = Path(tmp) / "conditional-result.wy"
    tagged.write_text("""import console

fn main(console: Console<Write>):
    let mut sum: U64 = 0
    for k in 0..100:
        let mut selected: Option<U64> = None
        if k < 37:
            selected = Some(k + 2)
        match selected:
            Some(value):
                sum += value
            None:
                sum += 3
    console.print_int(sum)
""")
    tagged.with_suffix(".expected").write_bytes(b"929\n")
    threaded = body(tagged, "main")
    assert threaded.count("brif ") == 2
    for switch in ("fragments", "edges"):
        # Straight-line cleanup independently exposes one constant branch.
        combined = body(tagged, "main", WITCHY_NATIVE_OPT_DISABLE=switch)
        assert combined.count("brif ") == 3, combined
        original = body(tagged, "main", WITCHY_NATIVE_OPT_DISABLE=switch + ",linear")
        assert threaded.count("brif ") + 2 == original.count("brif "), (switch, threaded, original)


def check_widened():
    widened = Path(tmp) / "widened.wy"
    widened.write_text("""import console
import iter

fn expand(byte: U8) -> U64:
    return U8.to_u64(byte)

fn forward(byte: U8) -> U64:
    return expand(byte)

fn fold_chain(bytes: &[U8], seed: U64, start: U64) -> U64:
    let mut total = seed
    for i in start..bytes.len():
        total += forward(bytes[i])
    return total


type Sample:
    value: U8

trait Widen:
    fn widen(self: Self) -> U64

impl Widen for Sample:
    fn widen(self: Sample) -> U64:
        return U8.to_u64(self.value)

fn fold_method(bytes: &[U8], seed: U64, start: U64) -> U64:
    let mut total = seed
    for i in start..bytes.len():
        total += Sample(bytes[i]).widen()
    return total


fn fold_iterator(bytes: &[U8], seed: U64, start: U64) -> U64:
    let mut total = seed
    for byte in map(start..bytes.len(), fn(i: U64) -> U8: bytes[i]):
        total += U8.to_u64(byte)
    return total

fn main(console: Console<Write>):
    let values: [U8; 90] = [17; 90]
    console.print_int(fold_chain(values.slice(), 333, 1))
    console.print_int(fold_chain(values.slice(), 1, 0))
    console.print_int(fold_method(values.slice(), 333, 1))
    console.print_int(fold_method(values.slice(), 1, 0))
    console.print_int(fold_iterator(values.slice(), 333, 1))
    console.print_int(fold_iterator(values.slice(), 1, 0))
""")
    widened.with_suffix(".expected").write_bytes(b"1846\n1531\n"*3)
    for name in ("fold_chain", "fold_method", "fold_iterator"):
        normal = body(widened, name)
        assert "load.i8x16" in normal and "iadd_pairwise" in normal, normal
        scalar = body(widened, name, WITCHY_NATIVE_OPT_DISABLE="widen")
        assert "load.i8x16" not in scalar and "load.i8 " in scalar, scalar

    # The first forwarding chain needs two bodies. Never publish a
    # partial result or charge a later candidate after exhaustion.
    for limit in (0, 1, 2, 4096):
        report = Path(tmp) / f"widen-budget-{limit}.tsv"
        body(widened, "fold_chain", WITCHY_NATIVE_OPT_REPORT=str(report), WITCHY_NATIVE_OPT_BUDGET=str(limit))
        with report.open() as stream:
            rows = [r for r in csv.DictReader(stream, delimiter="\t") if r["pass"] == "widen"]
        assert sum(int(r["visits"]) for r in rows) <= limit, rows
        forward = next(r for r in rows if r["instance_key"].startswith("forward@"))
        assert forward["visits"] == str(min(limit, 2)), rows
        assert forward["status"] == ("applied" if limit >= 2 else "budget"), rows
        assert ("summary=byte" in forward["decisions"]) == (limit >= 2), rows
        assert all("conditions" in r["consumers"].split(",") for r in rows), rows
        if limit == 4096:
            assert any("summary=field" in r["decisions"] for r in rows), rows

    # The method delegates through a named byte. Both reduction forms must
    # consume the same projection in their vector prefix and scalar tail.
    nested = widened.read_text().replace(
        "return U8.to_u64(self.value)", "let byte = self.value\n        return forward(byte)"
    ).replace("total += U8.to_u64(byte)", "total += Sample(byte).widen()")
    widened.write_text(nested)
    for name, phase in (("fold_method", "fold"), ("fold_iterator", "scan")):
        code, sites = reported_body(widened, name, phase, stage="lower", WITCHY_NATIVE_INLINING="off")
        assert "load.i8x16" in code and "tail-widen=" in sites, (code, sites)
    # Promotion consumes both records. Their old physical slots must
    # disappear as well, even when the iterator stays out of line.
    compact, slots = reported_body(widened, "fold_iterator", "frames")
    assert "explicit_slot" not in compact and slots == "ss0=16,ss1=16", (compact, slots)
    original = body(widened, "fold_iterator", WITCHY_NATIVE_OPT_DISABLE="frames")
    assert original.count("explicit_slot 16") == 2, original
    # A second constructor argument must still be evaluated.
    widened.write_text(nested.replace("value: U8", "value: U8\n    other: U8")
                       .replace("Sample(bytes[i])", "Sample(bytes[i], bytes[0])")
                       .replace("Sample(byte)", "Sample(byte, byte)"))
    for name in ("fold_method", "fold_iterator"):
        assert "load.i8x16" not in body(widened, name, WITCHY_NATIVE_INLINING="off")


def check_modified():
    modified = Path(tmp) / "modified.wy"
    modified.write_text("""import console
import iter

fn expand(byte: U8) -> U64:
    return U8.to_u64(byte) + 1

fn forward(byte: U8) -> U64:
    return expand(byte)

fn fold_chain(bytes: &[U8], seed: U64, start: U64) -> U64:
    let mut total = seed
    for i in start..bytes.len():
        total += forward(bytes[i])
    return total


type Sample:
    value: U8

trait Widen:
    fn widen(self: Self) -> U64

impl Widen for Sample:
    fn widen(self: Sample) -> U64:
        return U8.to_u64(self.value) * 2

fn fold_method(bytes: &[U8], seed: U64, start: U64) -> U64:
    let mut total = seed
    for i in start..bytes.len():
        total += Sample(bytes[i]).widen()
    return total


fn fold_iterator(bytes: &[U8], seed: U64, start: U64) -> U64:
    let mut total = seed
    for byte in map(start..bytes.len(), fn(i: U64) -> U8: bytes[0]):
        total += U8.to_u64(byte)
    return total

fn main(console: Console<Write>):
    let values: [U8; 65] = [9; 65]
    console.print_int(fold_chain(values.slice(), 17, 0))
    console.print_int(fold_method(values.slice(), 17, 0))
    console.print_int(fold_iterator(values.slice(), 17, 0))
""")
    modified.with_suffix(".expected").write_bytes(b"667\n1187\n602\n")
    for name in ("fold_chain", "fold_method", "fold_iterator"):
        assert "load.i8x16" not in body(modified, name)


def check_invariant():
    placement = Path(tmp) / "invariant.wy"
    placement.write_text("""import console

fn difference(bytes: &[U8], target: U64) -> U64:
    let mask = U64.wrapping_mul(target & 255, 72340172838076673)
    let mut at: U64 = 0
    let mut diff: U64 = 0
    while bytes.len() - at >= 8:
        let word = bytes.read_le64(at)
        diff = diff | (word ^ mask)
        at += 8
    return diff

fn main(console: Console<Write>):
    let mut a: [U8; 255] = [55; 255]
    a[29] = 91
    let mut acc: U64 = 0
    for i in 0..47:
        acc = U64.wrapping_add(acc, difference(a.slice(), i))
    console.print_int(acc)
""")
    placement.with_suffix(".expected").write_bytes(b"6297742394772641616\n")
    placed, sites = reported_body(placement, "main", "placement")
    assert re.search(r"block\d+/inst\d+=inverted", sites), sites
    plain, sites = reported_body(placement, "main", "placement", WITCHY_NATIVE_OPT_DISABLE="placement")
    assert not sites, sites
    # The replicated byte must be available before the inner header.
    # Keep range elimination intact when inverting its branch.
    def location(ir, op):
        return ir[:ir.index(op)].count("\nblock")

    assert location(placed, " = imul") < location(placed, " = load.i64"), placed
    # Upstream loop tracking also keeps the mask out of the loop without inversion.
    assert location(plain, " = imul") < location(plain, " = load.i64"), plain
    assert placed.count("trap") == plain.count("trap")


def check_ordered_filter():
    # A captured range filter crosses two callback returns. Short-circuit
    # threading exposes a bound. The carried flag exits on exhaustion.
    pipeline = Path(tmp) / "ordered-filter.wy"
    pipeline.write_text("""import console
import iter

fn decode(item: U8, bias: U64) -> U64:
    return U8.to_u64(item) + bias

fn eligible(n: U64, limit: U64) -> Bool:
    return n >= 48 && n <= limit

fn select_sum(data: &[U8], offset: U64, ceiling: U64) -> U64:
    let mut total: U64 = 0
    for value in filter(map(0..data.len(), fn(i: U64) -> U64: decode(data[i], offset)), fn(n: U64) -> Bool: eligible(n, ceiling)):
        total += value - 48
    return total

fn main(console: Console<Write>):
    let data: [U8; 9] = [0, 2, 3, 48, 50, 54, 255, 1, 37]
    console.print_int(select_sum(data.slice(), 0, 255))
    console.print_int(select_sum(data.slice(), 1, 52))
""")
    pipeline.with_suffix(".expected").write_bytes(b"215\n4\n")
    direct = body(pipeline, "select_sum")
    joined = body(pipeline, "select_sum", WITCHY_NATIVE_OPT_DISABLE="shortcuts")
    assert "usub_overflow" in joined and "usub_overflow" not in direct
    assert direct.count("brif") < joined.count("brif")
    assert direct.count("uadd_overflow") == 2


    # Exercise vector chunks and every scalar tail with separate
    # environments for the map bias and the filter upper bound.
    prefix = pipeline.read_text().split("fn main(")[0]
    prefix = prefix.replace("offset: U64, ceiling", "stop: U64, offset: U64, ceiling")
    prefix = prefix.replace("0..data.len()", "0..stop")
    data = [i * 73 % 256 for i in range(49)]
    limits = [(0, 255), (3, 1000), (48, 51), (52, 100), (1, 47)]
    driver = ("fn main(console: Console<Write>):\n"
              f"    let data: [U8; 49] = {data}\n"
              "    for stop in 0..50:\n" +
              "".join(f"        console.print_int(select_sum(data.slice(), stop, {b}, {h}))\n"
                      for b, h in limits))
    expected = [sum(x + b - 48 for x in data[:stop] if 48 <= x + b <= h)
                for stop in range(50) for b, h in limits]
    pipeline.with_suffix(".expected").write_text("".join(f"{n}\n" for n in expected))
    inline = prefix.replace("decode(data[i], offset)", "U8.to_u64(data[i]) + offset")
    inline = inline.replace("eligible(n, ceiling)", "n >= 48 && n <= ceiling")
    for shape in (prefix, inline):
        pipeline.write_text(shape + driver)
        code = body(pipeline, "select_sum")
        assert "load.i8x16" in code and "iadd_pairwise" in code, code
        scalar = body(pipeline, "select_sum", WITCHY_NATIVE_OPT_DISABLE="stream")
        assert "load.i8x16" not in scalar, scalar
    pipeline.write_text(prefix.replace("value - 48", "value - 47") + driver)
    expected = [sum(x + b - 47 for x in data[:stop] if 48 <= x + b <= h)
                for stop in range(50) for b, h in limits]
    pipeline.with_suffix(".expected").write_text("".join(f"{n}\n" for n in expected))
    assert "load.i8x16" not in body(pipeline, "select_sum")


def check_folds():
    # Per-loop outcomes must survive an applied sibling in the same function.
    mixed = Path(tmp) / "mixed.wy"
    mixed.write_text("""import console

fn measure(data: &[U8], limit: U64) -> U64:
    let mut total: U64 = 0
    for i in 0..data.len():
        total += U8.to_u64(data[i])
    let mut prefix: U64 = 0
    for i in 0..7:
        prefix += U8.to_u64(data[i])
    let mut stop = limit
    let mut at: U64 = 0
    while at < stop:
        stop = stop & U8.to_u64(data[at])
        at += 1
    return total + prefix + stop

fn main(console: Console<Write>):
    let row: [U8; 33] = [3; 33]
    console.print_int(measure(row.slice(), 5))
""")
    mixed.with_suffix(".expected").write_bytes(b"121\n")
    for budget, outcome in (("48", "budget"), ("4096", "sum")):
        report = Path(tmp) / f"mixed-{budget}.tsv"
        opts = dict(WITCHY_NATIVE_INLINING="off", WITCHY_NATIVE_OPT_BUDGET=budget)
        code = body(mixed, "measure", **opts, WITCHY_NATIVE_OPT_REPORT=str(report))
        with report.open() as stream:
            row = next(r for r in csv.DictReader(stream, delimiter="\t")
                       if r["pass"] == "fold" and r["instance_key"].startswith("measure@"))
        sites = row["decisions"].split("|")
        assert len({s.split("#")[0] for s in sites}) == 3, sites
        assert [s.split("=")[1].split(",")[0] for s in sites] == [outcome, "short", "changing-limit"], sites
        assert code.count("load.i8x16") == int(outcome == "sum"), code
        binary = Path(exe).read_bytes()
        body(mixed, "measure", **opts)
        assert binary == Path(exe).read_bytes()

    bound = Path(tmp) / "bound.wy"
    bound.write_text("""import console

fn expand(x: U8) -> U64:
    let byte = x
    let word = U8.to_u64(byte)
    return word

fn via(x: U8) -> U64:
    let word = expand(x)
    return word

fn measure(data: &[U8]) -> U64:
    let mut total: U64 = 0
    for i in 0..data.len():
        total += via(data[i])
    return total

fn main(console: Console<Write>):
    let row: [U8; 33] = [3; 33]
    console.print_int(measure(row.slice()))
""")
    bound.with_suffix(".expected").write_bytes(b"99\n")
    # Scalar tail calls used to keep this vector loop out of its caller.
    entry = body(bound, "main")
    assert "load.i8x16" in entry, entry
    tail, decisions = reported_body(bound, "measure", "fold", stage="lower", WITCHY_NATIVE_INLINING="off")
    assert "tail-widen=" in decisions and "call " not in tail, (decisions, tail)
    assert "load.i8x16" in tail and "load.i8 " in tail, tail
    assert "load.i8x16" not in body(bound, "measure", WITCHY_NATIVE_OPT_DISABLE="widen")
    direct = bound.read_text()
    for update, expected, packed in (
        ("total += word", b"99\n", True),
        ("if word > total:\n            total = word", b"3\n", True),
        ("if word > total:\n            total = 1", b"1\n", False),
        ("total += U8.to_u64(data[i])", b"99\n", False),
    ):
        bound.write_text(direct.replace("total += via(data[i])", "let word = via(data[i])\n        " + update))
        bound.with_suffix(".expected").write_bytes(expected)
        code = body(bound, "measure", WITCHY_NATIVE_INLINING="off")
        assert ("load.i8x16" in code) == packed, code
    bound.write_text(direct)
    bound.with_suffix(".expected").write_bytes(b"99\n")
    # A skipped binding can fail even if its value never reaches the sum.
    bound.write_text(bound.read_text().replace("let byte = x", "let unused = 1 / U8.to_u64(x)")
                     .replace("U8.to_u64(byte)", "U8.to_u64(x)"))
    assert "load.i8x16" not in body(bound, "measure")
    bound.write_text(bound.read_text().replace("[3; 33]", "[0; 33]"))
    run(compiler, "build", bound, "-o", exe, "--target=native", "--profile=release")
    stopped = subprocess.run([exe, "--output"], env=env, capture_output=True, timeout=10)
    assert stopped.returncode != 0 and not stopped.stdout, stopped

    folds = Path(tmp) / "folds.wy"
    folds.write_text("""import console

fn partial(bytes: &[U8], start: U64, stop: U64, seed: U64) -> U64:
    let mut sum = seed
    for i in start..stop:
        sum += U8.to_u64(bytes[i])
    return sum

fn masked_byte(x: U8, key: U8) -> U8:
    return (x ^ key) & 63

fn encoded_sum(bytes: &[U8], end: U64, key: U8, seed: U64) -> U64:
    let mut sum = seed
    for i in 1..end:
        sum += U8.to_u64(masked_byte(bytes[i], key))
    return sum

fn direct_sum(bytes: &[U8], end: U64, key: U8, seed: U64) -> U64:
    let mut sum = seed
    for i in 1..end:
        sum += U8.to_u64((bytes[i] ^ key) & 63)
    return sum

fn cross_sum(bytes: &[U8], other: &[U8]) -> U64:
    let mut sum: U64 = 0
    for i in 0..bytes.len():
        sum += U8.to_u64(bytes[i] ^ other[i])
    return sum

fn selected_sum(bytes: &[U8], other: &[U8], key: U8) -> U64:
    let mut sum: U64 = 1
    for i in 0..bytes.len():
        if bytes[i] < key:
            sum += U8.to_u64(masked_byte(other[i] ^ bytes[i], key))
    return sum

fn selected_first(bytes: &[U8], end: U64, key: U8) -> U64:
    let mut sum: U64 = 1
    for i in 0..end:
        if bytes[i] > key:
            sum += U8.to_u64(masked_byte(bytes[i], key))
    return sum

fn least(bytes: &[U8], seed: U64) -> U64:
    let mut i: U64 = 0
    let mut value = seed
    while i < bytes.len():
        if U8.to_u64(bytes[i]) < value:
            value = U8.to_u64(bytes[i])
        i += 1
    return value

fn tiny(bytes: &[U8]) -> U64:
    let mut sum: U64 = 0
    let mut i: U64 = 0
    while i < bytes.len():
        sum += U8.to_u64(bytes[i])
        i += 1
    return sum

fn forward(bytes: &[U8]) -> U64:
    return tiny(bytes)

fn shortening(bytes: &[U8], n: U64) -> U64:
    let mut i: U64 = 0
    let mut count = n
    while i < count:
        count = count & U8.to_u64(bytes[i])
        i += 1
    return count

fn main(console: Console<Write>):
    let mut values: [U8; 33] = [255; 33]
    values[4] = 11
    let short: [U8; 7] = [2; 7]
    console.print_int(forward(short.slice()))
    console.print_int(partial(values.slice(), 0, 33, 7))
    console.print_int(partial(values.slice(), 1, 17, 18446744073709547779))
    console.print_int(partial(values.slice(), 90, 50, 123))
    console.print_int(partial(values.slice(), 18446744073709551615, 0, 42))
    for end in 15..34:
        console.print_int(partial(values.slice(), 1, end, 9))
    for end in 0..34:
        console.print_int(encoded_sum(values.slice(), end, 19, 7))
        console.print_int(direct_sum(values.slice(), end, 19, 7))
        console.print_int(selected_first(values.slice(), end, 19))
    let other: [U8; 33] = [2; 33]
    console.print_int(cross_sum(values.slice(), values.slice()))
    console.print_int(cross_sum(values.slice(), other.slice()))
    console.print_int(selected_sum(values.slice(), other.slice(), 19))
    console.print_int(selected_sum(values.slice(), short.slice(), 19))
    console.print_int(least(values.slice(), 700))
    console.print_int(least(values.slice(), 3))
    console.print_int(shortening(values.slice(), 33))
""")
    expected = [14, 8178, 2**64 - 1, 123, 42]
    expected += [9 + (end - 1) * 255 - 244 for end in range(15, 34)]
    data = [255] * 33
    data[4] = 11
    for end in range(34):
        expected.extend([7 + sum((v ^ 19) & 63 for v in data[1:end])] * 2)
        expected.append(1 + sum((v ^ 19) & 63 for v in data[:end] if v > 19))
    expected.extend([0, sum(v ^ 2 for v in data), 1 + (2 ^ 11 ^ 19), 1 + (2 ^ 11 ^ 19)])
    folds.with_suffix(".expected").write_text("".join(f"{n}\n" for n in expected + [11, 3, 1]))
    report = Path(tmp) / "folds.tsv"
    packed = body(folds, "partial", WITCHY_NATIVE_INLINING="off", WITCHY_NATIVE_OPT_REPORT=str(report))
    assert "umulhi" in packed, packed  # Dynamic seed still needs the overflow bound.
    with report.open() as stream:
        decisions = {r["instance_key"].split("@")[0]: r["status"]
                     for r in csv.DictReader(stream, delimiter="\t") if r["pass"] == "fold"}
    assert decisions["tiny"] == "short"
    selected = {name for name, status in decisions.items() if status == "applied"}
    assert {"partial", "least"} <= selected and "shortening" not in selected
    assert "load.i8x16" in packed and "iadd_pairwise" in packed and "trapnz" in packed
    isolated = dict(WITCHY_NATIVE_INLINING="off")
    for name in ("encoded_sum", "direct_sum"):
        ir = body(folds, name, **isolated)
        assert ir.count("load.i8x16") == 1 and "bxor" in ir and "iadd_pairwise" in ir, ir
    for disabled in ("maps", "mapcalls", "fold"):
        assert "load.i8x16" not in body(folds, "encoded_sum", **isolated, WITCHY_NATIVE_OPT_DISABLE=disabled)
    for name in ("cross_sum", "selected_sum"):
        ir = body(folds, name, **isolated)
        assert ir.count("load.i8x16") == 2 and "iadd_pairwise" in ir, ir
        assert "umulhi" not in ir, ir  # Known seeds of zero and one.
        assert "load.i8x16" not in body(folds, name, **isolated, WITCHY_NATIVE_OPT_DISABLE="zipmaps")
    named = Path(tmp) / "named-maps.wy"
    source = folds.read_text()
    for expr in ("masked_byte(bytes[i], key)", "bytes[i] ^ other[i]"):
        rhs = f"U8.to_u64({expr})"
        assert source.count("\n        sum += " + rhs) == 1
        source = source.replace("\n        sum += " + rhs, f"\n        let word = {rhs}\n        sum += word")
    named.write_text(source)
    named.with_suffix(".expected").write_bytes(folds.with_suffix(".expected").read_bytes())
    for name, loads, switch in (("encoded_sum", 1, "mapcalls"), ("cross_sum", 2, "zipmaps")):
        code = body(named, name, **isolated)
        assert code.count("load.i8x16") == loads and "iadd_pairwise" in code, code
        assert "load.i8x16" not in body(named, name, **isolated, WITCHY_NATIVE_OPT_DISABLE=switch)
    extrema = Path(tmp) / "extrema.wy"
    def peak(name, stored):
        return f"""
fn {name}(a: &[U8], b: &[U8], c: &[U8], x: U8, y: U8) -> U64:
    let mut best: U64 = 0
    for i in 0..a.len():
        if U8.to_u64((a[i] ^ b[i]) & x) > best:
            best = U8.to_u64({stored})
    return best
"""
    terms = {"peak": "(a[i] ^ b[i]) & x", "key": "(a[i] ^ b[i]) & y",
             "second": "(a[i] ^ c[i]) & x", "first": "(c[i] ^ b[i]) & x",
             "step": "(a[i] | b[i]) & x"}
    extrema.write_text("import console\n" + "".join(peak(k, v) for k, v in terms.items()) + """
fn main(console: Console<Write>):
    let a: [U8; 33] = [7; 33]
    let b: [U8; 33] = [10; 33]
    let c: [U8; 33] = [3; 33]
""" + "".join(f"    console.print_int({k}(a.slice(), b.slice(), c.slice(), 31, 7))\n" for k in terms))
    trace = run(compiler, "build", extrema, "-o", exe, "--target=native", "--profile=release",
                WITCHY_NATIVE_CLIF="", WITCHY_NATIVE_ARGUMENTS="off", **isolated).stderr.decode()
    assert run(exe, "--output").stdout == b"13\n5\n4\n9\n15\n"
    for name in terms:
        code = trace.split(f"; {name} after Cranelift's mid-end\n")[1].split("}", 1)[0]
        assert ("load.i8x16" in code) == (name == "peak"), (name, code)
    assert "load.i8x16" in body(folds, "selected_first", **isolated)
    original = body(folds, "partial", WITCHY_NATIVE_INLINING="off", WITCHY_NATIVE_OPT_DISABLE="arithmetic")
    for code, test in ((packed, "icmp ult"), (original, "icmp uge")):
        chunk = next(block for block in code.split("\nblock") if "load.i8x16" in block)
        assert test in chunk, chunk
    assert "load.i8x16" not in body(folds, "partial", WITCHY_NATIVE_INLINING="off",
                                   WITCHY_NATIVE_OPT_DISABLE="fold")


    masked = Path(tmp) / "masked.wy"
    masked.write_text("""import console
import iter

fn accept(x: U8, cutoff: U8) -> Bool:
    return cutoff < x

fn filtered(data: &[U8], stop: U64, cutoff: U8, seed: U64) -> U64:
    let mut total = seed
    for i in 1..stop:
        if accept(data[i], cutoff):
            total += U8.to_u64(data[i])
    return total

fn mapped_sum(data: &[U8], stop: U64, cutoff: U8, seed: U64) -> U64:
    let mut total = seed
    for byte in map(1..stop, fn(i: U64) -> U8: data[i]):
        if accept(byte, cutoff):
            total += U8.to_u64(byte)
    return total

fn adapted(data: &[U8], stop: U64, cutoff: U8, seed: U64) -> U64:
    let mut total = seed
    for byte in filter(map(1..stop, fn(i: U64) -> U8: data[i]), fn(x: U8) -> Bool: cutoff < x):
        total += U8.to_u64(byte)
    return total

fn encode_byte(value: U8, key: U8) -> U8:
    return (value ^ key) & 63

fn encoded_iter(data: &[U8], stop: U64, key: U8) -> U64:
    let mut total: U64 = 7
    for byte in map(1..stop, fn(i: U64) -> U8: data[i]):
        total += U8.to_u64((byte ^ key) & 63)
    return total

fn encoded_filter(data: &[U8], stop: U64, cutoff: U8, key: U8) -> U64:
    let mut total: U64 = 7
    for byte in filter(map(1..stop, fn(i: U64) -> U8: data[i]), fn(x: U8) -> Bool: x > cutoff):
        total += U8.to_u64(encode_byte(byte, key))
    return total

fn produced(data: &[U8], stop: U64, key: U8, threshold: U8) -> U64:
    let mut total: U64 = 7
    for byte in filter(map(1..stop, fn(i: U64) -> U8: encode_byte(data[i], key)), fn(x: U8) -> Bool: x > threshold):
        total += U8.to_u64(byte ^ 3)
    return total

fn produced_count(data: &[U8], stop: U64, threshold: U8) -> U64:
    let mut count: U64 = 0
    for byte in map(1..stop, fn(i: U64) -> U8: data[i] & 63):
        if byte > threshold:
            count += 1
    return count

fn bits(data: &[U8], cutoff: U8, seed: U64) -> U64:
    let mut total = seed
    let mut i: U64 = 0
    while i < data.len():
        if data[i] != cutoff:
            total = total & U8.to_u64(data[i])
        i += 1
    return total

fn different(data: &[U8], other: &[U8], cutoff: U8) -> U64:
    let mut total: U64 = 0
    for i in 0..data.len():
        if data[i] > cutoff:
            total += U8.to_u64(other[i])
    return total

fn main(console: Console<Write>):
    let mut values: [U8; 49] = [201; 49]
    values[9] = 7
    values[33] = 13
    let same: [U8; 49] = [2; 49]
    for stop in 0..50:
        console.print_int(filtered(values.slice(), stop, 10, 17))
        console.print_int(mapped_sum(values.slice(), stop, 10, 17))
        console.print_int(adapted(values.slice(), stop, 10, 17))
    for stop in 0..50:
        console.print_int(encoded_iter(values.slice(), stop, 19))
        console.print_int(encoded_filter(values.slice(), stop, 100, 19))
        console.print_int(produced(values.slice(), stop, 19, 25))
        console.print_int(produced_count(values.slice(), stop, 10))
    console.print_int(adapted(values.slice(), 49, 201, 18446744073709551615))
    console.print_int(mapped_sum(values.slice(), 49, 255, 18446744073709551615))
    console.print_int(filtered(values.slice(), 49, 255, 18446744073709551615))
    console.print_int(bits(same.slice(), 2, 65535))
    console.print_int(bits(values.slice(), 7, 255))
    console.print_int(different(values.slice(), same.slice(), 10))
""")
    values = [201] * 49
    values[9], values[33] = 7, 13
    expected = [17 + sum(x for x in values[1:stop] if x > 10) for stop in range(50)]
    expected = [value for value in expected for _ in range(3)]
    for stop in range(50):
        for threshold in (-1, 100):
            expected.append(7 + sum((x ^ 19) & 63 for x in values[1:stop] if x > threshold))
        mapped = [(x ^ 19) & 63 for x in values[1:stop]]
        expected.append(7 + sum(v ^ 3 for v in mapped if v > 25))
        expected.append(sum((x & 63) > 10 for x in values[1:stop]))
    expected.extend([2**64 - 1, 2**64 - 1, 2**64 - 1, 65535, 201 & 13, 96])
    masked.with_suffix(".expected").write_text("".join(f"{x}\n" for x in expected))
    isolated = {"WITCHY_NATIVE_INLINING": "off"}
    def assert_lane_sum(ir):
        chunk = next(block for block in ir.split("\nblock") if "load.i8x16" in block)
        assert "i64x2" in chunk and "extractlane" not in chunk, chunk
        assert ir.count("extractlane") == 2, ir

    for name in ("filtered", "bits", "mapped_sum", "adapted"):
        ir = body(masked, name, **isolated)
        assert "load.i8x16" in ir
        if name != "bits":
            assert_lane_sum(ir)
        for switch in ("fold", "conditions"):
            assert "load.i8x16" not in body(masked, name, WITCHY_NATIVE_OPT_DISABLE=switch, **isolated)
    for name in ("encoded_iter", "encoded_filter"):
        ir = body(masked, name, **isolated)
        assert "umulhi" not in ir, ir  # Iterator seed is seven.
        assert_lane_sum(ir)
        assert ir.count("load.i8x16") == 1 and "bxor" in ir and "iadd_pairwise" in ir, ir
        assert "load.i8x16" not in body(masked, name, WITCHY_NATIVE_OPT_DISABLE="maps", **isolated)
    assert "load.i8x16" not in body(masked, "encoded_filter", WITCHY_NATIVE_OPT_DISABLE="mapcalls", **isolated)
    for name in ("produced", "produced_count"):
        ir = body(masked, name, **isolated)
        assert ir.count("load.i8x16") == 1 and "band" in ir, ir
        if name == "produced":
            assert_lane_sum(ir)
        for switch in ("stream", "mapcalls"):
            assert "load.i8x16" not in body(masked, name, WITCHY_NATIVE_OPT_DISABLE=switch, **isolated)
    assert "load.i8x16" not in body(masked, "different", **isolated)


    # The filter callback must still fail on the first zero byte.
    masked.write_text(masked.read_text().replace("cutoff < x",
        "U8.to_u64(cutoff) / U8.to_u64(x) > 0").replace("values[9] = 7", "values[9] = 0"))
    outcomes = []
    for disabled in ("", "stream"):
        result = run(compiler, "build", masked, "-o", exe, "--target=native",
                     "--profile=release", WITCHY_NATIVE_CLIF="adapted",
                     WITCHY_NATIVE_OPT_DISABLE=disabled, **isolated)
        assert b"load.i8x16" not in result.stderr
        stopped = subprocess.run([exe, "--output"], capture_output=True, timeout=10)
        assert stopped.returncode != 0
        outcomes.append((stopped.returncode, stopped.stdout))
    assert outcomes[0] == outcomes[1]


    window = Path(tmp) / "window.wy"
    samples = [(0, 0, 255), (7, 10, 1000), (10, 0, 100), (1, 255, 255),
               (0, 256, 300), (0, 81, 79), (2**64 - 256, 2**64 - 200, 2**64 - 1)]
    data = [i * 67 % 256 for i in range(49)]
    window.write_text("""import console

fn distance(data: &[U8], stop: U64, bias: U64, low: U64, high: U64) -> U64:
    let mut total: U64 = 7
    for i in 0..stop:
        let value = bias + U8.to_u64(data[i])
        if high >= value && low <= value:
            total += value - low
    return total

fn main(console: Console<Write>):
    let data: [U8; 49] = """ + str(data) + """
    for stop in 0..50:
""" + "".join(f"        console.print_int(distance(data.slice(), stop, {b}, {l}, {h}))\n"
              for b, l, h in samples))
    expected = [7 + sum(x + b - l for x in data[:stop] if l <= x + b <= h)
                for stop in range(50) for b, l, h in samples]
    window.with_suffix(".expected").write_text("".join(f"{x}\n" for x in expected))
    packed = body(window, "distance", **isolated)
    assert "load.i8x16" in packed and "iadd_pairwise" in packed, packed
    # Short inputs branch to scalar execution before computing the interval width.
    assert packed.index("brif ") < packed.index("umin") < packed.index("load.i8x16"), packed
    assert "load.i8x16" not in body(window, "distance", WITCHY_NATIVE_OPT_DISABLE="fold", **isolated)
    window.write_text(window.read_text().replace("value - low", "value - bias"))
    expected = [7 + sum(x for x in data[:stop] if l <= x + b <= h)
                for stop in range(50) for b, l, h in samples]
    window.with_suffix(".expected").write_text("".join(f"{x}\n" for x in expected))
    assert "load.i8x16" not in body(window, "distance", **isolated)


def check_stream_folds():
    import operator
    source = Path(tmp) / "stream_folds.wy"
    values = [(i * 113 + 49) % 256 for i in range(49)]
    declarations = ["import console", "import iter"]
    driver = ["fn main(console: Console<Write>):",
              f"    let data: [U8; 49] = {values}",
              "    for n in 0..50:"]
    cases = []
    names = []
    for op, expression, combine in [
        ("wrap", "U64.wrapping_add(total, U8.to_u64(byte))", operator.add),
        ("bits", "U8.to_u64(byte) | total", operator.or_),
        ("common", "total & U8.to_u64(byte)", operator.and_),
        ("parity", "total ^ U8.to_u64(byte)", operator.xor),
        ("smallest", "if U8.to_u64(byte) <= total:", min),
        ("largest", "if total < U8.to_u64(byte):", max),
    ]:
        extreme = combine in (min, max)
        for masked in (False, True):
            name = op + ("_selected" if masked else "_all")
            names.append(name)
            stream = "map(0..stop, fn(i: U64) -> U8: data[i])"
            extra = ""
            if masked:
                stream = f"filter({stream}, fn(x: U8) -> Bool: x > cutoff)"
                extra = ", cutoff: U8"
            update = expression + "\n            total = U8.to_u64(byte)" if extreme else "total = " + expression
            declarations.append(f"""
fn {name}(data: &[U8], stop: U64, seed: U64{extra}) -> U64:
    let mut total = seed
    for byte in {stream}:
        {update}
    return total
""")
            seeds = [(2**64 - 11, 255), (255, 98), (2**64 - 11, 98), (3, 98)] if masked else [(2**64 - 11, -1), (3, -1)]
            for seed, cutoff in seeds:
                arg = f", {cutoff}" if masked else ""
                driver.append(f"        console.print_int({name}(data.slice(), n, {seed}{arg}))")
                cases.append((seed, cutoff, combine))
    for name, condition, combine in [
        ("minimum", "U8.to_u64(data[i]) < total", min),
        ("maximum", "U8.to_u64(data[i]) >= total", max),
    ]:
        names.append(name)
        declarations.append(f"""
fn {name}(data: &[U8], stop: U64, seed: U64, cutoff: U8) -> U64:
    let mut total = seed
    for i in 0..stop:
        if data[i] > cutoff:
            if {condition}:
                total = U8.to_u64(data[i])
    return total
""")
        for seed, cutoff in [(1024, 255), (1024, 127), (0, 7)]:
            driver.append(f"        console.print_int({name}(data.slice(), n, {seed}, {cutoff}))")
            cases.append((seed, cutoff, combine))
    declarations.append("""
fn different(data: &[U8], stop: U64) -> U64:
    let mut total: U64 = 256
    for byte in map(0..stop, fn(i: U64) -> U8: data[i]):
        if U8.to_u64(byte) < total:
            total = 17
    return total
""")
    driver.append("        console.print_int(different(data.slice(), n))")
    expected = []
    for n in range(50):
        for seed, cutoff, combine in cases:
            for value in values[:n]:
                if value > cutoff:
                    seed = combine(seed, value) % (2**64)
            expected.append(seed)
        expected.append(17 if n else 256)
    source.write_text("\n".join(declarations + driver) + "\n")
    for disabled in ("", "stream", "fold"):
        result = run(compiler, "build", source, "-o", exe, "--target=native",
                     "--profile=release", WITCHY_NATIVE_CLIF="", WITCHY_NATIVE_OPT_DISABLE=disabled,
                     **isolated)
        assert list(map(int, run(exe, "--output").stdout.split())) == expected
        negative = result.stderr.decode().split("; different after Cranelift's mid-end\n")[1].split("}", 1)[0]
        assert "load.i8x16" not in negative, negative
        for name in names:
            ir = result.stderr.decode().split(f"; {name} after Cranelift's mid-end\n")[1].split("}", 1)[0]
            direct = name in ("minimum", "maximum")
            packed = not disabled or (direct and disabled == "stream")
            assert ("load.i8x16" in ir) == packed, (name, ir)
            if packed and name in ("minimum", "smallest_selected", "common_selected"):
                assert "vany_true" in ir, ir


def check_reductions():
    reductions = Path(tmp) / "reductions.wy"
    reductions.write_text("""import console

fn weighted(lo: U64, hi: U64, rate: U64) -> U64:
    let mut i = lo
    let mut value: U64 = 61
    while i < hi:
        value = (value + i * rate) % 100003
        i += 1
    return value

fn multiply(a: U64, b: U64) -> U64:
    return b * a

fn reversed(left: U64, right: U64) -> U64:
    return multiply(right, left)

fn square(left: U64, right: U64) -> U64:
    return multiply(left, left)

fn wrapped(lo: U64, hi: U64, rate: U64) -> U64:
    let mut i = lo
    let mut value: U64 = 61
    while hi > i:
        value = (value + reversed(rate, i)) % 100003
        i = 1 + i
    return value

fn nonlinear(n: U64) -> U64:
    let mut value: U64 = 0
    for i in 0..n:
        value = (value + square(i, n)) % 97
    return value

fn coefficient(x: U64) -> U64:
    return 17 * x

fn routed(a: U64, b: U64) -> U64:
    return coefficient(b)

fn scale(x: U64) -> U64:
    return reversed(x, 23)

fn polynomial(n: U64) -> U64:
    let mut total: U64 = 7
    for i in 0..n:
        total = (total + routed(n, i)) % 100003
        total = (scale(i) + total) % 100003
    return total

fn feedback(n: U64) -> U64:
    let mut total: U64 = 7
    for i in 0..n:
        total = (total + routed(i, total)) % 100003
    return total

fn squared(x: U64) -> U64:
    return x * x

fn project(a: U64, b: U64, c: U64) -> U64:
    return reversed(c, a)

fn indirect(n: U64, rate: U64) -> U64:
    let mut total: U64 = 2
    for i in 0..n:
        total = (total + squared(i)) % 97
        total = (total + project(rate, 5, i)) % 97
    return total

fn evaluated(n: U64, bias: U64) -> U64:
    let mut total: U64 = 0
    for i in 0..n:
        total = (total + square(i, bias + i)) % 97
    return total

fn checked_wrapper(x: U64, y: U64) -> U64:
    return square(x, y + x)

fn nested_check(n: U64, bias: U64) -> U64:
    let mut total: U64 = 0
    for i in 0..n:
        total = (total + checked_wrapper(i, bias)) % 97
    return total

fn squares(lo: U64, hi: U64, seed: U64) -> U64:
    let mut i = lo
    let mut value = seed
    while i < hi:
        value = (value + i * i) % 100003
        i += 1
    return value

fn mixed(n: U64) -> U64:
    let mut value: U64 = 29
    for i in 0..n:
        value = (reversed(i, i) + value) % 100003
        value = (value + i * 7) % 100003
    return value

fn score(n: U64) -> U64:
    let mut total: U64 = 9
    for i in 0..n:
        total = (i * 11 + total) % 97
        total = (total + i) % 97
    return total

fn dependent(n: U64) -> U64:
    let mut a: U64 = 1
    for i in 0..n:
        a = (a + i * a) % 97
    return a

fn main(console: Console<Write>):
    console.print_int(weighted(3, 20, 19))
    console.print_int(weighted(0, 8, 0))
    console.print_int(weighted(3, 0, 18446744073709551615))
    console.print_int(weighted(18446744073709551600, 18446744073709551615, 0))
    console.print_int(wrapped(3, 20, 19))
    console.print_int(wrapped(18446744073709551600, 18446744073709551615, 0))
    console.print_int(nonlinear(19))
    console.print_int(evaluated(19, 11))
    console.print_int(nested_check(19, 11))
    console.print_int(indirect(19, 11))
    console.print_int(polynomial(89))
    console.print_int(feedback(19))
    console.print_int(score(35))
    console.print_int(score(36))
    for n in 0..18:
        console.print_int(mixed(n))
    console.print_int(squares(4294967287, 4294967296, 100002))
    console.print_int(squares(1, 18, 100003))
    console.print_int(squares(18446744073709551615, 0, 8))
    console.print_int(dependent(19))
""")
    expected = [61 + sum(i * 19 for i in range(3, 20)), 61, 61, 61]
    expected += [expected[0], 61] + [sum(i * i for i in range(19)) % 97] * 3
    expected += [(2 + sum(i*i + 11*i for i in range(19))) % 97]
    expected += [(7 + 40 * sum(range(89))) % 100003, 7 * pow(18, 19, 100003) % 100003]
    expected += [(9 + sum(range(n)) * 12) % 97 for n in (35, 36)]
    expected += [(29 + sum(i*i + 7*i for i in range(n))) % 100003 for n in range(18)]
    expected += [(100002 + sum(i*i for i in range(2**32 - 9, 2**32))) % 100003,
                 sum(i*i for i in range(1, 18)) % 100003, 8]
    value = 1
    for i in range(19):
        value = (value + i * value) % 97
    reductions.with_suffix(".expected").write_text("".join(f"{n}\n" for n in expected + [value]))
    log = Path(tmp) / "reductions.tsv"
    split = body(reductions, "weighted", WITCHY_NATIVE_INLINING="off", WITCHY_NATIVE_OPT_REPORT=str(log))
    with log.open() as stream:
        rows = {r["instance_key"].split("@")[0]: r for r in csv.DictReader(stream, delimiter="\t")
                if r["pass"] == "reductions"}
    selected = {name for name, row in rows.items() if row["status"] == "applied"}
    assert re.fullmatch(r"\d+#1=applied,proposed=80", rows["weighted"]["decisions"]), rows["weighted"]
    assert "#1=unsupported-product,proposed=0" in rows["dependent"]["decisions"], rows["dependent"]
    limited = Path(tmp) / "limited-reductions.tsv"
    body(reductions, "weighted", WITCHY_NATIVE_INLINING="off", WITCHY_NATIVE_OPT_REPORT=str(limited),
         WITCHY_NATIVE_OPT_BUDGET="32")
    with limited.open() as stream:
        row = next(r for r in csv.DictReader(stream, delimiter="\t")
                   if r["pass"] == "reductions" and r["instance_key"].startswith("weighted@"))
    assert row["status"] == "budget" and row["expansion_bound"] == "0", row
    assert row["decisions"] == rows["weighted"]["decisions"].replace("=applied", "=budget"), row
    assert {"weighted", "score", "wrapped", "squares", "mixed", "nonlinear", "indirect", "polynomial"} <= selected, selected
    assert not {"dependent", "evaluated", "nested_check", "feedback"} & selected
    wrapped = body(reductions, "wrapped", **isolated)
    assert any(b.count("umulhi") == 2 and "call " not in b and "trapnz" not in b
               for b in wrapped.split("\nblock")), wrapped
    for option in ("arithmetic", "canonical"):
        fallback = body(reductions, "wrapped", **isolated, WITCHY_NATIVE_OPT_DISABLE=option)
        assert "call " in fallback and fallback.count("umulhi") == 1, fallback
    serial = body(reductions, "weighted", WITCHY_NATIVE_INLINING="off",
                  WITCHY_NATIVE_OPT_DISABLE="reductions")
    assert 0 < split.count("umul_overflow") < serial.count("umul_overflow")
    assert any(b.count("umulhi") == 2 and "trapnz" not in b
               for b in split.split("\nblock")), split

    # Scalar copies of a product or a forwarded result preserve both
    # factors. Every initializer still has to be accounted for.
    bound = reductions.read_text().replace("return b * a",
        "let value = b * a\n    let copy = value\n    return copy").replace(
        "return multiply(right, left)", "let term = multiply(right, left)\n    return term")
    reductions.write_text(bound)
    fast = body(reductions, "wrapped", **isolated)
    assert any(b.count("umulhi") == 2 and "call " not in b and "trapnz" not in b
               for b in fast.split("\nblock")), fast
    # The outer wrapper costs nine nodes including bindings and both
    # actuals. Finishing the inner product alone cannot license a split.
    for limit in (0, 8, 9):
        trace = Path(tmp) / f"arithmetic-work-{limit}.tsv"
        body(reductions, "wrapped", **isolated, WITCHY_NATIVE_OPT_REPORT=str(trace),
             WITCHY_NATIVE_OPT_BUDGET=str(limit))
        with trace.open() as stream:
            costs = [r for r in csv.DictReader(stream, delimiter="\t") if r["pass"] == "arithmetic"]
        assert sum(int(r["visits"]) for r in costs) == limit, costs
        outer = next(r for r in costs if r["instance_key"].startswith("reversed@"))
        assert outer["status"] == ("applied" if limit == 9 else "budget"), outer
        assert ("product=pair" in outer["decisions"]) == (limit == 9), outer
        assert all(r["status"] != "applied" for r in costs if r is not outer), costs
    # A split loop consumes the recovered factors directly. The cost
    # of cloning all three helpers would exceed the scalar body limit.
    chain = Path(tmp) / "four-terms.wy"
    chain.write_text(bound.split("fn main(")[0] + """fn combine(n: U64, k: U64) -> U64:
    let mut value: U64 = 3
    for i in 0..n:
        value = (value + reversed(k, i)) % 991
        value = (value + coefficient(i)) % 991
        value = (value + multiply(i, i)) % 991
        value = (value + i) % 991
    return value

fn main(console: Console<Write>):
    for n in 0..20:
        console.print_int(combine(n, n + 2))
""")
    chain.with_suffix(".expected").write_text("".join(
        f"{(3 + sum(i * (n + 2) + 17 * i + i * i + i for i in range(n))) % 991}\n" for n in range(20)))
    code, decisions = reported_body(chain, "combine", "reductions", "lower", **isolated)
    assert "=applied,proposed=176" in decisions, decisions
    assert any(b.count("umulhi") == 8 and "call " not in b for b in code.split("\nblock")), code
    fallback = body(chain, "combine", WITCHY_NATIVE_OPT_DISABLE="reductions", **isolated)
    assert "call " in fallback and fallback.count("umulhi") == 4, fallback
    # A zero rate makes the product safe and the unused division fail.
    # Use an even trip count so no scalar tail can hide a skipped trap.
    failing = bound.split("fn main(")[0].replace("let value = b * a", "let _ = 1 / b\n    let value = b * a")
    reductions.write_text(failing + "fn main(console: Console<Write>):\n    console.print_int(wrapped(0, 16, 0))\n")
    failures = []
    for mode in ("off", "on"):
        run(compiler, "build", reductions, "-o", exe, "--target=native", "--profile=release",
            WITCHY_NATIVE_OPT=mode, **isolated)
        result = subprocess.run([exe, "--output"], capture_output=True, timeout=10)
        failures.append((result.returncode, result.stdout, result.stderr))
    assert failures[0] == failures[1] and failures[0][0] < 0, failures


def check_versions():
    versions = Path(tmp) / "versions.wy"
    versions.write_text("""import console

fn checksum(n: U64, high: Bool) -> U64:
    let mut sum: U64 = 0
    let mut i: U64 = 0
    while i < n:
        if high:
            sum += i % 13
        else:
            sum += i % 31
        i += 1
    return sum

fn masked(n: U64, flags: U64) -> U64:
__LOCALS__
    let mode = flags
    let mut total: U64 = 0
    for i in 0..n:
        if (mode & 5) == 1:
            total += i
        else:
            total += 3
    return total

fn enabled(mode: U64) -> Bool:
    return (mode & 5) == 1

fn wrapped(n: U64, flags: U64) -> U64:
    let mut total: U64 = 0
    for i in 0..n:
        if enabled(flags):
            total += i
        else:
            total += 3
    return total

fn select_bits(mode: U64) -> U64:
    return mode & 5

fn matches_mode(mode: U64) -> Bool:
    return select_bits(mode) == 1

fn relay_mode(mode: U64) -> Bool:
    return matches_mode(mode)

fn chained(n: U64, flags: U64) -> U64:
    let mut total: U64 = 0
    for i in 0..n:
        if relay_mode(flags):
            total += i
        else:
            total += 3
    return total

fn oversized(flags: U64) -> Bool:
    return relay_mode(flags) && enabled(flags)

fn expensive(n: U64, flags: U64) -> U64:
    let mut total: U64 = 0
    for i in 0..n:
        if oversized(flags):
            total += i
    return total

fn again(stop: Bool) -> Bool:
    return stop || again(stop)

fn recursive_guard(n: U64, stop: Bool) -> U64:
    let mut result: U64 = 0
    for i in 0..n:
        if again(stop):
            result += i
    return result

fn risky(amount: U64) -> Bool:
    return (4 >> amount) == 1

fn wrapped_risky(amount: U64) -> Bool:
    return risky(amount)

fn guarded(n: U64, amount: U64) -> U64:
    let mut total: U64 = 0
    for i in 0..n:
        if wrapped_risky(amount):
            total += 1
    return total

fn argument(n: U64, divisor: U64) -> U64:
    let mut total: U64 = 0
    for i in 0..n:
        if enabled(n / divisor):
            total += 1
    return total

fn prefixed(n: U64, divisor: U64) -> U64:
    let mut total: U64 = 0
    for i in 0..n:
        total += i
        if n / divisor == 1:
            total += 1
    return total

fn moving(n: U64) -> U64:
    let mut total: U64 = 0
    for i in 0..n:
        if (i & 1) == 0:
            total += 1
    return total

fn shifting(n: U64, amount: U64) -> U64:
    let mut total: U64 = 0
    for i in 0..n:
        if (n >> amount) == 1:
            total += 1
    return total

fn alternate(n: U64) -> U64:
    let mut total: U64 = 0
    let mut high = true
    for i in 0..n:
        if high:
            total += i
        else:
            total += 10
        high = !high
    return total

fn lines(n: U64, start: Bool) -> U64:
    let mut first = start
    let mut sum: U64 = 0
    for i in 0..n:
        if first:
            sum += 10
        else:
            sum += i % 13
        first = false
    return sum

fn main(console: Console<Write>):
    console.print_int(lines(0, true))
    console.print_int(lines(4, true))
    console.print_int(lines(5, false))
    console.print_int(checksum(0, false))
    console.print_int(checksum(20, true))
    console.print_int(checksum(40, false))
    console.print_int(alternate(11))
    console.print_int(masked(6, 1))
    console.print_int(masked(6, 5))
    console.print_int(moving(7))
    console.print_int(shifting(0, 64))
    console.print_int(shifting(4, 2))
    console.print_int(wrapped(6, 1))
    console.print_int(wrapped(6, 5))
    console.print_int(guarded(0, 64))
    console.print_int(guarded(3, 2))
    console.print_int(argument(0, 0))
    console.print_int(argument(3, 2))
    console.print_int(chained(6, 1))
    console.print_int(chained(6, 5))
    console.print_int(expensive(6, 1))
    console.print_int(recursive_guard(0, false))
    console.print_int(recursive_guard(5, true))
    console.print_int(prefixed(4, 3))
""".replace("__LOCALS__", "\n".join(f"    let pad{i} = flags" for i in range(65))))
    versions.with_suffix(".expected").write_bytes(b"0\n16\n10\n0\n99\n501\n80\n15\n18\n4\n0\n4\n15\n18\n0\n3\n0\n3\n15\n18\n15\n0\n10\n10\n")
    report = Path(tmp) / "versions.tsv"
    opts = dict(WITCHY_NATIVE_INLINING="off", WITCHY_NATIVE_OPT_REPORT=str(report))
    split = body(versions, "checksum", **opts)
    with report.open() as stream:
        decisions = {(r["instance_key"].split("@")[0], r["pass"]): r
                     for r in csv.DictReader(stream, delimiter="\t")}
    assert decisions["masked", "unswitch"]["branches"] == "1"
    assert decisions["wrapped", "unswitch"]["branches"] == "1"
    assert decisions["chained", "unswitch"]["branches"] == "1"
    for name in ("shifting", "argument", "guarded"):
        assert decisions[name, "unswitch"]["decisions"].startswith("entry-guarded=1,")
    for name in ("moving", "expensive", "recursive_guard", "prefixed"):
        assert decisions[name, "unswitch"]["status"] == "variant-or-effectful"
        assert "=variant-or-effectful(" in decisions[name, "unswitch"]["decisions"]
    assert decisions["lines", "unswitch"]["removed"] == "1"
    assert "=peel(" in decisions["lines", "unswitch"]["decisions"]
    assert "=split(" in decisions["checksum", "unswitch"]["decisions"]
    assert decisions["checksum", "unswitch"]["branches"] == "1"
    assert decisions["checksum", "unroll"]["partial"] == "2"
    versions_seen = decisions["checksum", "unroll"]["decisions"].split("|")
    assert len(versions_seen) == 2
    for ordinal, row in enumerate(versions_seen, 1):
        assert row.startswith(f"{ordinal}=partial-")
        assert all(f",{key}=" in row for key in ("work", "locals", "chain", "growth"))
    assert decisions["alternate", "unroll"]["decisions"] == "1=unsupported-body"
    assert decisions["alternate", "unswitch"]["status"] == "variant-or-effectful"
    original = body(versions, "checksum", WITCHY_NATIVE_INLINING="off",
                    WITCHY_NATIVE_OPT_DISABLE="unswitch")
    assert split != original

    # Local definitions and early returns in a guard helper. The checked
    # initializer is reachable only after both the loop and the helper test.
    local = Path(tmp) / "guard-locals.wy"
    program = """import console

fn mode(flags: U64, divisor: U64) -> Bool:
    let bits = flags & 7
    if bits == 0:
        return false
    let ratio = bits / divisor
    return ratio == 1

fn score(n: U64, flags: U64, divisor: U64) -> U64:
    let mut total: U64 = 0
    for i in 0..n:
        if mode(flags, divisor):
            total += i
        else:
            total += 3
    return total

fn main(console: Console<Write>):
    console.print_int(score(0, 1, 0))
    console.print_int(score(6, 0, 0))
    console.print_int(score(6, 5, 3))
"""
    for unused in (False, True):
        text = program
        if unused:
            text = text.replace("let ratio = bits / divisor", "let ignored = bits / divisor\n    let ratio = bits")
        local.write_text(text)
        local.with_suffix(".expected").write_bytes(b"0\n18\n18\n" if unused else b"0\n18\n15\n")
        log = Path(tmp) / f"helper-{unused}.tsv"
        code = body(local, "score", WITCHY_NATIVE_OPT_REPORT=str(log), **isolated)
        with log.open() as stream:
            decision = next(r for r in csv.DictReader(stream, delimiter="\t")
                            if r["instance_key"].startswith("score@") and r["pass"] == "unswitch")
        assert decision["decisions"].startswith("entry-guarded=1,"), decision
        assert re.search(r"#\d+:if\d+=guarded\(\d+\)", decision["decisions"]), decision
        assert code.index("brif") < code.index("call fn") < code.index("jump block"), code
        assert code != body(local, "score", WITCHY_NATIVE_OPT_DISABLE="entryguards", **isolated)
        local.write_text(text.replace("score(0, 1, 0)", "score(1, 1, 0)"))
        failures = []
        for mode in ("off", "on"):
            run(compiler, "build", local, "-o", exe, "--target=native", "--profile=release",
                WITCHY_NATIVE_OPT=mode, **isolated)
            result = subprocess.run([exe, "--output"], capture_output=True, timeout=10)
            assert result.returncode and not result.stdout, result
            failures.append(result.returncode)
        assert failures[0] == failures[1]

    # Naming the condition preserves eligibility and all later reads.
    named = program.replace("if mode(flags, divisor):", "let active = mode(flags, divisor)\n        if active:")
    aliases = (named.replace("let active = mode(flags, divisor)", "let enabled = flags == 0\n        let active = enabled")
               .replace("for i in", "let mut last = false\n    for i in")
               .replace("    return total", "        last = enabled && active\n    if last:\n        return 99\n    return total"))
    moving = named.replace("mode(flags, divisor)", "mode(i, divisor)").replace("6, 0, 0", "6, 0, 2")
    prefix = named.replace("let active", "total += i\n        let active")
    for name, text, expected, applied in (
        ("named", named, b"0\n18\n15\n", True),
        ("aliases", aliases, b"0\n99\n18\n", True),
        ("moving", moving, b"0\n17\n21\n", False),
        ("prefix", prefix, b"0\n33\n30\n", False),
    ):
        local.write_text(text)
        local.with_suffix(".expected").write_bytes(expected)
        log = Path(tmp) / f"binding-{name}.tsv"
        code = body(local, "score", WITCHY_NATIVE_OPT_REPORT=str(log), **isolated)
        with log.open() as stream:
            decision = next(r for r in csv.DictReader(stream, delimiter="\t")
                            if r["instance_key"].startswith("score@") and r["pass"] == "unswitch")
        assert decision["status"] == ("applied" if applied else "variant-or-effectful"), decision
        if name == "named":
            assert code.index("brif") < code.index("call fn") < code.index("jump block"), code

    # A varying filter can hide a later invariant. The chosen version
    # must retain the filter, nested exit and any writes on skipped paths.
    filtered = """import console

fn score(n: U64, high: Bool) -> U64:
    let mut total: U64 = 0
    let mut active = high
    for i in 0..n:
        if i == 2:
            continue
        if active:
            if i == 4:
                break
            total += i
        else:
            total += 3
    return total

fn main(console: Console<Write>):
    console.print_int(score(0, true))
    console.print_int(score(6, true))
    console.print_int(score(6, false))
"""
    changed = filtered.replace("continue", "active = false")
    skipped = (filtered.replace("if i == 2:", "if i == 0:")
               .replace("if active:", "if n / i == 1:"))
    # Even an invariant division must stay behind a filter that skips it.
    guarded = (filtered.replace("if i == 2:", "if i < n:")
               .replace("if active:", "if n / (n - 6) == 1:"))
    for name, text, expected, applied in (
        ("guarded", guarded, b"0\n0\n0\n", False),
        ("filtered", filtered, b"0\n4\n15\n", True),
        ("changed", changed, b"0\n13\n18\n", False),
        ("skipped", skipped, b"0\n9\n9\n", False),
    ):
        local.write_text(text)
        local.with_suffix(".expected").write_bytes(expected)
        log = Path(tmp) / f"versions-{name}.tsv"
        code = body(local, "score", WITCHY_NATIVE_OPT_REPORT=str(log), **isolated)
        with log.open() as stream:
            decision = next(r for r in csv.DictReader(stream, delimiter="\t")
                            if r["instance_key"].startswith("score@") and r["pass"] == "unswitch")
        assert decision["visits"] == "2", decision
        assert decision["branches"] == str(int(applied)), decision
        if applied:
            assert code != body(local, "score", WITCHY_NATIVE_OPT_DISABLE="unswitch", **isolated)

    # Every backedge must agree on the next flag, including continues.
    latch = """import console

fn score(n: U64, initial: Bool) -> U64:
    let mut flag = initial
    let mut sum: U64 = 0
    for i in 0..n:
        if flag:
            sum += 10
            flag = false
            continue
        else:
            if i == 3:
                break
            sum += i
    return sum

fn main(console: Console<Write>):
    console.print_int(score(0, true))
    console.print_int(score(1, true))
    console.print_int(score(5, true))
    console.print_int(score(5, false))
"""
    conditional = latch.replace("flag = false", "if i == 1:\n                flag = false")
    bypass = latch.replace("if flag:", "if i == 0:\n            continue\n        if flag:")
    negated = latch.replace("if flag:", "if !flag:").replace("flag = false", "flag = true")
    mixed = (negated.replace("if !flag:", "let opposite = !flag\n        let copy = false == opposite\n        if copy != true:")
             .replace("            continue\n", "").replace("if i == 3:", "if opposite:"))
    toggled = (mixed.replace("flag = true", "flag = !flag")
               .replace("if opposite:\n                break", "flag = false"))
    for name, text, expected, peeled in (
        ("negated", negated, b"0\n0\n3\n13\n", True),
        ("mixed", mixed, b"0\n0\n10\n20\n", True),
        ("toggled", toggled, b"0\n0\n26\n34\n", False),
        ("stable", latch, b"0\n10\n13\n3\n", True),
        ("conditional", conditional, b"0\n10\n22\n3\n", False),
        ("bypass", bypass, b"0\n0\n12\n3\n", False),
    ):
        local.write_text(text)
        local.with_suffix(".expected").write_bytes(expected)
        log = Path(tmp) / f"latch-{name}.tsv"
        code = body(local, "score", WITCHY_NATIVE_OPT_REPORT=str(log), **isolated)
        with log.open() as stream:
            decision = next(r for r in csv.DictReader(stream, delimiter="\t")
                            if r["instance_key"].startswith("score@") and r["pass"] == "unswitch")
        assert decision["removed"] == str(int(peeled)), decision
        if peeled:
            assert code != body(local, "score", WITCHY_NATIVE_OPT_DISABLE="peel", **isolated)

    # Only the successful loop test discharges this shift obligation.
    proof = Path(tmp) / "entry.wy"
    proof.write_text("""import console

fn select_count(n: U64, amount: U64) -> U64:
    ensures true
    proof:
        auto
    let mut i: U64 = 0
    let mut total: U64 = 0
    while i < n && amount < 64:
        invariant i <= n
        invariant total <= i
        if (n >> amount) == 1:
            total += 1
        i += 1
    return total

fn main(console: Console<Write>):
    console.print_int(select_count(4, 64))
    console.print_int(select_count(5, 2))
    console.print_int(select_count(8, 1))
""")
    proof.with_suffix(".expected").write_bytes(b"0\n5\n0\n")
    # These callers establish n > 0. The amount guard must still precede
    # the shift, even when range dispatch folds the first loop test.
    code = body(proof, "select_count", **isolated)
    assert "ushr" in code and code[:code.index("ushr")].count("brif") == 1, code
    assert re.search(r"(\bv\d+) = iconst\.i64 64\n\s+(v\d+) = icmp(?:\.i64)? ult v1, \1\b"
                     r"[\s\S]*?brif \2, (block\d+), [^\n]+\n\s*\3:\s+v\d+ = ushr", code), code

    # With zero-trip calls both guards are necessary again.
    proof.write_text(proof.read_text() + """    console.print_int(select_count(0, 64))
    console.print_int(select_count(0, 0))
    console.print_int(select_count(1, 0))
    console.print_int(select_count(1, 65))
    console.print_int(select_count(0, 18446744073709551615))
""")
    proof.with_suffix(".expected").write_bytes(b"0\n5\n0\n0\n0\n1\n0\n0\n")
    for disabled in ("", "entryguards", "shifts"):
        report = Path(tmp) / f"entry-{disabled}.tsv"
        code = body(proof, "select_count", **isolated, WITCHY_NATIVE_OPT_DISABLE=disabled,
                    WITCHY_NATIVE_OPT_REPORT=str(report))
        assert "ushr" in code, code
        if disabled != "entryguards":
            assert code[:code.index("ushr")].count("brif") >= 2, code
        with report.open() as stream:
            row = next(r for r in csv.DictReader(stream, delimiter="\t")
                       if r["pass"] == "unswitch" and r["instance_key"].startswith("select_count@"))
        assert (row["decisions"].startswith("entry-guarded=1,")) == (disabled != "entryguards"), row


def check_exchange():
    # Equal counters and a cycle of forwarded values share a header.
    exchange = Path(tmp) / "exchange.wy"
    exchange.write_text("""import console

fn run(n: U64, seed: U64) -> U64:
    let mut a: U64 = 0
    let mut b: U64 = 0
    let mut left: U64 = 0
    let mut right: U64 = 0
    let mut sum: U64 = 0
    while left < n:
        let old = a
        a = b
        b = old
        sum += (seed + a) ^ (b + right)
        left += 1
        right += 1
    return sum

fn main(console: Console<Write>):
    console.print_int(run(0, 9))
    console.print_int(run(5, 4))
    console.print_int(run(7, 3))
""")
    exchange.with_suffix(".expected").write_bytes(b"0\n22\n24\n")
    for disabled in ("unroll", "unroll,carried"):
        ir = body(exchange, "run", WITCHY_NATIVE_INLINING="off",
                  WITCHY_NATIVE_OPT_DISABLE=disabled)
        assert ir.count("uadd_overflow") == (1 if disabled == "unroll" else 3), ir


def check_linear():
    source = Path(tmp) / "linear.wy"
    source.write_text("""import console

type Parts:
    first: U64
    second: U64

fn split(n: U64) -> Parts:
    return Parts(n * 7, n + 2)

fn main(console: Console<Write>):
    let mut total: U64 = 0
    for i in 0..1000:
        let p = split(i % 128)
        total += p.first ^ p.second
    console.print_int(total)
""")
    expected = sum((i % 128 * 7) ^ (i % 128 + 2) for i in range(1000))
    source.with_suffix(".expected").write_bytes(f"{expected}\n".encode())
    merged, sites = reported_body(source, "main", "linear")
    assert len(re.findall(r"block\d+/inst\d+->block\d+=merged", sites)) == 2, sites
    separate = body(source, "main", WITCHY_NATIVE_OPT_DISABLE="linear")
    assert merged.count("jump block") + 2 == separate.count("jump block"), (merged, separate)
    assert merged.count("trapnz ") == separate.count("trapnz ") == 1, merged
    assert merged.count("brif ") == separate.count("brif ") == 1, merged


def check_induction_channels():
    loops = Path(tmp) / "loops.wy"
    loops.write_text("""import console

fn channels(end: U64, seed: U64) -> U64:
    let mut left: U64 = 0
    let mut right: U64 = 0
    let mut sum = seed
    while left < end:
        sum = U64.wrapping_add(sum, (left * 7) ^ (right * 31))
        left += 1
        right += 1
    return sum

fn main(console: Console<Write>):
    console.print_int(channels(32, 1))
    console.print_int(channels(19, 7))
""")
    loops.with_suffix(".expected").write_bytes(b'15233\n5199\n')
    for name, opts in [("channels", {"WITCHY_NATIVE_INLINING": "off"}), ("main", {})]:
        merged, sites = reported_body(loops, name, "induction", "post-inline", **opts)
        assert re.search(r"block\d+:v\d+=recurrence\(v\d+\)", sites), sites
        separate = body(loops, name, WITCHY_NATIVE_OPT_DISABLE="induction", **opts)
        assert merged.count("uadd_overflow") < separate.count("uadd_overflow"), (merged, separate)


    # Latch columns agree on each incoming edge but differ across arms.
    loops.write_text("""import console

fn channels(end: U64, seed: U64) -> U64:
    let mut left = seed
    let mut right = seed
    let mut sum: U64 = 0
    for i in 0..end:
        if i & 1 == 0:
            left += 1
            right += 1
        else:
            left += 3
            right += 3
        sum += left ^ right
    return sum

fn calculate(periods: U64, units: U64, price: U64) -> U64:
    let mut amount: U64 = 0
    for day in 0..periods:
        for step in 0..units:
            if step > day || step % 3 == 2:
                amount += step
            let daily = U64.wrapping_mul(day, price)
            amount += daily + step
    return amount

fn main(console: Console<Write>):
    console.print_int(channels(32, 1))
    console.print_int(channels(19, 7))
    console.print_int(calculate(8, 13, 15))
    console.print_int(calculate(0, 40, 7))
""")
    loops.with_suffix(".expected").write_bytes(b"0\n0\n6651\n0\n")
    report = Path(tmp) / "late-columns.tsv"
    functions = inspected_functions(loops, loops.with_suffix(".expected").read_bytes(),
                                    WITCHY_NATIVE_OPT_REPORT=str(report), **isolated)
    with report.open() as stream:
        columns = [r for r in csv.DictReader(stream, delimiter="\t") if r["pass"] == "columns"]
    # Induction simplification exposes identical arguments through a
    # diamond. The daily price can now be computed outside the inner loop.
    assert any(r["instance_key"].startswith("calculate@") and r["stage"] == "post-inline"
               and "/forward=" in r["decisions"] for r in columns), columns
    daily = functions["calculate"]
    tests = [m.start() for m in re.finditer("icmp ult", daily)]
    assert len(tests) >= 2 and tests[0] < daily.index(" = imul") < tests[1], daily

    merged = functions["channels"]
    rows = [r for r in columns if r["instance_key"].startswith("channels@")]
    assert [(r["stage"], r["status"]) for r in rows] == [
        ("post-inline", "no-match"), ("post-scalar", "applied")], rows
    assert "bxor" not in merged, merged
    for disabled in ("columns", "revisit"):
        prior = body(loops, "channels", WITCHY_NATIVE_OPT_DISABLE=disabled, **isolated)
        assert "bxor" in prior, prior
    separate = body(loops, "channels", WITCHY_NATIVE_OPT_DISABLE="carried", **isolated)
    assert merged.count("uadd_overflow") < separate.count("uadd_overflow"), (merged, separate)
    loops.write_text(loops.read_text().replace("right += 3", "right += 2"))
    def oracle(end, seed):
        left = right = seed
        total = 0
        for i in range(end):
            left += 3 if i % 2 else 1
            right += 2 if i % 2 else 1
            total += left ^ right
        return total
    loops.with_suffix(".expected").write_text(f"{oracle(32, 1)}\n{oracle(19, 7)}\n6651\n0\n")
    body(loops, "channels", **isolated)

    # These independent diamonds share the same compiler settings. Keep
    # every positive and negative case in its own non-inlined function.
    functions, calls, expected = [], [], []
    cases = {}
    for threshold, step in [(17, 3), (18, 3), (17, 2)]:
        for early in (False, True):
            name = f"{'after' if early else 'before'}_{threshold}_{step}"
            before = "" if early else "        sum += left ^ right"
            after = """        sum += left ^ right
        if i == 23:
            return sum""" if early else ""
            # Distinct diamonds compare equal header values with opposite
            # polarity. The early exit observes both values before the latch.
            functions.append(f"""fn {name}(end: U64, seed: U64) -> U64:
    let mut left = seed
    let mut right = seed
    let mut sum: U64 = 0
    for i in 0..end:
{before}
        if left < 17:
            left += 1
        else:
            left += 3
        if right >= {threshold}:
            right += {step}
        else:
            right += 1
{after}
    return sum
""")
            answers = []
            for end, seed in [(32, 1), (19, 7)]:
                left = right = seed
                total = 0
                for _ in range(min(end, 24) if early else end):
                    if not early:
                        total += left ^ right
                    left += 1 if left < 17 else 3
                    right += step if right >= threshold else 1
                    if early:
                        total += left ^ right
                calls.append(f"    console.print_int({name}({end}, {seed}))")
                answers.append(total)
            cases[name] = early, any(answers)
            expected.extend(answers)
    loops.write_text("import console\n\n" + "\n".join(functions) +
                     "\nfn main(console: Console<Write>):\n" + "\n".join(calls) + "\n")
    output = "".join(f"{value}\n" for value in expected).encode()
    report = Path(tmp) / "joins.tsv"
    bodies = inspected_functions(loops, output, WITCHY_NATIVE_OPT_REPORT=str(report), **isolated)
    separate = inspected_functions(loops, output, WITCHY_NATIVE_OPT_DISABLE="carried", **isolated)
    with report.open() as stream:
        decisions = {r["instance_key"].split("@")[0]: r["decisions"]
                     for r in csv.DictReader(stream, delimiter="\t")
                     if r["pass"] == "induction" and r["stage"] == "post-inline"}
    for name, (early, different) in cases.items():
        assert ("bxor" in bodies[name]) == different, bodies[name]
        if early:
            decision = decisions[name]
            assert ("joins=1" in decision) == (not different), decision
            assert ("=latch(" in decision) == (not different), decision
        elif not different:
            assert "bxor" in separate[name], separate[name]


def check_record_flow():
    source = Path(tmp) / "record-flow.wy"
    program = """import console

type Stats:
    total: U64
    digest: U64
    count: U64

fn measure(x: U64, n: U64) -> Stats:
    let mut hash = x
    let mut sum: U64 = 0
    for i in 0..n:
        hash = U64.wrapping_mul(hash ^ i, 97)
        sum += i
    return Stats(sum, hash, n)

fn arrange(row: Stats) -> Stats:
    let result = Stats(row.count, row.digest, row.total)
    return result

fn forward(row: Stats, depth: U64) -> Stats:
    if depth == 0:
        return arrange(row)
    return forward(row, depth - 1)

fn relay(x: U64, n: U64) -> Stats:
    return forward(measure(x, n), n)

fn main(console: Console<Write>):
    console.print_int(relay(13, 0).count)
    console.print_int(relay(21, 90).count)
"""
    source.write_text(program)
    expected = source.with_suffix(".expected")
    expected.write_bytes(b"0\n4005\n")
    code = body(source, "measure", **isolated)
    assert "imul" not in code and "store" not in code, code
    assert "(i64) -> i64" in body(source, "arrange", **isolated)
    assert "imul" in body(source, "measure", WITCHY_NATIVE_OPT_DISABLE="results", **isolated)

    # A second consumer grows both the private argument and result masks.
    source.write_text(program + "    console.print_int(relay(7, 2).digest)\n")
    expected.write_bytes(b"0\n4005\n65766\n")
    assert "(i64, i64) -> i64, i64" in body(source, "arrange", **isolated)
    assert "imul" in body(source, "measure", **isolated)

    # Keep the producer evaluation when no field crosses the boundary.
    source.write_text(program.replace("row.digest, row.total", "row.digest, 42"))
    expected.write_bytes(b"42\n42\n")
    assert "() -> i64" in body(source, "arrange", **isolated)
    code = body(source, "measure", **isolated)
    assert "store" not in code and "imul" not in code and "trap" in code, code
    code = body(source, "relay", **isolated)
    assert "explicit_slot" not in code and code.count("call fn") == 2, code
    assert "store" in body(source, "measure", WITCHY_NATIVE_OPT_DISABLE="results", **isolated)

    # Empty demand crosses recursive result forwarding and explicit discards.
    wrapped = source.read_text().replace("fn arrange(", """fn wrap(x: U64, n: U64) -> Stats:
    if n > 100:
        return wrap(x, n - 1)
    return measure(x, n)

fn arrange(""").replace("forward(measure(", "forward(wrap(").replace("21, 90", "21, 103")
    source.write_text(wrapped)
    code = body(source, "measure", **isolated)
    assert "store" not in code and "imul" not in code and "trap" in code, code
    discarded = wrapped.split("    console.print_int")[0] + """    let _ = wrap(13, 0)
    let _ = wrap(21, 103)
    console.print_int(17)
"""
    source.write_text(discarded)
    expected.write_bytes(b"17\n")
    code = body(source, "wrap", **isolated)
    assert "(i64, i64)" in code.splitlines()[0] and "->" not in code.splitlines()[0], code
    assert "store" in body(source, "measure", WITCHY_NATIVE_OPT_DISABLE="results", **isolated)
    source.write_text(discarded + "    console.print_int(wrap(7, 2).digest)\n")
    expected.write_bytes(b"17\n65766\n")
    assert "imul" in body(source, "measure", **isolated)

    # Losing the last result lane must not erase a failing call.
    for variant in (wrapped, discarded):
        source.write_text(variant.replace("U64.wrapping_mul(hash ^ i, 97)", "(hash ^ i) * 97"))
        outcomes = []
        for mode in ("off", "on"):
            run(compiler, "build", source, "-o", exe, "--target=native", "--profile=release",
                WITCHY_NATIVE_OPT=mode, **isolated)
            result = subprocess.run([exe, "--output"], capture_output=True, timeout=10)
            assert result.returncode != 0
            outcomes.append((result.returncode, result.stdout))
        assert outcomes[0] == outcomes[1], outcomes



def check_projected_cycles():
    source = Path(tmp) / "projected-cycles.wy"
    program = """import console

type Stats:
    total: U64
    digest: U64
    count: U64

fn measure(x: U64, n: U64) -> Stats:
    let mut hash = x
    let mut sum: U64 = 0
    for i in 0..n:
        hash = U64.wrapping_mul(hash ^ i, 97)
        sum += i
    return Stats(sum, hash, n)

fn relay(x: U64, n: U64) -> Stats:
    return measure(x, n)

fn main(console: Console<Write>):
    console.print_int(relay(13, 0).total)
    console.print_int(relay(21, 90).total)
"""
    source.write_text(program)
    expected = source.with_suffix(".expected")
    expected.write_bytes(b"0\n4005\n")
    code = body(source, "measure", **isolated)
    assert "-> i64" in code and "store" not in code and "imul" not in code, code
    for disabled in ("results", "carried"):
        code = body(source, "measure", WITCHY_NATIVE_OPT_DISABLE=disabled, **isolated)
        assert "imul" in code and ("store" in code) == (disabled == "results"), code

    # Remap output ordinals through a constructor, including repeated reads.
    repacked = program.replace("return measure(x, n)",
                               "let row = measure(x, n)\n    return Stats(row.count, row.digest, row.total)")
    repacked = repacked.replace(").total", ").count")
    source.write_text(repacked)
    code = body(source, "measure", **isolated)
    assert "imul" not in code and "store" not in code, code
    assert "imul" in body(source, "measure", WITCHY_NATIVE_OPT_DISABLE="results", **isolated)
    source.write_text(repacked.replace("row.count", "row.total") +
                      "    console.print_int(relay(7, 2).total)\n")
    expected.write_bytes(b"0\n4005\n1\n")
    assert "imul" not in body(source, "measure", **isolated)

    # A named intermediate and an unrelated computed field keep the mapping.
    named = repacked.replace("return Stats(row.count, row.digest, row.total)",
                             "let result = Stats(row.count + 1, row.digest, row.total)\n    return result")
    source.write_text(named)
    expected.write_bytes(b"0\n4005\n")
    code = body(source, "measure", **isolated)
    assert "imul" not in code and "store" not in code, code
    # An unused checked expression still consumes its input.
    source.write_text(named.replace("row.count + 1", "row.digest + 1"))
    assert "imul" in body(source, "measure", **isolated)

    # All three output fields are observable across these calls.
    source.write_text(repacked + "    console.print_int(relay(7, 2).total)\n"
                      "    console.print_int(relay(7, 2).digest)\n")
    expected.write_bytes(b"0\n4005\n2\n65766\n")
    code = body(source, "measure", **isolated)
    assert "imul" in code and "store" in code, code

    # Demand from another caller must keep both fields, including a nested argument.
    source.write_text(program + "    console.print_int(relay(relay(1, 0).total + 7, 2).digest)\n")
    expected.write_bytes(b"0\n4005\n65766\n")
    assert "imul" in body(source, "measure", **isolated)

    # A discarded field still has to fail at the original checked multiply.
    source.write_text(program.replace("U64.wrapping_mul(hash ^ i, 97)", "(hash ^ i) * 97"))
    outcomes = []
    for mode in ("off", "on"):
        run(compiler, "build", source, "-o", exe, "--target=native", "--profile=release",
            WITCHY_NATIVE_OPT=mode, **isolated)
        result = subprocess.run([exe, "--output"], capture_output=True, timeout=10)
        assert result.returncode != 0
        outcomes.append((result.returncode, result.stdout))
    assert outcomes[0] == outcomes[1], outcomes


def check_dead_recurrences():
    source = Path(tmp) / "recurrences.wy"
    source.write_text("""import console

fn score(x: U64, n: U64) -> U64:
    let mut hash = x
    let mut sum: U64 = 0
    for i in 0..n:
        hash = U64.wrapping_mul(hash ^ i, 97)
        sum += i
    return sum + (hash ^ hash)

fn coupled(x: U64, n: U64) -> U64:
    let mut a = x
    let mut b = n
    for i in 0..n:
        a = U64.wrapping_mul(a ^ b, 7)
        b = U64.wrapping_add(b, a)
    return (a ^ a) | (b ^ b)

fn live(x: U64, n: U64) -> U64:
    let mut hash = x
    for i in 0..n:
        hash = U64.wrapping_mul(hash ^ i, 97)
    return hash | (hash ^ hash)

fn checked(x: U64, n: U64) -> U64:
    let mut hash = x
    for i in 0..n:
        hash = (hash ^ i) * 97
    return hash ^ hash

fn main(console: Console<Write>):
    console.print_int(score(13, 0))
    console.print_int(score(21, 90))
    console.print_int(coupled(3, 17))
    console.print_int(live(7, 2))
    console.print_int(checked(7, 2))
""")
    for disabled in ("", "carried", "columns"):
        result = run(compiler, "build", source, "-o", exe, "--target=native", "--profile=release",
                     WITCHY_NATIVE_CLIF="", WITCHY_NATIVE_OPT_DISABLE=disabled, **isolated)
        assert run(exe, "--output").stdout == b"0\n4005\n0\n65766\n0\n"
        for name in ("score", "coupled", "live", "checked"):
            marker = f"; {name} after Cranelift's mid-end\n"
            ir = result.stderr.decode().split(marker)[1].split("}", 1)[0]
            if name == "checked":
                assert "umul_overflow" in ir and "trapnz" in ir, ir
            else:
                assert ("imul" in ir) == (bool(disabled) or name == "live"), ir

    source.write_text(source.read_text().replace("checked(7, 2)", "checked(7, 12)"))
    stops = []
    for mode in ("off", "on"):
        run(compiler, "build", source, "-o", exe, "--target=native", "--profile=release",
            WITCHY_NATIVE_OPT=mode, **isolated)
        outcome = subprocess.run([exe, "--output"], capture_output=True, timeout=10)
        assert outcome.returncode != 0
        stops.append((outcome.returncode, outcome.stdout, outcome.stderr))
    assert stops[0] == stops[1]


def check_checked_values():
    loops = Path(tmp) / "loops.wy"
    loops.write_text("""import console

fn collect(x: U64, end: U64) -> U64:
    let mut at = x
    let mut index = x
    let mut total: U64 = 0
    while at < end:
        if index & 7 == 0:
            total += at
        else:
            total += index
        at += 2
        index += 2
    return total

fn main(console: Console<Write>):
    console.print_int(collect(0, 30))
    console.print_int(collect(5, 20))
    // The zero-trip input keeps caller bounds from proving both steps safe.
    console.print_int(collect(18446744073709551615, 18446744073709551615))
""")
    loops.with_suffix(".expected").write_bytes(b'210\n96\n0\n')
    # Two independent proofs: reuse both results of the checked operation,
    # or derive the bound from the first trap on its successful continuation.
    # Isolate each pass and also check the shipping combination.
    def traps(**options):
        return body(loops, "collect", WITCHY_NATIVE_INLINING="off", **options).count("trapnz")

    disabled = dict(WITCHY_NATIVE_OPT_DISABLE="checked-values")
    no_fact = dict(WITCHY_NATIVE_RANGES="no-continuation")
    neither = traps(**disabled, **no_fact)
    reused = traps(**no_fact)
    inferred = traps(**disabled)
    both = traps()
    assert 0 < both <= min(reused, inferred), (both, reused, inferred)
    assert max(reused, inferred) < neither, (reused, inferred, neither)


def check_frame_inputs():
    # The inlined loop and a join both forward the address of the record.
    # Keep dynamic indexing, checked addition and the early return intact.
    source = Path(tmp) / "readings.wy"
    program = """import console

type Summary:
    last: U64
    total: U64

fn consume(s: &mut Summary, readings: &[U64], limit: U64) -> U64:
    for i in 0..readings.len():
        let sample = readings[i]
        if sample < limit:
            s.total += sample
            s.last = sample
            if s.total > 4500:
                return i + 1
    return readings.len()

fn main(console: Console<Write>):
    INPUT
    let mut s = Summary(0, 15)
    for step in 0..100:
        console.print_int(consume(&mut s, first.slice(), step * 2))
        console.print_int(s.total)
        console.print_int(s.last)
"""

    def client(width):
        init = f"let mut first: [U64; {width}] = [6; {width}]"
        prefix = (200, 50, 15, 730, 2, 6, 7, 1)
        for i, value in enumerate(prefix):
            init += f"\n    first[{i}] = {value}"
        source.write_text(program.replace("INPUT", init))
        data = prefix + (6,) * (width - len(prefix))
        last, total = 0, 15
        output = []
        for step in range(100):
            for count, sample in enumerate(data, 1):
                if sample < step * 2:
                    total += sample
                    last = sample
                    if total > 4500:
                        break
            output.extend((count, total, last))
        source.with_suffix(".expected").write_text("".join(f"{n}\n" for n in output))

    client(64)
    code, sites = reported_body(source, "main", "captures", "post-induction")
    previous = body(source, "main", WITCHY_NATIVE_OPT_DISABLE="fragments")
    assert sites.count("=carry(") == 2, sites
    assert code.count("load.i64") == 1 and "trapnz" in code, code
    assert previous.count("load.i64") > code.count("load.i64"), previous

    client(8)
    small, _ = reported_body(source, "main", "induction", "post-inline", decision="frame-pressure")
    assert small == body(source, "main", WITCHY_NATIVE_OPT_DISABLE="fragments"), small


def check_dispatch_state():
    src = Path(tmp) / "dispatch.wy"
    src.write_text("""import console
import vec

type Action:
    Put
    Advance
    Back
    Inspect
    Repeat
    End

type Cursor:
    pos: U64
    trace: U64

type State:
    cursor: Cursor
    cells: Vec<U64>

type Batch:
    state: State
    first: U64
    id: U64
    last: U64

fn weight(action: &Action) -> U64:
    match action:
        Put:
            return 2
        Advance:
            return 13
        Back:
            return 6
        Inspect:
            return 21
        Repeat:
            return 2
        End:
            return 1

fn walk(mem: &Allocator, events: &[Action], s: &mut State, depth: U64):
    for step in events:
        match step:
            Advance:
                s.cursor.pos += 1
                if s.cursor.pos >= s.cells.len():
                    if let Err(back) = s.cells.push_mut(mem, 0):
                        return
            Back:
                if s.cursor.pos != 0:
                    s.cursor.pos -= 1
            Put:
                let i = s.cursor.pos
                s.cells[i] = s.cells[i] + i + 1
            Inspect:
                let value = s.cells[s.cursor.pos]
                s.cursor.trace = (s.cursor.trace * 7 + value) % 1009
            Repeat:
                if depth > 0:
                    walk(mem, events, s, depth - 1)
            End:
                if depth == 0:
                    return

type Track:
    position: U64
    side: U64

type Window:
    current: Track
    initial: U64

fn replace(w: &mut Window, n: U64):
    w.current.position = n * 4 + 3

fn turn(w: &mut Window) -> &mut U64:
    return &mut w.current.position

fn count(w: &mut Window, n: U64) -> U64:
    if n == 0:
        return w.current.position
    let mut sum: U64 = 0
    for i in 0..n:
        w.current.position += 5
        if i % 2 == 1:
            replace(w, i)
            sum += w.current.position
        sum += w.current.position
        if i % 3 == 1:
            replace(w, i * 2)
    return sum + w.current.position

fn borrow(w: &mut Window, n: U64) -> U64:
    if n == 0:
        return w.current.position
    let mut sum: U64 = 0
    for i in 0..n:
        w.current.position += 5
        if i % 2 == 1:
            let item = turn(w)
            *item = 50 + i
        sum += w.current.position
    return sum + w.current.position

fn main(out: Console<Write>, heap: Allocator):
    let Ok(cells): Vec<U64> = Vec.filled(&heap, 1, 5) else Err(code):
        return
    let mut state = State(Cursor(0, 0), cells)
    let items: [Action; 13] = [Put, Inspect, Advance, Put, Put, Repeat, Inspect, Advance, End, Back, Put, Inspect, Advance]
    for action in items.slice():
        out.print_int(weight(action))
    walk(&heap, items.slice(), &mut state, 4)
    let mut history: Vec<Batch> = Vec.new()
    if let Err(back) = history.push_mut(&heap, Batch(state, 3, 6, 8)):
        let Batch(previous, a, b, c) = back
        previous.cells.close()
        history.release_empty()
        return
    while let Ok(batch) = history.take_last_mut():
        let Batch(last, first, id, finish) = batch
        out.print_int(first + finish)
        out.print_int(last.cursor.pos)
        out.print_int(last.cursor.trace)
        out.print_int(last.cells.len())
        out.print_int(last.cells[3])
        last.cells.close()
    history.release_empty()
    for n in 0..19:
        let mut w = Window(Track(3, 1), n)
        out.print_int(count(&mut w, n))
        out.print_int(w.current.position)
        out.print_int(borrow(&mut w, n))
        out.print_int(w.current.position)
""")
    expected = [2, 21, 13, 2, 2, 2, 21, 13, 1, 6, 2, 21, 13, 11, 10, 311, 11, 12]
    for n in range(19):
        pos, total = 3, 0
        for i in range(n):
            pos += 5
            if i % 2:
                pos = i * 4 + 3
                total += pos
            total += pos
            if i % 3 == 1:
                pos = i * 8 + 3
        expected.extend([total + pos, pos])
        total = 0
        for i in range(n):
            pos = 50 + i if i % 2 else pos + 5
            total += pos
        expected.extend([total + pos, pos])
    expected = "".join(f"{x}\n" for x in expected).encode()
    report = src.with_suffix(".tsv")
    combined = inspected_functions(src, expected, "--allocator", WITCHY_NATIVE_OPT_REPORT=str(report))
    with report.open() as stream:
        entries = list(csv.DictReader(stream, delimiter="\t"))
    rows = {r["pass"]: r for r in entries if r["instance_key"].startswith("walk@")}
    # Keeping a whole take in scalar lanes makes the aggregate return
    # cheap enough for regular inlining. Forward the tag at the join,
    # then all eight active words after the success edge is known.
    site, = (r for r in entries if r["instance_key"].startswith("main@") and r["pass"] == "specialize")
    assert any(r["pass"] == "aggregates" and r["instance_key"].startswith("Vec.take_last_mut@")
               and "=take(8)" in r["decisions"] for r in entries)
    fields, = (r for r in entries if r["instance_key"].startswith("main@") and r["pass"] == "captures"
               and r["stage"] == "post-edges" and r["decisions"] == "active-fields")
    assert int(site["forwarded"]) >= 1 and int(fields["forwarded"]) >= 8, (site, fields)
    # Share the control build. Only main consumes the promoted leaf, and
    # the table assertions below inspect separate functions.
    tables = inspected_functions(src, expected, "--allocator", WITCHY_NATIVE_OPT_DISABLE="dispatch,promotedleaves,payloads")
    assert combined["main"].count("call ") < tables["main"].count("call ")
    # The first edge walk cannot thread the result until a later pass
    # removes the other work in the test block.
    fill = {r["pass"]: r for r in entries if r["instance_key"].startswith("Vec.filled@")}
    assert fill["edges"]["status"] == "no-dispatch" and fill["lateedges"]["status"] == "applied", fill
    row = rows["statewords"]
    assert row["status"] == "applied" and "fields=3 refreshes=6 deferred=0" in row["decisions"], row
    bounds = rows["loopbounds"]
    assert bounds["status"] == "applied" and "revalidate=2" in bounds["decisions"], bounds
    assert rows["dispatch"]["branches"] == "2" and rows["dispatch"]["decisions"].count("wide=true") == 2
    assert "br_table " not in combined["walk"] and "call " in combined["walk"]
    assert "br_table " not in combined["weight"] and "ushr " in combined["weight"], combined["weight"]
    assert tables["walk"].count("br_table ") == 2
    assert tables["weight"].count("br_table ") == 1
    # Compare promotion on the original CFG. Versioning would count
    # the additional cold copy of loads and stores as well.
    # The full-layout control forwards all nine words together while
    # promotion still exposes the same leaf with a temporary present.
    earlier = Path(tmp) / "promoted.tsv"
    fast = inspected_functions(src, expected, "--allocator", WITCHY_NATIVE_OPT_DISABLE="loopbounds,dispatch,payloads,armresults",
                               WITCHY_NATIVE_OPT_REPORT=str(earlier))
    with earlier.open() as stream:
        promoted, = (r for r in csv.DictReader(stream, delimiter="\t")
                     if r["instance_key"].startswith("main@") and r["pass"] == "specialize")
    assert "promoted-leaf" in promoted["decisions"] and int(promoted["forwarded"]) >= 9, promoted
    assert fast["main"].count("call ") < tables["main"].count("call ")
    disabled = dict(WITCHY_NATIVE_OPT_DISABLE="statewords,loopbounds,dispatch,payloads,armresults")
    slow = inspected_functions(src, expected, "--allocator", **disabled)
    # The cursor, length and allocation handle survive dispatch. Reacquire
    # all three after recursive work and buffer growth.
    assert "br_table " in fast["walk"] and "call " in fast["walk"], fast["walk"]
    assert fast["walk"].count("load.i64") < slow["walk"].count("load.i64")
    assert fast["walk"].count("store") == slow["walk"].count("store")
    isolated = dict(WITCHY_NATIVE_INLINING="off")
    fast = inspected_functions(src, expected, "--allocator", WITCHY_NATIVE_OPT_DISABLE="loopbounds,dispatch,payloads", **isolated)
    slow = inspected_functions(src, expected, "--allocator", **isolated, **disabled)
    # Returning the eight-word owner needs no intermediate copy after
    # updating the vector length, even when the call is retained.
    take = fast["Vec.take_last_mut"]
    assert "stack_addr" not in take and "explicit_slot" not in take, take
    assert fast["count"].count("load.i64") < slow["count"].count("load.i64")
    # A returned exclusive borrow can modify the field later.
    assert fast["borrow"] == slow["borrow"] and "call " in fast["borrow"]
    inspected_functions(src, expected, "--allocator", WITCHY_NATIVE_OPT_BUDGET="1")
    inspected_functions(src, expected, "--allocator", WITCHY_NATIVE_CHECKED="1")


def check_field_cycle():
    source = Path(tmp) / "field.wy"
    source.write_text("""import console

type Record:
    value: U64
    tag: U64

fn bump(r: &mut Record):
    r.value += 1

fn countdown(r: &mut Record, n: U64) -> U64:
    let mut total: U64 = 0
    while r.value > n:
        total += r.value
        r.value -= 1
    return total

fn step(r: &mut Record, n: U64) -> U64:
    while r.value < n:
        if r.value % 3 == 0:
            r.value += 2
        else:
            r.value += 1
        if r.value == 11:
            return 99
    return r.value

fn indirect(r: &mut Record, n: U64) -> U64:
    while r.value < n:
        bump(r)
        r.value += 1
    return r.value

fn mixed(r: &mut Record, n: U64) -> U64:
    while r.value > n:
        r.tag += r.value
        r.value -= 1
    return r.tag

fn conditional(r: &mut Record, n: U64) -> U64:
    for i in 0..n:
        if i % 2 == 0:
            r.tag = (r.tag + i) % 127
            r.value = r.tag
            if r.tag == 33:
                return 42
    return r.tag

fn generate(word: &mut U64, n: U64) -> U64:
    let mut row: [U64; 5] = [0; 5]
    for j in 0..n:
        for k in 0..5:
            *word = (*word * 3 + k) % 257
            row[k] = *word
            if *word == 19:
                return j
    return row[2]

fn advance(word: &mut U64):
    *word = *word + 1

fn observe(word: &mut U64, n: U64):
    for i in 0..n:
        advance(word)
        *word = *word * 2

fn reset(word: &mut U64, n: U64):
    *word = n
    for i in 0..n:
        *word += 2

fn initialized(word: &mut U64, n: U64):
    advance(word)
    for i in 0..n:
        *word *= 2

fn main(out: Console<Write>):
    let mut r = Record(97, 3)
    for i in 0..65:
        out.print_int(countdown(&mut r, i))
        out.print_int(r.value)
        out.print_int(step(&mut r, 64 - i))
        out.print_int(r.value)
        out.print_int(indirect(&mut r, 101 - i))
        out.print_int(r.value)
        out.print_int(mixed(&mut r, 30 + i))
        out.print_int(r.value)
    for i in 0..27:
        out.print_int(conditional(&mut r, i))
        out.print_int(r.tag)
        out.print_int(r.value)
    let mut word: U64 = 7
    for n in 0..21:
        out.print_int(generate(&mut word, n))
        out.print_int(word)
    observe(&mut word, 4)
    out.print_int(word)
    for i in 0..6:
        reset(&mut word, i)
        out.print_int(word)
        initialized(&mut word, i)
        out.print_int(word)
""")
    value, tag = 97, 3
    expected = []
    for i in range(65):
        stop = min(value, i)
        expected.extend([sum(range(stop + 1, value + 1)), stop])
        value = stop
        while value < 64 - i:
            value += 2 if value % 3 == 0 else 1
            if value == 11:
                expected.append(99)
                break
        else:
            expected.append(value)
        expected.append(value)
        while value < 101 - i:
            value += 2
        expected.extend([value, value])
        stop = min(value, 30 + i)
        tag += sum(range(stop + 1, value + 1))
        value = stop
        expected.extend([tag, value])
    for n in range(27):
        for i in range(0, n, 2):
            value = tag = (tag + i) % 127
            if tag == 33:
                expected.append(42)
                break
        else:
            expected.append(tag)
        expected.extend([tag, value])
    word = 7
    for n in range(21):
        row = [0] * 5
        for j in range(n):
            for k in range(5):
                word = row[k] = (word * 3 + k) % 257
                if word == 19:
                    break
            else:
                continue
            expected.append(j)
            break
        else:
            expected.append(row[2])
        expected.append(word)
    for _ in range(4):
        word = (word + 1) * 2
    expected.append(word)
    for i in range(6):
        expected.extend([i * 3, (i * 3 + 1) << i])
    source.with_suffix(".expected").write_text("".join(f"{x}\n" for x in expected))
    report = source.with_suffix(".tsv")
    on = body(source, "countdown", WITCHY_NATIVE_OPT_REPORT=str(report), **isolated)
    with report.open() as stream:
        status = {r["instance_key"].split("@")[0]: r["status"] for r in csv.DictReader(stream, delimiter="\t")
                  if r["pass"] == "fieldcycle"}
    assert status["countdown"] == status["step"] == "applied", status
    assert status["indirect"] == "no-match", status
    assert status["mixed"] == status["conditional"] == "applied", status
    seeded = body(source, "conditional", **isolated)
    assert seeded.index("load.i64") < seeded.index("jump ") < seeded.index("store "), seeded
    assert "load.i64" not in seeded[seeded.index("jump "):], seeded
    with report.open() as stream:
        status = {r["instance_key"].split("@")[0]: r["status"] for r in csv.DictReader(stream, delimiter="\t")
                  if r["pass"] == "wordstate"}
    assert status["generate"] == "applied" and status["observe"] == "no-match", status
    assert status["reset"] == status["initialized"] == "applied", status
    off = body(source, "countdown", WITCHY_NATIVE_OPT_DISABLE="fieldcycle,wordstate", **isolated)
    # An initial read still occurs on the original path. The store
    # remains inside the loop so that early returns see the update.
    assert on.index("load.i64") < on.index("jump ") < on.index("store ")
    assert "load.i64" not in on[on.index("jump "):]
    assert off.index("jump ") < off.index("load.i64")


def check_ledger_fields():
    source = Path(tmp) / "stores.wy"
    source.write_text("""import console

type Book:
    credit: U64
    debit: U64
    count: U64

fn record(book: &mut Book, rate: U64) -> U64:
    book.debit = book.credit + rate
    book.count += 1
    book.debit = rate + book.credit
    return book.count

fn changed(book: &mut Book, rate: U64) -> U64:
    book.debit = book.credit + rate
    book.credit += 1
    book.debit = rate + book.credit
    return book.credit

fn main(console: Console<Write>):
    let mut b = Book(9, 0, 0)
    for i in 0..17:
        console.print_int(record(&mut b, i))
        console.print_int(b.debit)
        console.print_int(changed(&mut b, i))
        console.print_int(b.debit)
""")
    expected = [v for i in range(17) for v in (i+1, 9+2*i, 10+i, 10+2*i)]
    source.with_suffix(".expected").write_text("".join(f"{v}\n" for v in expected))
    record = body(source, "record", **isolated)
    original = body(source, "record", **isolated, WITCHY_NATIVE_OPT_DISABLE="overwrites")
    changed = body(source, "changed", **isolated)
    assert original.count("store ") == changed.count("store ") == 3, (original, changed)
    assert record.count("store ") == 2 and "trapnz" in record.split("store ")[1], record

    ledger = Path(tmp) / "ledger.wy"
    ledger.write_text("""import console

type Ledger:
    credit: U64
    debit: U64
    count: U64

fn post(book: &mut Ledger, n: U64) -> U64:
    let mut i: U64 = 0
    while i < n:
        let start = book.credit
        book.debit = start
        book.debit = i & 255
        book.count = U64.wrapping_add(book.count, book.credit)
        book.credit = U64.wrapping_add(start, book.debit)
        i += 1
    return book.count

fn main(console: Console<Write>):
    let mut b = Ledger(17, 3, 0)
    console.print_int(post(&mut b, 37))
    console.print_int(b.credit)
    console.print_int(b.debit)
""")
    ledger.with_suffix(".expected").write_bytes(b'8399\n683\n36\n')
    compact = body(ledger, "post", **isolated)
    original = body(ledger, "post", WITCHY_NATIVE_OPT_DISABLE="fields", **isolated)
    assert compact.count("load.i64") < original.count("load.i64"), (compact, original)

    # Once inlined, the ledger also qualifies for private frame promotion.
    # Test both routes independently and require the combined result to
    # retain at least as much of the saving as either one alone.
    def reloads(disabled):
        return body(ledger, "main", WITCHY_NATIVE_OPT_DISABLE=disabled).count("load.i64")
    neither = reloads("fields,fragments")
    fields = reloads("fragments")
    promoted = reloads("fields")
    both = reloads("")
    assert max(fields, promoted) < neither, (neither, fields, promoted)
    assert both <= min(fields, promoted), (fields, promoted, both)


def check_captured_authority():
    # Stream reads exercise a held grant and advance its cursor. Task
    # context is ambient even through a wrapper with no authority arguments.
    probe = Path(tmp) / "authority-reads.wy"
    probe.write_text("""import console

fn take(input: &Console<Read>) -> U64:
    return input.next_byte()

fn pair(input: &Console<Read>) -> U64:
    return take(input) * 1000 + take(input)

fn context(x: U64) -> U64:
    if memory.in_task():
        return x
    return memory.first_word()

fn wrapped(x: U64) -> U64:
    return context(x)

fn ambient(x: U64) -> U64:
    return wrapped(x) + wrapped(x)

fn score(data: &[U8]) -> U64:
    return U8.to_u64(data[0])

fn through(data: &[U8]) -> U64:
    return score(data) + wrapped(7) + score(data)

fn branch(data: &[U8], flag: Bool) -> U64:
    let mut v = score(data)
    if flag:
        v += wrapped(7)
    return v + score(data)

fn consume(data: &[U8], input: &Console<Read>) -> U64:
    return score(data) + take(input) + score(data)

fn main(out: Console<Write>, input: Console<Read>):
    out.print_int(pair(&input))
    out.print_int(ambient(7))
    let data: [U8; 2] = [5; 2]
    out.print_int(through(data.slice()))
    out.print_int(branch(data.slice(), true))
    out.print_int(branch(data.slice(), false))
    out.print_int(consume(data.slice(), &input))
""")
    data = Path(tmp).resolve() / "bytes"
    report = Path(tmp) / "authority-reads.tsv"
    result = run(compiler, "build", probe, "-o", exe, "--target=native", "--profile=release",
                 WITCHY_NATIVE_OPT_REPORT=str(report), WITCHY_NATIVE_CLIF="", **isolated)
    with report.open() as stream:
        facts = {r["instance_key"].split("@")[0]: r["decisions"]
                 for r in csv.DictReader(stream, delimiter="\t") if r["pass"] == "effects"}
    assert "may=1,held=false,delegated=false,exercised=false,captured=false,reachable=true,ambient=true" in facts["ambient"], facts
    assert "may=10b83,held=true,delegated=false,exercised=true,captured=false,reachable=true,ambient=false" in facts["pair"], facts
    assert "between=1,transparent=true" in facts["through"], facts
    assert "between=1,transparent=false" in facts["consume"], facts
    for name in ("pair", "ambient", "through", "branch", "consume"):
        section = result.stderr.decode().split(f"; {name} after Cranelift's mid-end")[1].split("}", 1)[0]
        assert section.count(" = call ") == (3 if name == "consume" else 2), section
    for payload, expected, last in ((b"ABC", 65066, 77), (b"AB", 65066, 266), (b"A", 65256, 266), (b"", 256256, 266)):
        data.write_bytes(payload)
        assert run(exe, "--output", f"--input={data}").stdout == f"{expected}\n0\n10\n10\n10\n{last}\n".encode()
    assert not run(exe, "--output", reject=b"Console<Read> requires --input").stdout

    baseline = run(compiler, "build", probe, "-o", exe, "--target=native", "--profile=release",
                   WITCHY_NATIVE_CLIF="", WITCHY_NATIVE_OPT_DISABLE="interleaved", **isolated)
    for name in ("through", "branch"):
        section = baseline.stderr.decode().split(f"; {name} after Cranelift's mid-end")[1].split("}", 1)[0]
        assert section.count(" = call ") == 3, section
    data.write_bytes(b"ABC")
    assert run(exe, "--output", f"--input={data}").stdout == b"65066\n0\n10\n10\n10\n77\n"

    # A task query observes the active context. A pause also allows
    # resumption with a new word and ends the window for prior reads.
    task = Path(tmp) / "task-context.wy"
    task.write_text("""import console
import tasks

fn score(data: &[U8]) -> U64:
    return U8.to_u64(data[0])

fn context() -> U64:
    if memory.in_task():
        return memory.first_word()
    return 999

fn observed(data: &[U8]) -> U64:
    return score(data) + context() + score(data)

fn crossing(data: &[U8]) -> U64 suspends:
    return score(data) + pause_for(31) + score(data)

fn work(out: Console<Write>) suspends:
    let data: [U8; 2] = [5; 2]
    out.print_int(observed(data.slice()))
    out.print_int(crossing(data.slice()))
    out.print_int(context())

fn main(out: Console<Write>, allocator: Allocator):
    out.print_int(context())
    let Ok(made): Task = Task.spawn(&allocator, 8192, work, out) else Err(back):
        return
    let mut task = made
    let first = task.resume(13)
    let second = task.resume(57)
    task.close()
""")
    for disabled in ("", "interleaved"):
        result = run(compiler, "build", task, "-o", exe, "--target=native", "--profile=release",
                     WITCHY_NATIVE_CLIF="", WITCHY_NATIVE_OPT_DISABLE=disabled)
        assert run(exe, "--output", "--allocator").stdout == b"999\n23\n67\n57\n"
        for name in ("observed", "crossing"):
            section = result.stderr.decode().split(f"; {name} after Cranelift's mid-end")[1].split("}", 1)[0]
            expected = 1 if name == "observed" and not disabled else 2
            assert section.count("load.i8 ") == expected, section

    source = Path(tmp) / "logger.wy"
    source.write_text("""import console

type Logger:
    out: Console<Write>
    lines: U64

fn classify(out: &Console<Write>, x: U64) -> U64:
    return x

fn read(log: &Logger) -> U64:
    return classify(&log.out, log.lines)

fn repeated(log: &Logger) -> U64:
    return read(log) + read(log)

fn echo(log: &Logger) -> U64:
    log.out.print_int(log.lines)
    return log.lines

fn observed(log: &Logger) -> U64:
    return echo(log) + echo(log)

fn constant(log: &Logger) -> U64:
    log.out.print_int(9)
    return 1

fn literal(log: &Logger) -> U64:
    return constant(log) + constant(log)

fn changed(log: &mut Logger) -> U64:
    let before = read(log)
    log.lines += 1
    return before + read(log)

fn main(console: Console<Write>):
    let mut log = Logger(console, 7)
    log.out.print_int(repeated(&log))
    log.out.print_int(observed(&log))
    log.out.print_int(literal(&log))
    let result = changed(&mut log)
    log.out.print_int(result)
""")
    original = source.read_text()
    nested = original.replace("type Logger:\n    out: Console<Write>",
                              "type Sink:\n    out: Console<Write>\n\ntype Logger:\n    sink: Sink")
    nested = nested.replace("log.out", "log.sink.out").replace("Logger(console,", "Logger(Sink(console),")
    for shape, program in (("flat", original), ("nested", nested)):
        source.write_text(program)
        for disabled in ("", "effects", "projections"):
            report = Path(tmp) / f"authority-{shape}-{disabled}.tsv"
            result = run(compiler, "build", source, "-o", exe, "--target=native", "--profile=release",
                         WITCHY_NATIVE_OPT_REPORT=str(report), WITCHY_NATIVE_CLIF="", WITCHY_NATIVE_OPT_DISABLE=disabled, **isolated)
            if not disabled:
                remaining = 65536
                with report.open() as stream:
                    for event in csv.DictReader(stream, delimiter="\t"):
                        if event["pass"] == "effects":
                            remaining -= int(event["visits"])
                            assert remaining >= 0 and event["decisions"].endswith(f"remaining={remaining}"), event
                rows = report.read_text().splitlines()
                assert any("repeated@" in row and "delegated=true,exercised=false,captured=true,reachable=true,ambient=false" in row for row in rows)
                assert any("observed@" in row and "exercised=true,captured=true" in row for row in rows)
                # No field supplies the argument or result. The token
                # load itself must contribute READ to the effect mask.
                literal, = (r for r in rows if r.startswith("effects\t") and "literal@" in r)
                mask = int(re.search(r"may=([0-9a-f]+),", literal)[1], 16)
                assert mask & 1 and "exercised=true,captured=true,reachable=true,ambient=false" in literal, literal
            assert run(exe, "--output").stdout == b"14\n7\n7\n14\n9\n9\n2\n15\n"
            assert not run(exe, reject=b"Console<Write> requires --output").stdout
            for name in ("repeated", "observed", "literal", "changed"):
                marker = f"; {name} after Cranelift's mid-end\n"
                section = result.stderr.decode().split(marker)[1].split("}", 1)[0]
                assert section.count(" = call ") == (1 if name == "repeated" and not disabled else 2), section


def check_window_effects():
    source = Path(tmp) / "window.wy"
    source.write_text("""import console

fn word(data: &[U8], at: U64) -> U64:
    return data.read_le64(at)

type Packet:
    bytes: [U8; 10]

fn fixed(data: &Packet, at: U64) -> U64:
    let view = data.bytes.slice()
    return word(view, at)

fn twice(data: &Packet, at: U64) -> U64:
    return fixed(data, at) + fixed(data, at)

fn row(data: &[[U8; 10]; 2], i: U64) -> U64:
    return word(data[i].slice(), 0)

fn pair(data: &[[U8; 10]; 2], i: U64) -> U64:
    return row(data, i) + row(data, i)

fn selected(packets: &[Packet; 2], i: U64) -> U64:
    let item = &packets[i]
    if i == 0:
        return fixed(item, 1)
    return word(item.bytes.slice(), 1)

fn combined(packets: &[Packet; 2], i: U64) -> U64:
    return selected(packets, i) + selected(packets, i)

fn noisy_item(out: &Console<Write>, packets: &[Packet; 2], i: U64) -> U64:
    let item = &packets[emit(out, i)]
    return fixed(item, 1)

fn trace_items(out: &Console<Write>, packets: &[Packet; 2], i: U64) -> U64:
    return noisy_item(out, packets, i) + noisy_item(out, packets, i)

fn rewrite(packets: &mut [Packet; 2], i: U64) -> U64:
    let before = selected(packets, i)
    packets[i].bytes[1] = 10
    return before + selected(packets, i)

fn noisy_row(out: &Console<Write>, data: &[[U8; 10]; 2], i: U64) -> U64:
    return word(data[emit(out, i)].slice(), 0)

fn trace_rows(out: &Console<Write>, data: &[[U8; 10]; 2], i: U64) -> U64:
    return noisy_row(out, data, i) + noisy_row(out, data, i)

fn update(packet: &mut Packet, at: U64) -> U64:
    let before = fixed(packet, at)
    packet.bytes[1] = 9
    return before + fixed(packet, at)

fn view(data: &[U8], start: U64, end: U64) -> U64:
    return word(data.part(start, end), 0)

nopanic fn width(data: &[U8], start: U64, end: U64) -> U64:
    ensures true
    proof:
        auto
    if end > data.len():
        return 0
    if start > end:
        return 0
    return data.part(start, end).len()

fn named_view(data: &[U8], start: U64, end: U64) -> U64:
    let region = data.part(start, end)
    if region.len() == 8:
        let window = region.part(0, region.len())
        return word(window, 0)
    return 0

fn named_pair(data: &[U8], start: U64, end: U64) -> U64:
    return named_view(data, start, end) + named_view(data, start, end)

fn repeated(data: &[U8], start: U64, end: U64) -> U64:
    return view(data, start, end) + view(data, start, end)

fn guarded(data: &[U8], start: U64, end: U64) -> U64:
    return width(data, start, end) + width(data, start, end)

fn changed(data: &mut [U8], start: U64) -> U64:
    let before = word(data, start)
    data[start] = 13
    return before + word(data, start)

fn emit(out: &Console<Write>, x: U64) -> U64:
    out.print_int(x)
    return x

fn noisy(out: &Console<Write>, data: &[U8], start: U64, end: U64) -> U64:
    return data.part(start, emit(out, end)).len()

fn named_noisy(out: &Console<Write>, data: &[U8], start: U64, end: U64) -> U64:
    let region = data.part(start, emit(out, end))
    return region.len()

fn observed(out: &Console<Write>, data: &[U8], start: U64, end: U64) -> U64:
    return noisy(out, data, start, end) + noisy(out, data, start, end)

fn named_observed(out: &Console<Write>, data: &[U8], start: U64, end: U64) -> U64:
    return named_noisy(out, data, start, end) + named_noisy(out, data, start, end)

fn main(console: Console<Write>):
    let mut data: [U8; 10] = [0; 10]
    data[1] = 7
    data[2] = 1
    console.print_int(repeated(data.slice(), 1, 9))
    console.print_int(repeated(data.slice(), 2, 10))
    console.print_int(named_pair(data.slice(), 1, 9))
    console.print_int(named_pair(data.slice(), 2, 10))
    console.print_int(named_pair(data.slice(), 4, 4))
    console.print_int(guarded(data.slice(), 1, 9))
    console.print_int(guarded(data.slice(), 9, 1))
    console.print_int(guarded(data.slice(), 0, 11))
    let mut packet = Packet(data)
    let rows: [[U8; 10]; 2] = [data, data]
    let mut packets: [Packet; 2] = [packet, packet]
    console.print_int(combined(&packets, 0))
    console.print_int(combined(&packets, 1))
    console.print_int(trace_items(&console, &packets, 1))
    console.print_int(rewrite(&mut packets, 0))
    console.print_int(twice(&packet, 1))
    console.print_int(pair(&rows, 1))
    console.print_int(trace_rows(&console, &rows, 1))
    console.print_int(update(&mut packet, 1))
    console.print_int(changed(data.slice_mut(), 1))
    console.print_int(observed(&console, data.slice(), 1, 10))
    console.print_int(named_observed(&console, data.slice(), 0, 8))
""")
    expected = b"526\n2\n526\n2\n0\n16\n0\n0\n526\n526\n1\n1\n526\n529\n526\n134656\n1\n1\n134656\n528\n532\n10\n10\n18\n8\n8\n16\n"
    for disabled in ("", "effects", "projections"):
        result = run(compiler, "build", source, "-o", exe, "--target=native", "--profile=release",
                     WITCHY_NATIVE_CLIF="", WITCHY_NATIVE_OPT_DISABLE=disabled, **isolated)
        assert run(exe, "--output").stdout == expected
        def section(name):
            marker = f"; {name} after Cranelift's mid-end\n"
            return result.stderr.decode().split(marker)[1].split("}", 1)[0]
        for name in ("repeated", "guarded", "named_pair", "twice", "pair", "combined"):
            assert section(name).count(" = call ") == (2 if disabled else 1), section(name)
        for name in ("changed", "observed", "named_observed", "trace_rows", "update", "trace_items", "rewrite"):
            assert section(name).count(" = call ") == 2, section(name)
        assert "trap" not in section("width") and "trap" in section("word")

    # The enclosing slice is valid but its seven bytes cannot supply a word.
    source.write_text(source.read_text().replace("repeated(data.slice(), 1, 9)", "repeated(data.slice(), 1, 8)"))
    outcomes = []
    for disabled in ("", "effects"):
        run(compiler, "build", source, "-o", exe, "--target=native", "--profile=release",
            WITCHY_NATIVE_OPT_DISABLE=disabled, **isolated)
        stopped = subprocess.run([exe, "--output"], capture_output=True, timeout=10)
        assert stopped.returncode != 0 and not stopped.stdout
        outcomes.append(stopped.returncode)
    assert outcomes[0] == outcomes[1]


def check_slice_effects():
    source = Path(tmp) / "slice_effects.wy"
    source.write_text("""import console

fn lookup(data: &[U64], at: U64) -> U64:
    return data[at] + data.len()

fn relay(data: &[U64], at: U64) -> U64:
    return lookup(data, at)

fn repeat(data: &[U64], at: U64) -> U64:
    return relay(data, at) + relay(data, at)

fn distinct(data: &[U64], a: U64, b: U64) -> U64:
    return lookup(data, a) + lookup(data, b)

fn emit(out: &Console<Write>, at: U64) -> U64:
    out.print_int(at)
    return at

fn noisy(out: &Console<Write>, data: &[U64], at: U64) -> U64:
    return data[emit(out, at)]

fn observed(out: &Console<Write>, data: &[U64], at: U64) -> U64:
    return noisy(out, data, at) + noisy(out, data, at)

fn scale(x: U64) -> U64:
    return x * 5 + 1

fn store(data: &mut [U64], at: U64, x: U64):
    data[at] = x

fn forward(data: &mut [U64], at: U64, x: U64):
    store(data, at, x)

fn publish(out: &Console<Write>, data: &mut [U64], at: U64, x: U64):
    data[at] = x
    out.print_int(data[at])

fn external_write(out: &Console<Write>, data: &mut [U64], at: U64) -> U64:
    let before = scale(at)
    publish(out, data, at, before)
    return before + scale(at)

fn wrapped(data: &mut [U64], at: U64) -> U64:
    let before = scale(at)
    forward(data, at, before)
    return before + scale(at)

fn mixed_reads(data: &mut [U64], at: U64) -> U64:
    let width = extent(data)
    let old = lookup(data, at)
    forward(data, at, 23)
    return width + old + extent(data) + lookup(data, at)

fn stable_extent(data: &mut [U64], at: U64) -> U64:
    let before = extent(data)
    store(data, at, before)
    return before + extent(data)

fn mutated(data: &mut [U64], at: U64) -> U64:
    let before = lookup(data, at)
    forward(data, at, 19)
    return before + lookup(data, at)

fn independent(data: &mut [U64], at: U64) -> U64:
    let before = scale(at)
    data[at] = before
    return before + scale(at)

fn extent(data: &[U64]) -> U64:
    return data.len() + 1

fn descriptor(data: &mut [U64], at: U64) -> U64:
    let before = extent(data)
    data[at] = before
    return before + extent(data)

fn changed(data: &mut [U64], at: U64) -> U64:
    let before = lookup(data, at)
    data[at] = 17
    return before + lookup(data, at)

fn main(console: Console<Write>):
    let mut data: [U64; 3] = [7; 3]
    data[1] = 11
    console.print_int(repeat(data.slice(), 0))
    console.print_int(repeat(data.slice(), 1))
    console.print_int(distinct(data.slice(), 0, 1))
    console.print_int(observed(&console, data.slice(), 1))
    console.print_int(changed(data.slice_mut(), 1))
    console.print_int(independent(data.slice_mut(), 1))
    console.print_int(descriptor(data.slice_mut(), 2))
    console.print_int(data[1] + data[2])
    console.print_int(wrapped(data.slice_mut(), 2))
    console.print_int(stable_extent(data.slice_mut(), 1))
    console.print_int(mutated(data.slice_mut(), 2))
    console.print_int(data[1] + data[2])
    console.print_int(external_write(&console, data.slice_mut(), 0))
    console.print_int(mixed_reads(data.slice_mut(), 0))
""")
    source.with_suffix(".expected").write_bytes(b"20\n28\n24\n1\n1\n22\n34\n12\n8\n10\n22\n8\n36\n23\n1\n2\n38\n")
    # Only the extent survives the wrapped write. Both element reads must run.
    for mode, status, calls in (("", "applied", 4), ("regions", "disabled", 5),
                                ("dependencies", "disabled", 5), ("zero", "budget", 5)):
        report = Path(tmp) / f"writers-{mode}.tsv"
        options = {"WITCHY_NATIVE_OPT_BUDGET": "0"} if mode == "zero" else {"WITCHY_NATIVE_OPT_DISABLE": mode}
        ir = body(source, "mixed_reads", WITCHY_NATIVE_OPT_REPORT=str(report), **options, **isolated)
        assert ir.count("call ") == calls, ir
        with report.open() as stream:
            writer, = (r for r in csv.DictReader(stream, delimiter="\t")
                       if r["pass"] == "writers" and r["instance_key"].startswith("forward@"))
        assert writer["status"] == status and int(writer["visits"]) == (status == "applied"), writer
        assert writer["decisions"].startswith("leaf=") == (status == "applied"), writer
    for name in ("wrapped", "stable_extent"):
        ir = body(source, name, **isolated)
        assert ir.count("call ") == 2, ir
        assert body(source, name, WITCHY_NATIVE_OPT_DISABLE="regions", **isolated).count("call ") == 3
    for name in ("mutated", "external_write"):
        assert body(source, name, **isolated).count("call ") == 3
    for name in ("independent", "descriptor"):
        assert body(source, name, **isolated).count("call ") == 1
        assert body(source, name, WITCHY_NATIVE_OPT_DISABLE="interleaved", **isolated).count("call ") == 2
    assert body(source, "repeat", **isolated).count("call ") == 1
    for switch in ("effects", "projections", "compositional"):
        assert body(source, "repeat", **isolated, WITCHY_NATIVE_OPT_DISABLE=switch).count("call ") == 2
    for name in ("distinct", "observed", "changed"):
        assert body(source, name, **isolated).count("call ") == 2


    # Full slices carry a base and an extent. A writer to a separate
    # aggregate cannot change the payload, but a changed extent still
    # prevents reuse even when the base is identical.
    views = Path(tmp) / "field-views.wy"
    views.write_text("""import console

type Row:
    label: U64
    cells: [U64; 3]

fn read(data: &[U64], at: U64) -> U64:
    return data[at] + data.len()

fn write(row: &mut Row, value: U64):
    row.cells = [value; 3]

fn distinct(source: &Row, target: &mut Row, at: U64) -> U64:
    let before = read(source.cells.slice(), at)
    write(target, 42)
    return before + read(source.cells.slice(), at)

fn shorter(source: &Row, target: &mut Row, at: U64) -> U64:
    let before = read(source.cells.slice(), at)
    write(target, 31)
    return before + read(source.cells.slice().part(0, 2), at)

fn changed(row: &mut Row, at: U64) -> U64:
    let before = read(row.cells.slice(), at)
    write(row, 27)
    return before + read(row.cells.slice(), at)

fn main(console: Console<Write>):
    let src = Row(1, [7; 3])
    let mut dst = Row(2, [3; 3])
    console.print_int(distinct(&src, &mut dst, 1))
    console.print_int(changed(&mut dst, 1))
    console.print_int(dst.cells[1])
    console.print_int(shorter(&src, &mut dst, 0))
    console.print_int(dst.cells[0])
""")
    views.with_suffix(".expected").write_bytes(b"20\n75\n27\n19\n31\n")
    for disabled in ("", "regions", "effects", "interleaved"):
        code = body(views, "distinct", WITCHY_NATIVE_OPT_DISABLE=disabled, **isolated)
        assert code.count("call ") == (3 if disabled else 2), code
    for name in ("changed", "shorter"):
        code = body(views, name, **isolated)
        assert code.count("call ") == 3, code


def check_branch_overwrites():
    source = Path(tmp) / "branch-writes.wy"
    source.write_text("""import console

type Item:
    number: U64
    tag: U64

fn replace(item: &mut Item, flag: Bool):
    item.number = 8
    if flag:
        item.tag = 1
        item.number = 11
    else:
        item.number = 17

fn partial(item: &mut Item, flag: Bool):
    item.number = 8
    if flag:
        item.number = 12
    else:
        item.tag = 9

fn observe(item: &mut Item, flag: Bool):
    item.number = 8
    if flag:
        item.tag = item.number
        item.number = 15
    else:
        item.number = 13

fn nested(item: &mut Item, outer: Bool, inner: Bool):
    item.number = 5
    if outer:
        if inner:
            item.number = 21
        else:
            item.number = 22
    else:
        item.number = 23

fn joined(item: &mut Item, flag: Bool):
    item.number = 6
    if flag:
        item.tag = 3
    else:
        item.tag = 4
    item.number = 24

fn escape(item: &mut Item, outer: Bool, inner: Bool):
    item.number = 7
    if outer:
        if inner:
            return
        item.tag = 5
    item.number = 25

fn copy_tag(item: &mut Item):
    item.number = 5
    item.number = item.tag

fn choose_tag(item: &mut Item, flag: Bool):
    item.number = 6
    if flag:
        item.number = item.tag
    else:
        item.number = 11

fn checked_path(item: &mut Item, flag: Bool, x: U64):
    item.number = 9
    if flag:
        item.tag = x + 1
    item.number = 26

fn main(console: Console<Write>):
    let mut item = Item(0, 0)
    replace(&mut item, true)
    console.print_int(item.number)
    console.print_int(item.tag)
    replace(&mut item, false)
    console.print_int(item.number)
    partial(&mut item, true)
    console.print_int(item.number)
    partial(&mut item, false)
    console.print_int(item.number)
    observe(&mut item, true)
    console.print_int(item.tag)
    console.print_int(item.number)
    observe(&mut item, false)
    console.print_int(item.number)
    nested(&mut item, true, true)
    console.print_int(item.number)
    nested(&mut item, true, false)
    console.print_int(item.number)
    nested(&mut item, false, false)
    console.print_int(item.number)
    joined(&mut item, true)
    console.print_int(item.number)
    console.print_int(item.tag)
    joined(&mut item, false)
    console.print_int(item.tag)
    escape(&mut item, true, true)
    console.print_int(item.number)
    escape(&mut item, true, false)
    console.print_int(item.number)
    console.print_int(item.tag)
    copy_tag(&mut item)
    console.print_int(item.number)
    choose_tag(&mut item, true)
    console.print_int(item.number)
    choose_tag(&mut item, false)
    console.print_int(item.number)
    checked_path(&mut item, true, 8)
    console.print_int(item.tag)
    checked_path(&mut item, false, 18446744073709551615)
    console.print_int(item.number)
""")
    source.with_suffix(".expected").write_bytes(b"11\n1\n17\n12\n8\n8\n15\n13\n21\n22\n23\n24\n3\n4\n7\n25\n5\n5\n5\n11\n9\n26\n")
    for name, saving in (("replace", 1), ("partial", 0), ("observe", 0),
                         ("nested", 1), ("joined", 1), ("escape", 0), ("checked_path", 0),
                         ("copy_tag", 1), ("choose_tag", 1)):
        if name == "replace":
            enabled, sites = reported_body(source, name, "regions", "memory", **isolated)
            assert re.search(r"inst\d+=remove-store", sites), sites
        else:
            enabled = body(source, name, **isolated)
        disabled = body(source, name, **isolated, WITCHY_NATIVE_OPT_DISABLE="overwrites")
        assert enabled.count("store ") + saving == disabled.count("store "), (enabled, disabled)


def check_field_repeats():
    # A range proof removes the only return of the other field.
    # Preserve the getter call and reuse its result in the caller.
    live = Path(tmp) / "live-getter.wy"
    getter = """import console

type Account:
    points: U64
    reserve: U64

fn pick(account: &Account, amount: U8) -> U64:
    let n = U8.to_u64(amount)
    if (n & 15) > 15:
        return account.reserve
    return account.points

fn audit(account: &Account, amount: U8) -> U64:
    let before = pick(account, amount)
    return before + account.points

fn main(console: Console<Write>):
    let row = Account(4, 20)
    console.print_int(audit(&row, 7))
    console.print_int(audit(&row, 255))
"""
    live.write_text(getter)
    live.with_suffix(".expected").write_bytes(b"8\n8\n")
    code, sites = reported_body(live, "pick", "regions", "revisit", decision="returned-field=", **isolated)
    assert "returned-field=applied" in sites and "brif" not in code, (sites, code)
    audit = body(live, "audit", **isolated)
    assert "call fn" in audit and "load.i64" not in audit, audit
    for disabled in ("revisit", "fields"):
        assert "load.i64" in body(live, "audit", WITCHY_NATIVE_OPT_DISABLE=disabled, **isolated)
    joined = getter.replace("    if (n", "    let mut result = account.points\n    if (n")
    joined = joined.replace("return account.reserve", "result = account.reserve").replace("return account.points", "return result")
    live.write_text(joined)
    assert "load.i64" not in body(live, "audit", **isolated)
    assert "load.i64" in body(live, "audit", WITCHY_NATIVE_OPT_DISABLE="revisit", **isolated)
    live.write_text(getter.replace("> 15", "> 14"))
    live.with_suffix(".expected").write_bytes(b"8\n24\n")
    assert "load.i64" in body(live, "audit", **isolated)

    # Value simplification alone can reveal the returned field.
    plain = getter.replace("    if (n & 15) > 15:\n        return account.reserve\n    return account.points",
                           "    return account.points | (n & 0)")
    live.write_text(plain)
    live.with_suffix(".expected").write_bytes(b"8\n8\n")
    audit = body(live, "audit", **isolated)
    assert "call fn" in audit and "load.i64" not in audit, audit
    assert "load.i64" in body(live, "audit", WITCHY_NATIVE_OPT_DISABLE="revisit", **isolated)
    live.write_text(plain.replace("n & 0", "n & 8"))
    live.with_suffix(".expected").write_bytes(b"8\n16\n")
    assert "load.i64" in body(live, "audit", **isolated)

    # Removing the only store enables a complete read survey and
    # returned-field discovery before the caller is lowered.
    writer = getter.replace(": &Account", ": &mut Account").replace(
        "let row =", "let mut row =").replace("audit(&row", "audit(&mut row")
    writer = writer.replace("    if (n", "    let saved = account.points\n    if (n").replace(
        "return account.reserve", "account.points = account.reserve").replace("return account.points", "return saved")
    live.write_text(writer)
    live.with_suffix(".expected").write_bytes(b"8\n8\n")
    survey = Path(tmp) / "writer-getter.tsv"
    audit = body(live, "audit", WITCHY_NATIVE_OPT_REPORT=str(survey), **isolated)
    assert "call fn" in audit and "load.i64" not in audit, audit
    with survey.open() as stream:
        changes = [r["decisions"] for r in csv.DictReader(stream, delimiter="\t")
                   if r["pass"] == "regions" and r["stage"] == "revisit" and r["instance_key"].startswith("pick@")]
    assert changes == [f"wave=1,{k}=applied" for k in ("writes", "reads", "returned-field")], changes
    assert "load.i64" in body(live, "audit", WITCHY_NATIVE_OPT_DISABLE="revisit", **isolated)
    live.write_text(writer.replace("> 15", "> 14"))
    live.with_suffix(".expected").write_bytes(b"8\n24\n")
    assert "load.i64" in body(live, "audit", **isolated)

    # Discover relay before audit so reverse discovery alone would
    # lower audit before the result of the leaf call is available.
    for source, loan in ((getter, "&"), (writer, "&mut ")):
        relay = f"""fn relay(account: {loan}Account, amount: U8) -> U64:
    let saved = pick(account, amount)
    return saved

"""
        program = source.replace("fn audit", relay + "fn audit").replace("before = pick", "before = relay")
        first = f"    console.print_int(audit({loan}row, 7))"
        live.write_text(program.replace(first, first.replace("audit", "relay") + "\n" + first))
        live.with_suffix(".expected").write_bytes(b"4\n8\n8\n")
        audit = body(live, "audit", **isolated)
        assert "call fn" in audit and "load.i64" not in audit, audit
        assert "load.i64" in body(live, "audit", WITCHY_NATIVE_OPT_DISABLE="dependencies", **isolated)
        middle = relay.replace("fn relay", "fn middle")
        live.write_text(live.read_text().replace("saved = pick", "saved = middle")
                        .replace("fn relay", middle + "fn relay"))
        audit = body(live, "audit", **isolated)
        assert "call fn" in audit and "load.i64" not in audit, audit
    live.write_text(live.read_text().replace("> 15", "> 14"))
    live.with_suffix(".expected").write_bytes(b"4\n8\n24\n")
    assert "load.i64" in body(live, "audit", **isolated)

    repeated = Path(tmp) / "live-reads.wy"
    calls = getter.replace("fn audit(account: &Account", "fn audit(account: &mut Account")
    calls = calls.replace("let row =", "let mut row =").replace("audit(&row", "audit(&mut row")
    calls = calls.replace("return before + account.points",
                          "account.reserve += 1\n    return before + pick(account, amount)")
    repeated.write_text(calls)
    repeated.with_suffix(".expected").write_bytes(b"8\n8\n")
    _, sites = reported_body(repeated, "pick", "regions", "revisit", decision="reads=", **isolated)
    assert "reads=applied" in sites, sites
    assert body(repeated, "audit", **isolated).count("call fn") == 1
    for disabled in ("revisit", "fields", "effects"):
        assert body(repeated, "audit", WITCHY_NATIVE_OPT_DISABLE=disabled, **isolated).count("call fn") == 2
    # Masking out a field removes its only live use, without deleting an edge.
    masked = calls.replace("    if (n & 15) > 15:\n        return account.reserve\n    return account.points",
                           "    return account.points | (account.reserve & 0)")
    repeated.write_text(masked)
    audit, sites = reported_body(repeated, "audit", "effects", "pre-inline", **isolated)
    assert audit.count("call fn") == 1
    retained = re.search(r"inst\d+/(inst\d+)=disjoint\|", sites)
    assert retained and f"=reuse({retained[1]})" in sites, sites
    assert body(repeated, "audit", **isolated, WITCHY_NATIVE_OPT_DISABLE="revisit").count("call fn") == 2
    for program, expected in (
        (calls.replace("> 15", "> 14"), b"8\n43\n"),
        (calls.replace("account.reserve +=", "account.points +="), b"9\n11\n"),
        (calls.replace("return account.points", "return account.points + (account.reserve & 1)"), b"9\n9\n"),
    ):
        repeated.write_text(program)
        repeated.with_suffix(".expected").write_bytes(expected)
        assert body(repeated, "audit", **isolated).count("call fn") == 2

    # A live bit of reserve invalidates reuse despite identical operands.
    live_bit = Path(tmp) / "live-bit.wy"
    live_bit.write_text(masked.replace("reserve & 0", "reserve & 1"))
    live_bit.with_suffix(".expected").write_bytes(b"9\n9\n")
    audit, sites = reported_body(live_bit, "audit", "effects", "pre-inline", **isolated)
    assert audit.count("call fn") == 2
    assert re.search(r"inst\d+/inst\d+=invalidate\|", sites) and "=reuse(" not in sites, sites

    # Only the dead return reads unused. Even after both the return
    # and read summaries improve, the divisor remains observable.
    checked = calls.replace("    reserve: U64", "    reserve: U64\n    unused: U64")
    checked = checked.replace("return account.reserve", "return account.unused")
    checked = checked.replace("account.reserve += 1", "account.reserve -= 1")
    checked = checked.replace("Account(4, 20)", "Account(4, 3, 12)")
    helper = "fn guarded(row: &Account) -> U64:\n    let _ = 100 / row.reserve\n    return row.points\n\n"
    indirect = checked.replace("fn pick(", helper + "fn pick(").replace("return account.points", "return guarded(account)")
    direct = checked.replace("return account.points", "let _ = 100 / account.reserve\n    return account.points")
    for program in (direct, indirect):
        repeated.with_suffix(".expected").write_bytes(b"8\n8\n")
        repeated.write_text(program)
        assert body(repeated, "audit", **isolated).count("call fn") == 2
        repeated.write_text(program.replace("account.reserve -=", "account.unused -="))
        assert body(repeated, "audit", **isolated).count("call fn") == 1
        repeated.write_text(program.replace("Account(4, 3, 12)", "Account(4, 1, 12)"))
        outcomes = []
        for mode in ("off", "on"):
            run(compiler, "build", repeated, "-o", exe, "--target=native", "--profile=release",
                WITCHY_NATIVE_OPT=mode, **isolated)
            result = subprocess.run([exe, "--output"], capture_output=True, timeout=10)
            assert result.returncode and not result.stdout, result
            outcomes.append((result.returncode, result.stderr))
        assert outcomes[0] == outcomes[1], outcomes

    source = Path(tmp) / "fields.wy"
    source.write_text("""import console

type Pair:
    left: U64
    right: U64

fn first(p: &Pair) -> U64:
    return p.left

fn paths(p: &Pair, flag: Bool) -> U64:
    if flag:
        return first(p)
    return p.left

fn after_paths(p: &Pair, flag: Bool) -> U64:
    let a = paths(p, flag)
    return a + p.left

fn merged(p: &Pair, flag: Bool) -> U64:
    let mut value = p.left
    if flag:
        value = first(p)
    return value

fn after_merged(p: &Pair, flag: Bool) -> U64:
    let a = merged(p, flag)
    return a + p.left

fn choice(p: &Pair, flag: Bool) -> U64:
    if flag:
        return first(p)
    return p.right

fn after_choice(p: &Pair, flag: Bool) -> U64:
    let a = choice(p, flag)
    return a + p.left

fn carried(p: &Pair, n: U64) -> U64:
    let mut value = first(p)
    for i in 0..n:
        if i == 1:
            value = p.left
    return value

fn after_carried(p: &Pair, n: U64) -> U64:
    let a = carried(p, n)
    return a + p.left

fn varying(p: &Pair, n: U64) -> U64:
    let mut value = first(p)
    for i in 0..n:
        if i == 1:
            value = p.right
    return value

fn after_varying(p: &Pair, n: U64) -> U64:
    let a = varying(p, n)
    return a + p.left

fn both(p: &Pair) -> U64:
    return p.left + p.right

fn bump(p: &mut Pair):
    p.right += 1

fn across(p: &mut Pair) -> U64:
    let a = first(p)
    bump(p)
    return a + first(p)

fn direct(p: &mut Pair) -> U64:
    let a = first(p)
    p.right += 1
    return a + first(p)

fn overlap(p: &mut Pair) -> U64:
    let a = both(p)
    bump(p)
    return a + both(p)

type Wrapped:
    tag: U64
    pair: Pair

fn forwarded(p: &Pair) -> U64:
    return first(p)

fn reuse_field(w: &mut Wrapped) -> U64:
    let a = forwarded(&w.pair)
    w.tag = 9
    return a + w.pair.left

fn second_field(p: &Pair) -> U64:
    return p.right

fn changed_field(w: &mut Wrapped) -> U64:
    let a = second_field(&w.pair)
    bump(&mut w.pair)
    return a + w.pair.right

fn shifted(p: &Pair) -> U64:
    return p.left + 1

fn transformed(p: &Pair) -> U64:
    let a = shifted(p)
    return a + p.left

fn delegated(w: &Wrapped) -> U64:
    return w.tag + first(&w.pair)

fn nested(w: &mut Wrapped) -> U64:
    let a = delegated(w)
    w.pair.right += 1
    let b = delegated(w)
    w.pair.left += 1
    return a + b + delegated(w)

fn known(p: &mut Pair) -> U64:
    p.left = 1
    bump(p)
    if first(p) == 1:
        return p.right
    return 0

fn changed(p: &mut Pair) -> U64:
    p.right = 1
    bump(p)
    if second_field(p) == 1:
        return p.left
    return 0

fn main(console: Console<Write>):
    let mut pair = Pair(3, 5)
    console.print_int(across(&mut pair))
    console.print_int(direct(&mut pair))
    console.print_int(overlap(&mut pair))
    console.print_int(pair.right)
    let mut w = Wrapped(2, Pair(7, 11))
    console.print_int(nested(&mut w))
    console.print_int(w.pair.right)
    console.print_int(reuse_field(&mut w))
    console.print_int(changed_field(&mut w))
    console.print_int(transformed(&w.pair))
    console.print_int(after_paths(&w.pair, true))
    console.print_int(after_paths(&w.pair, false))
    console.print_int(after_merged(&w.pair, true))
    console.print_int(after_merged(&w.pair, false))
    console.print_int(after_choice(&w.pair, true))
    console.print_int(after_choice(&w.pair, false))
    console.print_int(after_carried(&w.pair, 0))
    console.print_int(after_carried(&w.pair, 3))
    console.print_int(after_varying(&w.pair, 0))
    console.print_int(after_varying(&w.pair, 3))
    console.print_int(known(&mut pair))
    console.print_int(changed(&mut pair))
""")
    source.with_suffix(".expected").write_bytes(b"6\n6\n21\n8\n28\n12\n16\n25\n17\n16\n16\n16\n16\n16\n21\n16\n16\n16\n21\n9\n0\n")
    known, sites = reported_body(source, "known", "regions", "memory", **isolated)
    assert re.search(r"inst\d+=getter\(v\d+\)", sites), sites
    assert known.count("call ") == 2 and "brif" not in known, known
    assert "brif" in body(source, "known", **isolated, WITCHY_NATIVE_OPT_DISABLE="fields")
    assert "brif" in body(source, "changed", **isolated)
    for name, calls in (("across", 2), ("direct", 1), ("nested", 2)):
        assert body(source, name, **isolated).count("call ") == calls
        assert body(source, name, **isolated, WITCHY_NATIVE_OPT_DISABLE="fields").count("call ") == calls + 1
    assert body(source, "overlap", **isolated).count("call ") == 3
    reused = body(source, "reuse_field", **isolated)
    assert "load.i64" not in reused and "call " in reused, reused
    assert "load.i64" in body(source, "reuse_field", **isolated, WITCHY_NATIVE_OPT_DISABLE="fields")
    for name in ("after_paths", "after_merged", "after_carried"):
        ir = body(source, name, **isolated)
        assert "load.i64" not in ir and "call " in ir, ir
        assert "load.i64" in body(source, name, **isolated, WITCHY_NATIVE_OPT_DISABLE="fields")
    for name in ("changed_field", "transformed", "after_choice", "after_varying"):
        assert "load.i64" in body(source, name, **isolated)


def check_repeated():
    # The outer calls agree only after matching checked arithmetic
    # and separately emitted literals at the inner call sites.
    nested = Path(tmp) / "nested.wy"
    nested.write_text("""import console

fn combine(x: U64, y: U64) -> U64:
    return x * 3 + y

fn adjust(x: U64) -> U64:
    return x + 1

fn repeated(x: U64, y: U64) -> U64:
    let a = adjust(combine(x + y, 7))
    let b = adjust(combine(y + x, 7))
    return a + b

fn wrapped(x: U64, y: U64) -> U64:
    let a = adjust((combine(x + y, 7) + y) * 2)
    let b = adjust(2 * (y + combine(y + x, 7)))
    return a + b

fn different(x: U64, y: U64) -> U64:
    let a = adjust(combine(x + y, 7) + 3)
    let b = adjust(combine(y + x, 7) + 4)
    return a + b

fn changed(x: U64, y: U64) -> U64:
    return combine(x + y, 7) + combine(y + x, 8)

fn main(console: Console<Write>):
    for i in 0..16:
        console.print_int(repeated(i, 3))
        console.print_int(changed(i, 3))
        console.print_int(wrapped(i, 3))
        console.print_int(different(i, 3))
""")
    expected = [v for i in range(16) for v in (6*i+34, 6*i+33, 12*i+78, 6*i+41)]
    nested.with_suffix(".expected").write_bytes("".join(f"{x}\n" for x in expected).encode())
    for disabled in ("", "joined", "effects"):
        code = body(nested, "repeated", WITCHY_NATIVE_OPT_DISABLE=disabled, **isolated)
        assert code.count("call ") == (4 if disabled else 2), code
        assert "trapnz" in code, code
        wrapped = body(nested, "wrapped", WITCHY_NATIVE_OPT_DISABLE=disabled, **isolated)
        assert wrapped.count("call ") == (4 if disabled else 2), wrapped
        assert "trapnz" in wrapped, wrapped
    assert body(nested, "different", **isolated).count("call ") == 3
    assert body(nested, "changed", **isolated).count("call ") == 2

    repeated = Path(tmp) / "repeated.wy"
    repeated.write_text("""import console

type Sample:
    value: U64

type Row:
    cells: [U64; 2]
    default_value: Sample

fn select_cell(row: &Row, index: U64) -> U64:
    return row.cells[index] + row.default_value.value

fn twice(row: &Row, index: U64) -> U64:
    return select_cell(row, index) + select_cell(row, index)

fn noisy(out: &Console<Write>, row: &Row, index: U64) -> U64:
    return row.cells[emit(out, index)]

fn read(sample: &Sample) -> U64:
    return sample.value

fn separate(source: &Sample, target: &mut Sample) -> U64:
    let a = read(source)
    target.value += a
    return a + read(source)

fn update(first: &mut Sample, by: U64, second: &mut Sample):
    first.value += by
    second.value += first.value

fn through(source: &Sample, first: &mut Sample, second: &mut Sample) -> U64:
    let a = read(source)
    update(first, a, second)
    return a + read(source)

fn shared_target(first: &mut Sample, second: &mut Sample) -> U64:
    let a = read(second)
    update(first, a, second)
    return a + read(second)

fn private_update(source: &Sample, first: &mut Sample, second: &mut Sample) -> U64:
    let a = read(source)
    let b = read(first)
    let c = read(second)
    update(first, a, second)
    return a + b + c + read(source) + read(first) + read(second)

fn middle(left: &Sample, target: &mut Sample, right: &Sample) -> U64:
    let a = read(left)
    let b = read(target)
    let c = read(right)
    target.value += 1
    return a + b + c + read(left) + read(right) + read(target)

fn barrier(out: &Console<Write>, source: &Sample, target: &mut Sample) -> U64:
    let a = read(source)
    let b = emit(out, target.value)
    target.value += 1
    return a + b + read(source) + read(target)

fn intervening(source: &Sample, target: &mut Sample) -> U64:
    let a = read(source)
    let b = read(target)
    target.value += 1
    return a + b + read(source) + read(target)

fn stable(sample: &Sample) -> U64:
    return read(sample) + read(sample)

fn across(sample: &Sample, flag: Bool) -> U64:
    let a = read(sample)
    let mut bonus: U64 = 2
    if flag:
        bonus = 5
    return a + bonus + read(sample)

fn optional_read(sample: &Sample, other: &Sample, flag: Bool) -> U64:
    let a = read(sample)
    let mut bonus: U64 = 2
    if flag:
        bonus = read(other)
    return a + bonus + read(sample)

fn optional_output(out: &Console<Write>, sample: &Sample, flag: Bool) -> U64:
    let a = read(sample)
    let mut bonus: U64 = 2
    if flag:
        bonus = emit(out, a)
    return a + bonus + read(sample)

fn conditional(sample: &mut Sample, flag: Bool) -> U64:
    let a = read(sample)
    if flag:
        sample.value += 1
    return a + read(sample)

fn change(sample: &mut Sample) -> U64:
    let a = read(sample)
    sample.value += 1
    return a + read(sample)

fn classify(out: &Console<Write>, x: U64) -> U64:
    if x < 9:
        return x
    return x / 2

fn delegate(out: &Console<Write>, x: U64) -> U64:
    return classify(out, x)

fn repeat(out: &Console<Write>, x: U64) -> U64:
    let a = delegate(out, x)
    let b = delegate(out, x)
    let c = classify(out, x)
    let d = delegate(out, x)
    return a + b + c + d

fn emit(out: &Console<Write>, x: U64) -> U64:
    out.print_int(x)
    return x

fn main(console: Console<Write>):
    let row = Row([2, 9], Sample(4))
    console.print_int(twice(&row, 1))
    console.print_int(twice(&row, 0))
    let first = noisy(&console, &row, 1)
    console.print_int(first + noisy(&console, &row, 1))
    let source = Sample(3)
    let mut target = Sample(4)
    console.print_int(separate(&source, &mut target))
    console.print_int(target.value)
    let mut lo = Sample(4)
    let mut hi = Sample(5)
    console.print_int(private_update(&source, &mut lo, &mut hi))
    let mut changed = Sample(10)
    let right = Sample(7)
    console.print_int(middle(&source, &mut changed, &right))
    console.print_int(barrier(&console, &source, &mut changed))
    console.print_int(intervening(&source, &mut target))
    console.print_int(target.value)
    let mut other = Sample(1)
    console.print_int(through(&source, &mut target, &mut other))
    console.print_int(shared_target(&mut target, &mut other))
    console.print_int(target.value)
    console.print_int(other.value)
    let mut s = Sample(6)
    console.print_int(stable(&s))
    console.print_int(change(&mut s))
    console.print_int(across(&s, true))
    console.print_int(across(&s, false))
    console.print_int(optional_read(&s, &source, true))
    console.print_int(optional_read(&s, &source, false))
    console.print_int(optional_output(&console, &s, true))
    console.print_int(optional_output(&console, &s, false))
    console.print_int(conditional(&mut s, false))
    console.print_int(conditional(&mut s, true))
    console.print_int(repeat(&console, 5))
    console.print_int(repeat(&console, 20))
    let a = emit(&console, 4)
    console.print_int(a + emit(&console, 4))
""")
    repeated.with_suffix(".expected").write_bytes(b"26\n12\n1\n1\n18\n6\n7\n34\n41\n11\n29\n21\n8\n6\n47\n23\n35\n12\n13\n19\n16\n17\n16\n7\n21\n16\n14\n15\n20\n40\n4\n4\n8\n")
    enabled = body(repeated, "repeat", WITCHY_NATIVE_INLINING="off")
    disabled = body(repeated, "repeat", WITCHY_NATIVE_INLINING="off",
                    WITCHY_NATIVE_OPT_DISABLE="effects")
    adjacent = body(repeated, "repeat", WITCHY_NATIVE_INLINING="off",
                    WITCHY_NATIVE_OPT_DISABLE="interleaved")
    assert enabled.count("call ") == 2 and adjacent.count("call ") == 3
    assert disabled.count("call ") == 4

    assert body(repeated, "separate", **isolated).count("call ") == 1
    for switch in ("effects", "interleaved", "compositional"):
        assert body(repeated, "separate", **isolated, WITCHY_NATIVE_OPT_DISABLE=switch).count("call ") == 2
    assert body(repeated, "through", **isolated).count("call ") == 2
    for switch in ("regions", "interleaved", "effects"):
        assert body(repeated, "through", **isolated, WITCHY_NATIVE_OPT_DISABLE=switch).count("call ") == 3
    assert body(repeated, "shared_target", **isolated).count("call ") == 3
    # A changed read leaves unrelated results available on both sides.
    for name, before, after in (("intervening", 4, 3), ("middle", 6, 4), ("private_update", 7, 6)):
        assert body(repeated, name, **isolated).count("call ") == after
        assert body(repeated, name, **isolated, WITCHY_NATIVE_OPT_DISABLE="interleaved").count("call ") == before
    assert body(repeated, "barrier", **isolated).count("call ") == 4
    assert body(repeated, "across", WITCHY_NATIVE_INLINING="off").count("call ") == 1
    assert body(repeated, "across", WITCHY_NATIVE_INLINING="off",
                WITCHY_NATIVE_OPT_DISABLE="interleaved").count("call ") == 2
    assert body(repeated, "optional_read", **isolated).count("call ") == 2
    assert body(repeated, "optional_read", **isolated, WITCHY_NATIVE_OPT_DISABLE="interleaved").count("call ") == 3
    assert body(repeated, "optional_output", **isolated).count("call ") == 3
    assert body(repeated, "conditional", WITCHY_NATIVE_INLINING="off").count("call ") == 2
    assert body(repeated, "stable", WITCHY_NATIVE_INLINING="off").count("call ") == 1
    assert body(repeated, "change", WITCHY_NATIVE_INLINING="off").count("call ") == 2
    assert body(repeated, "twice", WITCHY_NATIVE_INLINING="off").count("call ") == 1
    assert body(repeated, "twice", WITCHY_NATIVE_INLINING="off",
                WITCHY_NATIVE_OPT_DISABLE="projections").count("call ") == 2
    refusal = run(exe, reject=b"Console<Write> requires --output")
    assert refusal.returncode == 2 and not refusal.stdout


def check_indexed_updates():
    src = Path(tmp) / "indexed.wy"
    src.write_text("""import console

type Low:
    value: U64
    at: U64

fn scatter(order: &[U16; 4], bins: &mut [U64]) -> Low:
    let mut low = Low(100, 0)
    for step in 0..4:
        let target = U16.to_u64((*order)[step])
        let next = bins[target] + 3
        bins[target] = next
        if next < low.value:
            low = Low(next, step)
    return low

fn adjust(codes: &[U16; 4], values: &mut [U64]):
    for i in 0..4:
        values[U16.to_u64((*codes)[i])] += 1

fn guarded(codes: &[U16; 4], values: &mut [U64]):
    let mut i: U64 = 0
    let mut stop: U64 = 4
    while i < stop:
        let key = U16.to_u64((*codes)[i])
        values[key] += 2
        if key == 1:
            stop = 1
        i += 1

fn main(out: Console<Write>):
    let order: [U16; 4] = [1, 0, 1, 2]
    let mut bins: [U64; 3] = [2, 7, 1]
    let small = scatter(&order, bins.slice_mut())
    out.print_int(small.value)
    out.print_int(small.at)
    adjust(&order, bins.slice_mut())
    guarded(&order, bins.slice_mut())
    for i in 0..3:
        out.print_int(bins[i])
""")
    for switch in ("fixedloops", ""):
        report = Path(tmp) / f"indexed-{switch}.tsv"
        inspected_functions(src, b"4\n3\n6\n17\n5\n", **isolated,
                            WITCHY_NATIVE_OPT_DISABLE=switch, WITCHY_NATIVE_OPT_REPORT=str(report))
        with report.open() as records:
            sites = {r["instance_key"].split("@")[0]: r["decisions"]
                     for r in csv.DictReader(records, delimiter="\t") if r["pass"] == "unroll"}
        for name in ("scatter", "adjust", "guarded"):
            assert ("fixed-indirect" in sites[name]) == (not switch and name != "guarded"), sites
    # The second and third updates precede the out-of-bounds fourth one.
    src.write_text(src.read_text().replace("[1, 0, 1, 2]", "[1, 0, 1, 3]"))
    failures = []
    for switch in ("fixedloops", ""):
        run(compiler, "build", src, "-o", exe, "--target=native", "--profile=release",
            **isolated, WITCHY_NATIVE_OPT_DISABLE=switch)
        result = subprocess.run([exe, "--output"], capture_output=True, timeout=10)
        assert result.returncode
        failures.append((result.returncode, result.stdout))
    assert failures[0] == failures[1]


def check_bit_runs():
    src = Path(tmp) / "bits.wy"
    cases = [(0, 0, 0), (0, 0, 64), (0, 6, 20), (1, 0, 1), (1, 63, 64),
             (31, 1, 64), (1 << 63, 9, 64), (2**64 - 1, 0, 64), (55, 0, 65),
             (55, 65, 65), (3, 2**64 - 1, 70), (47, 3, 1)]
    expected = []
    lines = []
    for word, start, end in cases:
        for name, target in (("unset", 0), ("present", 1)):
            i = start
            while i < end and word >> i & 1 != target:
                assert i < 64
                i += 1
            lines.append(f"    console.print_int({name}({word}, {start}, {end}))")
            expected.append(str(i))
    src.write_text("""import console

fn unset(bits: U64, at: U64, n: U64) -> U64:
    let mut i = at
    while i < n && bits & (1 << i) != 0:
        i += 1
    return i

fn present(bits: U64, at: U64, n: U64) -> U64:
    let mut p = at
    while n > p && 0 == (bits >> p) & 1:
        p = p + 1
    return p

fn changing(bits: U64) -> U64:
    let mut word = bits
    let mut cursor: U64 = 0
    while cursor < 60 && word & (1 << cursor) != 0:
        cursor += 1
        word = word >> 1
    return cursor

fn main(console: Console<Write>):
    console.print_int(changing(7))
""" + "\n".join(lines) + "\n")
    for disabled in ("scan", ""):
        functions = inspected_functions(src, ("2\n" + "\n".join(expected) + "\n").encode(),
                                        **isolated, WITCHY_NATIVE_OPT_DISABLE=disabled)
        selected = platform.machine() in ("arm64", "aarch64", "x86_64", "AMD64") and not disabled
        for name in ("unset", "present"):
            assert ("ctz " in functions[name]) == selected, functions[name]
        assert "ctz " not in functions["changing"], functions["changing"]
    for word, start in ((2**64 - 1, 63), (0, 64)):
        src.write_text(src.read_text().split("fn main(")[0] +
                       f"fn main(console: Console<Write>):\n    console.print_int(unset({word}, {start}, 65))\n")
        failures = []
        for disabled in ("scan", ""):
            run(compiler, "build", src, "-o", exe, "--target=native",
                "--profile=release", **isolated, WITCHY_NATIVE_OPT_DISABLE=disabled)
            result = subprocess.run([exe, "--output"], capture_output=True, timeout=10)
            assert result.returncode
            failures.append((result.returncode, result.stdout))
        assert failures[0] == failures[1]


def check_shifts():
    source = Path(tmp) / "shifts.wy"
    source.write_text("""import console

fn proved(x: U64, n: U64) -> U64:
    requires n < 64
    ensures true
    proof:
        auto
    return (x << n) ^ (x >> n)

fn ordinary(x: U64, n: U64) -> U64:
    return (x << n) ^ (x >> n)

fn main(console: Console<Write>):
    // Keep these variable so the test isolates proof sites from caller ranges.
    let mut at: U64 = 62
    at += 1
    console.print_int(proved(17, 2))
    console.print_int(proved(1, at))
    console.print_int(ordinary(17, 2))
    console.print_int(ordinary(1, at))
""")
    source.with_suffix(".expected").write_text("64\n9223372036854775808\n" * 2)
    report = Path(tmp) / "shifts.tsv"
    code = body(source, "proved", **isolated, WITCHY_NATIVE_OPT_REPORT=str(report))
    reported = exe.read_bytes()
    with report.open() as stream:
        rows = {row["instance_key"].split("@")[0]: row
                for row in csv.DictReader(stream, delimiter="\t") if row["pass"] == "shifts"}
    for name, status, removed, outcome in (("proved", "applied", "2", "proved"),
                                            ("ordinary", "missing-proof", "0", "missing-proof")):
        row = rows[name]
        assert (row["status"], row["visits"], row["removed"]) == (status, "2", removed), row
        sites = [entry.split("=") for entry in row["decisions"].split("|")]
        assert len({int(site) for site, _ in sites}) == 2, row
        assert [detail for _, detail in sites] == [f"shl64,{outcome}", f"shr64,{outcome}"], row
    assert "ishl" in code and "ushr" in code and "trapnz" not in code, code
    assert "trapnz" in body(source, "ordinary", **isolated)
    assert reported == exe.read_bytes()
    for switch in ("shifts", "compositional"):
        assert "trapnz" in body(source, "proved", **isolated, WITCHY_NATIVE_OPT_DISABLE=switch)
    assert "trapnz" in body(source, "proved", **isolated, WITCHY_NATIVE_CHECKED="1")
    source.write_text(source.read_text().replace("requires n < 64", "requires n <= 64"))
    run(compiler, "build", source, "-o", Path(tmp) / "invalid", "--target=native",
        "--profile=release", reject=b"a shift by as many bits")


def check_local_tables():
    source = Path(tmp) / "local-tables.wy"
    source.write_text("""import console

fn rank(index: U64, values: &[U64; 4]) -> U64:
    let order: [U8; 5] = [2, 0, 3, 1, 3]
    return values[U8.to_u64(order[index])]

fn code(index: U64) -> U64:
    let parts: [U16; 5] = [258, 4660, 0, 65535, 128]
    let extra: [U32; 5] = [3, 0, 1, 65536, 123456789]
    let tags: [U64; 5] = [9, 0, 7, 0, 10000000000]
    return U16.to_u64(parts[index]) + U32.to_u64(extra[index]) + tags[index]

fn lookup(values: &[U64; 4], index: U64) -> U64:
    return values[index]

fn loan(index: U64) -> U64:
    let values: [U64; 4] = [3, 5, 7, 9]
    return values[index] + lookup(&values, index)

fn change(index: U64) -> U64:
    let mut values: [U64; 4] = [0, 1, 2, 3]
    values[index] += 10
    return values[index]

fn mark(out: &Console<Write>) -> U64:
    out.print_int(91)
    return 92

fn observe(index: U64, out: &Console<Write>) -> U64:
    let values: [U64; 4] = [mark(out), 2, 3, 4]
    return values[index]

fn main(out: Console<Write>):
    let payloads: [U64; 4] = [5, 6, 7, 8]
    for i in 0..5:
        out.print_int(rank(i, &payloads))
        out.print_int(code(i))
    out.print_int(loan(2))
    out.print_int(change(3))
    out.print_int(observe(1, &out))
""")
    expected = b"7\n270\n5\n4660\n8\n8\n6\n131071\n8\n10123456917\n14\n13\n91\n2\n"
    fast = inspected_functions(source, expected, **isolated)
    old = inspected_functions(source, expected, **isolated, WITCHY_NATIVE_OPT_DISABLE="aggregates")
    for name in ("rank", "code"):
        assert "explicit_slot" not in fast[name] and "symbol_value" in fast[name], fast[name]
        assert "explicit_slot" in old[name], old[name]
    for name in ("loan", "change", "observe"):
        assert "symbol_value" not in fast[name], fast[name]
    assert fast["rank"].count("trapnz") == 1, fast["rank"]
    # Fail at the original index check before any attempt to use its value.
    source.write_text(source.read_text().replace("rank(i, &payloads)", "rank(i + 5, &payloads)"))
    for options in ({}, {"WITCHY_NATIVE_OPT": "off"}):
        run(compiler, "build", source, "-o", exe, "--target=native", "--profile=release", **options)
        failed = subprocess.run([exe, "--output"], env=env, capture_output=True, timeout=10)
        assert failed.returncode and not failed.stdout, failed


def check_table_bounds():
    source = Path(tmp) / "lookup.wy"
    source.write_text("""import console
import vec

const CODES: &'static [U8] = static(allocator):
    let mut codes: Vec<U8> = Vec.new()
    for i in 0..256:
        if let Err(item) = codes.push_mut(&allocator, U8.truncate((i * 13) % 5)):
            static error "codes"
    return codes.freeze()

const OFFSETS: &'static [U64] = static(allocator):
    let mut offsets: Vec<U64> = Vec.new()
    for i in 0..16:
        if let Err(item) = offsets.push_mut(&allocator, (i + 7) % 5):
            static error "offset"
    return offsets.freeze()

fn read(values: &[U64; 5], x: U64) -> U64:
    let n = CODES[x]
    return values[U8.to_u64(n)]

fn pick(values: &[U64; 5], x: U64) -> U64:
    let n = OFFSETS[x]
    return values[n]

fn classify(x: U64) -> U64:
    let index = OFFSETS[x]
    if index < 5:
        return index
    return 13

fn main(out: Console<Write>):
    let data: [U64; 5] = [10, 20, 30, 40, 50]
    for i in 0..16:
        out.print_int(read(&data, i))
        out.print_int(pick(&data, i))
        out.print_int(classify(i))
""")
    expected = "".join(f"{((i * 13) % 5 + 1) * 10}\n{((i + 7) % 5 + 1) * 10}\n{(i + 7) % 5}\n"
                       for i in range(16)).encode()
    fast = inspected_functions(source, expected, **isolated)
    slow = inspected_functions(source, expected, **isolated, WITCHY_NATIVE_OPT_DISABLE="tablebounds")
    for name in ("read", "pick"):
        # Keep the check on the input. Only the payload index is proven.
        assert fast[name].count("trapnz") == 1 and slow[name].count("trapnz") == 2, (fast, slow)
    assert "icmp ult" not in fast["classify"] and "icmp ult" in slow["classify"], (fast, slow)
    # A single outlier anywhere, even beyond the observed index range,
    # invalidates the bound on this table and leaves the other one alone.
    original = source.read_text()
    source.write_text(original.replace("U8.truncate((i * 13) % 5)", "U8.truncate((i * 13) % 5 + i / 64)"))
    wider = inspected_functions(source, expected, **isolated)
    assert wider["read"].count("trapnz") == 2 and wider["pick"].count("trapnz") == 1, wider
    source.write_text(original.replace("0..16:", "0..17:", 1).replace("(i + 7) % 5", "(i + 7) % 5 + i / 16 * 5"))
    wider = inspected_functions(source, expected, **isolated)
    assert wider["pick"].count("trapnz") == 2 and "icmp ult" in wider["classify"], wider


def check_choice_bounds():
    source = Path(tmp) / "choice-bounds.wy"
    text = """import console

fn end(limit: U64, at: U64, count: U64) -> U64:
    if at > limit:
        return 0
    let left = limit - at
    let take = if left < count:
        left
    else:
        count
    return at + take

fn part(data: &[U8], start: U64, want: U64) -> U64:
    if start > data.len():
        return 91
    let mut n = want
    if data.len() - start < n:
        n = data.len() - start
    let portion = data.part(start, start + n)
    return portion.len()

fn lookup(values: &[U64], key: U64) -> U64:
    let size = values.len()
    if size == 0:
        return 0
    let mask = size - 1
    let index = if (size & mask) == 0:
        key & mask
    else:
        key % size
    return values[index]

fn main(out: Console<Write>):
    let words: [U64; 9] = [1, 2, 3, 4, 5, 6, 7, 8, 9]
    let data: [U8; 8] = [13; 8]
    for i in 0..10:
        for n in 0..11:
            out.print_int(lookup(words.slice().part(0, i), 18446744073709551615 - n))
            out.print_int(part(data.slice(), i, n))
            out.print_int(end(18446744073709551615, 18446744073709551615 - i, n))
"""
    source.write_text(text)
    top = (1 << 64) - 1
    source.with_suffix(".expected").write_text("".join(
        f"{(top-n)%i + 1 if i else 0}\n{min(8-i, n) if i <= 8 else 91}\n{top-i+min(i, n)}\n"
        for i in range(10) for n in range(11)))
    opts = isolated | dict(WITCHY_NATIVE_ARGUMENTS="off")
    for name in ("part", "end", "lookup"):
        normal = body(source, name, **opts)
        assert "trap" not in normal, normal
        assert "trap" in body(source, name, **opts, WITCHY_NATIVE_OPT_DISABLE="choicebounds")
    assert "trap" in body(source, "part", **opts, WITCHY_NATIVE_OPT_BUDGET="1")

    # Taking the larger value can overflow. Recomputing a different
    # distance or selecting a width that exceeds the tail must still fail.
    main = text.split("fn main(")[0] + """fn main(out: Console<Write>):
    let data: [U8; 8] = [13; 8]
    out.print_int({})
"""
    for old, new, call in [
        ("left < count", "left > count", f"end({top}, {top - 1}, 3)"),
        ("n = data.len() - start", "n = data.len() - 1", "part(data.slice(), 6, 7)"),
        ("start < n", "start > n", "part(data.slice(), 6, 7)"),
    ]:
        assert old in main
        source.write_text(main.replace(old, new).format(call))
        run(compiler, "build", source, "-o", exe, "--target=native", "--profile=release", **opts)
        stopped = subprocess.run([exe, "--output"], env=env, timeout=10, capture_output=True)
        assert stopped.returncode != 0 and not stopped.stdout, stopped


def short_return_program():
    # A rare slow path reads the same state as the short return. Both
    # the selected writes and the cold call must occur exactly once.
    source = Path(tmp) / "returns.wy"
    text = """import console

type State:
    limit: U64
    last: U64
    calls: U64

fn mix(x: U64, seed: U64) -> U64:
    let mut h = seed
    for i in 0..x % 3:
        h = (h * 19 + i + 1) % 997
    return h

fn adjust(s: &mut State, x: U64) -> U64:
    if x < s.limit:
        s.last = x
        return x
    s.calls += 1
    let a = mix(x, s.last)
    let b = mix(x + 2, a)
    if a < 19 || a == 123:
        s.last = b
        return b + 99
    if s.calls % 2 == 1:
        s.last = x
        return b
    s.last = a
    return a + b

fn visit(s: &mut State, n: U64) -> U64:
    let mut total: U64 = 0
    for i in 0..n:
        total += adjust(s, i % 256)
    return total

fn main(out: Console<Write>):
    let mut state = State(253, 7, 0)
    out.print_int(visit(&mut state, 2048))
    out.print_int(state.calls)
    out.print_int(state.last)
"""
    source.write_text(text)

    def mix(x, seed):
        for i in range(x % 3):
            seed = (seed * 19 + i + 1) % 997
        return seed

    def expect(tick, limit=253, update=False):
        total, calls, last = 0, 0, 7
        for i in range(2048):
            calls += tick
            x = i % 256
            if x < limit:
                last, answer = x, x
            else:
                calls += 1
                seed = last
                if update:
                    seed += limit
                    limit = 240 + x % 14
                a = mix(x, seed)
                b = mix(x + 2, a)
                if a < 19 or a == 123:
                    last, answer = b, b + 99
                elif calls % 2:
                    last, answer = x, b
                else:
                    last, answer = a, a + b
            total += answer
        source.with_suffix(".expected").write_text(f"{total}\n{calls}\n{last}\n")

    def inspect(**options):
        return reported_body(source, "visit", "specialize", stage="inline", **options)

    return source, text, expect, inspect


def check_short_returns():
    source, text, expect, inspect = short_return_program()
    expect(0)
    parts = {}
    code, decision = inspect(related=parts)
    assert "short-return-resume" in decision and "call " in code and "store" in code, (decision, code)
    first = re.split(r"\nblock\d+[:(]", parts["adjust.resume"], maxsplit=2)[1]
    assert "load." not in first and "brif" not in first and "jump " in first, first
    for opts in (dict(WITCHY_NATIVE_OPT_DISABLE="partial"), dict(WITCHY_NATIVE_OPT_BUDGET="1"),
                 dict(WITCHY_NATIVE_OPT="off")):
        assert "short-return" not in inspect(**opts)[1]
    # This increment is visible on both arms. Re-entering the function
    # on the slow arm after a copied increment would count it twice.
    source.write_text(text.replace("    if x < s.limit:", "    s.calls += 1\n    if x < s.limit:"))
    expect(1)
    assert "short-return" not in inspect()[1]


def check_resumed_guards():
    source, text, expect, inspect = short_return_program()
    # A constant sentinel behind a descriptor equality should not cost
    # the caller a fresh load and test on each ordinary lookup.
    source.write_text(text.replace("if x < s.limit:\n        s.last = x\n        return x",
                                   "if s.limit == 0:\n        return 0"))
    expect(0, limit=0)
    code, decision = inspect()
    assert "guard-cost" in decision and "load." not in code, (decision, code)
    assert "short-return" in inspect(WITCHY_NATIVE_OPT_DISABLE="resume")[1]
    # Keep the original guard value even when the slow path overwrites
    # the tested field before using it. The next call sees the new limit.
    source.write_text(text.replace("    if x < s.limit:", "    let tested = s.limit\n    if x < tested:")
                      .replace("    let a = mix(x, s.last)",
                               "    s.limit = 240 + x % 14\n    let a = mix(x, s.last + tested)"))
    expect(0, update=True)
    expected = source.with_suffix(".expected").read_bytes()
    resume = inspected_functions(source, expected)["adjust.resume"]
    assert "(i64, i64, i64) -> i64" in resume.splitlines()[0], resume
    inspected_functions(source, expected, WITCHY_NATIVE_OPT_DISABLE="resume")


def check_register_results():
    # The caller consumes every field and observes effects on both
    # exits. A fifth word stays indirect even on the ARM64 path.
    source = Path(tmp) / "register-results.wy"
    text = "import console\n"
    calls = ""
    for name, count in (("Duo", 2), ("Trio", 3), ("Quartet", 4)):
        fields = "".join(f"    v{j}: U64\n" for j in range(count))
        values = ", ".join(f"x + {j}" for j in range(count))
        result = " + ".join(f"p.v{j}" for j in range(count))
        text += f"""
type {name}:
{fields}
fn make_{name}(n: U64, seen: &mut U64) -> Result<{name}, U64>:
    let mut x: U64 = 1
    for i in 0..n:
        x += i
    *seen += 1
    if n == 1:
        return Err(x)
    return Ok({name}({values}))
"""
        calls += f"""        match make_{name}(n, &mut seen):
            Ok(p):
                out.print_int({result})
            Err(code):
                out.print_int(code)
"""
    source.write_text(text + """
fn main(out: Console<Write>):
    let mut seen: U64 = 0
    for n in 0..3:
""" + calls + "    out.print_int(seen)\n")
    expected = b"3\n6\n10\n1\n1\n1\n5\n9\n14\n9\n"
    source.with_suffix(".expected").write_bytes(expected)
    for options in ({}, dict(WITCHY_NATIVE_OPT_DISABLE="widereturns"),
                    dict(WITCHY_NATIVE_CHECKED="1"), dict(WITCHY_NATIVE_OPT="off"),
                    dict(WITCHY_NATIVE_ARGUMENTS="off")):
        functions = inspected_functions(source, expected, **options)
        for name, words in (("Duo", 3), ("Trio", 4), ("Quartet", 5)):
            sig = functions["make_" + name].splitlines()[0]
            if arm_counts and not options and words < 5:
                assert " -> " + ", ".join(["i64"] * words) + " " in sig, sig
            else:
                assert " -> " not in sig, (options, sig)
    if arm_counts:
        reported_body(source, "make_Trio", "calls", "signature", decision="return=registers(4)")


def check_shift_counts():
    source = Path(tmp) / "digits.wy"
    source.write_text("""import console

fn length(value: U64, prefix: U64) -> U64:
    let mut word = value
    let mut count = prefix
    while word != 0:
        word = word >> 1
        count += 1
    return count + word

fn groups(x: U64) -> U64:
    let mut rest = x
    let mut n: U64 = 0
    while rest > 0:
        n = 1 + n
        rest = rest >> 7
    return n

fn high_bytes(x: U64) -> U64:
    let mut rest = x
    let mut n: U64 = 0
    while rest != 0:
        rest = rest << 8
        n += 1
    return n

fn trace(x: U64, seen: &mut U64) -> U64:
    let mut word = x
    let mut n: U64 = 0
    while word != 0:
        *seen += word
        word = word >> 1
        n += 1
    return n

fn main(input: Console<Read>, out: Console<Write>):
    let first = input.next_byte()
    out.print_int(length(first, 18446744073709551612))
    let mut seen: U64 = 0
    out.print_int(trace(first, &mut seen))
    out.print_int(seen)
    let words: [U64; 9] = [0, 1, 2, 127, 128, 256, 32768,
        9223372036854775808, 18446744073709551615]
    for x in words.slice():
        out.print_int(length(*x, 0))
        out.print_int(groups(*x))
        out.print_int(high_bytes(*x))
""")
    path = Path(tmp).resolve() / "first"
    flag = "--input=" + str(path)
    expected = [2**64 - 1, 3, 11]
    for x in (0, 1, 2, 127, 128, 256, 32768, 1 << 63, 2**64 - 1):
        bits = x.bit_length()
        high = x.to_bytes(8, "big").rstrip(b"\0")
        expected.extend([bits, (bits + 6) // 7, len(high)])
    output = "".join(f"{x}\n" for x in expected).encode()
    failures = []
    for opts in ({}, dict(WITCHY_NATIVE_OPT_DISABLE="wordloops"),
                 dict(WITCHY_NATIVE_OPT_BUDGET="1"), dict(WITCHY_NATIVE_OPT="off")):
        path.write_bytes(b"\x07")
        bodies = inspected_functions(source, output, flag, WITCHY_NATIVE_INLINING="off",
                                     WITCHY_NATIVE_ARGUMENTS="off", **opts)
        for name, op in (("length", "clz"), ("groups", "clz"), ("high_bytes", "ctz")):
            assert (f"= {op}.i64 " in bodies[name]) == (not opts), bodies[name]
        assert "= clz" not in bodies["trace"], bodies["trace"]
        # Overflow on a later increment must still precede the first print.
        path.write_bytes(b"\x08")
        failed = subprocess.run([exe, flag, "--output"], capture_output=True, timeout=10)
        assert failed.returncode and not failed.stdout, failed
        failures.append(failed.returncode)
    assert len(set(failures)) == 1, failures


def check_increments():
    source = Path(tmp) / "increments.wy"
    source.write_text("""import console

fn append_bit(word: U64, n: U64) -> U64:
    let mut value = word * 2
    if n == 1:
        value += 1
    return value

fn add_one(count: U64, n: U64) -> U64:
    let mut current = count
    if n == 3:
        current = 1 + current
    return current

fn decide(seen: &mut U64, n: U64) -> Bool:
    *seen += 1
    return n < 3

fn main(input: Console<Read>, out: Console<Write>):
    let n = input.next_byte()
    let top: U64 = 18446744073709551615
    let word = if n == 2: top / 2 + 1 else: top / 2
    let a = append_bit(word, n)
    let b = add_one(top, n)
    let mut visits: U64 = 0
    let mut count: U64 = 0
    if decide(&mut visits, n):
        count += 1
    out.print_int(a)
    out.print_int(b)
    out.print_int(visits)
    out.print_int(count)
""")
    path = Path(tmp).resolve() / "byte"
    flag = "--input=" + str(path)
    errors = []
    for options in ({}, dict(WITCHY_NATIVE_OPT_DISABLE="increments"),
                    dict(WITCHY_NATIVE_OPT="off"), dict(WITCHY_NATIVE_CHECKED="1")):
        path.write_bytes(b"\x01")
        top = b"18446744073709551615\n"
        code = inspected_functions(source, top * 2 + b"1\n1\n", flag, **options)
        if not options:
            assert "brif " not in code["append_bit"] and "brif " not in code["add_one"], code
            assert code["append_bit"].count("trapnz ") == 1, code["append_bit"]
        else:
            assert "brif " in code["add_one"], code["add_one"]
        path.write_bytes(b"\x04")
        assert run(exe, flag, "--output").stdout == b"18446744073709551614\n" + top + b"1\n0\n"
        for c in (2, 3):
            path.write_bytes(bytes([c]))
            failed = subprocess.run([exe, flag, "--output"], capture_output=True, timeout=10)
            assert failed.returncode and not failed.stdout, failed
            errors.append(failed.returncode)
    assert len(set(errors)) == 1, errors


def check_pointer_locals():
    # Keep only the non-addressed pointer value in a register. Exercise
    # both an offset borrow and two simultaneous claims on the same pool.
    for folder, example, names in (
        ("thin-links", "raw-offset", ("Row.read", "Row.write")),
        ("tokens", "pool-claim", ("go",)),
    ):
        path = fixtures / folder / (example + ".wy")
        expected = path.with_suffix(".expected").read_bytes()
        for disabled in ("", "temporaries"):
            code = inspected_functions(path, expected, "--allocator",
                                       WITCHY_NATIVE_OPT_DISABLE=disabled)
            for name in names:
                assert ("explicit_slot" in code[name]) == bool(disabled), code[name]


def check_cell_pairs():
    # The last word must be fully covered. A narrow tag may leave
    # padding even when the total stride is two words.
    source = Path(tmp) / "cells.wy"
    for ty in ("U64", "U8"):
        show = "v.code" if ty == "U64" else "U8.to_u64(v.code)"
        item_code = "window.code" if ty == "U64" else "U8.to_u64(window.code)"
        source.write_text(f"""import arena
import console
import vec

type Item derive(Discard):
    index: U64
    code: {ty}

type Window:
    left: U64
    right: U64
    index: U64
    code: {ty}

fn append(heap: &Allocator, windows: &mut Vec<Window>):
    windows.clear_mut()
    for i in 0..20:
        if let Err(_) = windows.push_mut(heap, Window(i, i + 1, i + 2, 9)):
            unreachable

type Frame:
    a: U64
    b: U64
    c: U64
    d: U64
    e: U64
    f: U64
    g: U64
    h: U64

fn fill(frames: &mut Vec<Frame>, n: U64):
    frames.clear_mut()
    for i in 0..n:
        if let Err(_) = frames.push_spare_mut(Frame(i, i+1, i+2, i+3, i+4, i+5, i+6, i+7)):
            unreachable

fn main(out: Console<Write>, heap: Allocator):
    let arena: Arena<Item> = Arena.new()
    let Ok(v) = arena.alloc(&heap, Item(7654321, 123)) else Err(back):
        arena.discard()
        return
    out.print_int(v.index)
    out.print_int({show})
    arena.discard()
    let mut windows: Vec<Window> = Vec.new()
    append(&heap, &mut windows)
    append(&heap, &mut windows)
    let mut total: U64 = 0
    for window in windows.as_slice():
        total += window.left + window.right + window.index + {item_code}
    out.print_int(total)
    windows.close()
    let Ok(empty): Vec<Frame> = Vec.with_capacity(&heap, 17) else Err(code):
        unreachable
    let mut frames = empty
    fill(&mut frames, 17)
    for frame in frames.as_slice():
        total += frame.a + frame.b + frame.c + frame.d + frame.e + frame.f + frame.g + frame.h
    fill(&mut frames, 0)
    out.print_int(total)
    out.print_int(frames.len())
    frames.close()
""")
        for j, opts in enumerate(({}, dict(WITCHY_NATIVE_OPT_DISABLE="pairs,laneleaves"),
                                  dict(WITCHY_NATIVE_CHECKED="1"))):
            report = Path(tmp) / f"{ty}-{j}.tsv"
            bodies = inspected_functions(source, b"7654321\n123\n810\n2374\n0\n", "--allocator",
                                         WITCHY_NATIVE_OPT_REPORT=str(report), **opts)
            paired = arm_counts and sys.byteorder == "little" and ty == "U64" and not opts
            assert ("= iconcat" in bodies["Arena.alloc"]) == paired, (ty, j, paired, bodies["Arena.alloc"])
            with report.open() as stream:
                entries = list(csv.DictReader(stream, delimiter="\t"))
            for function, count in (("Arena.alloc", 1), ("Vec.push_spare_mut", 2)):
                sites = [r["decisions"] for r in entries
                         if r["pass"] == "pairs" and r["instance_key"].startswith(function + "@")]
                assert sites and any(f"initialized={count}" in s for s in sites) == paired, (ty, j, function, sites)
            if paired:
                assert bodies["append"].count("iconcat") == 2, bodies["append"]
                row, = (r for r in entries if r["instance_key"].startswith("append@") and r["pass"] == "specialize")
                assert "short-return-resume" in row["decisions"], row
                # The first call grows the vector several times. The second
                # clears it and uses only the existing spare capacity.
                state, = (r for r in entries if r["instance_key"].startswith("append@") and r["pass"] == "statewords")
                assert "fields=3 refreshes=3 deferred=1" in state["decisions"], state
                # Pricing the transient vector adapters makes the leaf small
                # enough. Its inlined capacity test and length update then
                # become visible to field forwarding and loop simplification.
                fill = [r for r in entries if r["instance_key"].startswith("fill@")]
                assert any("forwarded-lanes" in r["decisions"] for r in fill), fill
                assert "call " not in bodies["fill"], bodies["fill"]
                assert any(r["pass"] == "statewords" and "fields=3 refreshes=0 deferred=1" in r["decisions"] for r in fill), fill
                assert any(r["stage"] == "post-state" and "=recurrence(" in r["decisions"] for r in fill), fill


def check_token_reads():
    # An initialized-cell proof is local to its take. A discard that
    # observes its payload or releases an allocation must still run.
    def drain(name, **options):
        path = fixtures / "arena" / (name + ".wy")
        return body(path, "drain", "--allocator", **options)

    simple = "first-live-across-growth"
    empty = drain(simple)
    assert "load" not in empty and "brif" not in empty, empty
    for options in (dict(WITCHY_NATIVE_OPT_DISABLE="unread"), dict(WITCHY_NATIVE_CHECKED="1")):
        ir = drain(simple, **options)
        assert "brif" in ir and "load" in ir and "notrap" not in ir, ir
    for fixture in ("teardown-reverse", "teardown-sizes"):
        ir = drain(fixture)
        assert "brif" in ir and "load" in ir and "call " in ir, ir


def check_owned_cleanup():
    src = fixtures / "slots" / "consume.wy"
    report = Path(tmp) / "cleanup.tsv"
    expected = src.with_suffix(".expected").read_bytes()
    parts = inspected_functions(src, expected, "--allocator", WITCHY_NATIVE_OPT_REPORT=str(report))
    with report.open() as stream:
        rows = list(csv.DictReader(stream, delimiter="\t"))
    # Only the traversal with silent element cleanup can disappear.
    drains = [r for r in rows if r["pass"] == "traversals" and r["instance_key"].startswith("Slots.discard@")]
    assert len(drains) == 2 and sum(r["status"] == "applied" for r in drains) == 1, drains
    # Moving the owned field into the destructor needs no physical copy.
    handoff = parts["consume"]
    assert handoff.count("call ") == 1 and "stack_addr" not in handoff, handoff
    # A narrow first field leaves padding before four complete words.
    if arm_counts and sys.byteorder == "little":
        assert any(r["pass"] == "pairs" and r["instance_key"].startswith("Vec.push_spare_mut@")
                   and "initialized=2" in r["decisions"] for r in rows)

    def delayed(code):
        # One tag read precedes the conditional. The three data reads share
        # a successor block, so an absent interval never reads those words.
        blocks = dict(re.findall(r"\n(block\d+)[^\n]*\n((?:    [^\n]*\n)+)", code))
        for test in blocks.values():
            edge = re.search(r"(v\d+) = icmp(?:\.i64)? eq (v\d+), \w+[^\n]*\n"
                             r"    brif \1, (block\d+), (block\d+)", test)
            if not edge:
                continue
            for dest in edge.groups()[2:]:
                reads = re.findall(r"load\.i64 [^\n]*? (v\d+)\+(\d+)", blocks[dest])
                if len(reads) == 3 and len({base for base, _ in reads}) == 1:
                    base = reads[0][0]
                    tag = re.search(rf"    {edge[2]} = load\.i64 [^\n]* {base}\+8\n", code)
                    if {k for _, k in reads} == {"16", "24", "32"} and tag:
                        return True
        return False

    assert delayed(parts["total"]), parts["total"]
    # A caller that traps on failure needs just the tag. The failed
    # release that hands the collection back must still return it.
    finish = parts["SlotDrain.finish"]
    assert " -> i64 " in finish.splitlines()[0] and finish.count("call ") == 2, finish
    assert " -> " not in parts["Slots.try_release"].splitlines()[0]
    baseline = Path(tmp) / "cleanup-disabled.tsv"
    before = inspected_functions(src, expected, "--allocator", WITCHY_NATIVE_OPT_REPORT=str(baseline),
                                 WITCHY_NATIVE_OPT_DISABLE="traversals,payloads,traptags,widepairs")
    with baseline.open() as stream:
        assert not any(r["pass"] == "pairs" and r["instance_key"].startswith("Vec.push_spare_mut@")
                       and "initialized=" in r["decisions"] for r in csv.DictReader(stream, delimiter="\t"))
    assert not delayed(before["total"]), before["total"]
    assert " -> " not in before["SlotDrain.finish"].splitlines()[0]
    inspected_functions(src, expected, "--allocator", WITCHY_NATIVE_CHECKED="1")


def check_guarded_results():
    # A direct guard through a shared cell followed by an effectful
    # fallback. Both the cold failure and the next successful retry
    # are observable. The two private return slots have disjoint uses.
    source = Path(tmp) / "guarded-results.wy"
    text = """import console
import interior

type Buffer:
    next: Cell<U64>
    limit: Cell<U64>
    grows: Cell<U64>

type Pair:
    x: U64
    y: U64

fn reserve(s: &Buffer) -> U64:
    if s.next.get() != s.limit.get():
        return 1
    s.grows.set(s.grows.get() + 1)
    if s.grows.get() == 4:
        return 0
    if s.limit.get() > 1000:
        return 0
    let mut n = s.limit.get()
    for i in 0..3:
        n += i + s.grows.get()
    s.limit.set(n)
    return 1

fn append(s: &Buffer, p: Pair) -> Result<U64, Pair>:
    if reserve(s) == 0:
        return Err(p)
    let at = s.next.get()
    s.next.set(at + 1)
    return Ok(at + p.x + p.y)

fn use_both(s: &Buffer, n: U64) -> U64:
    let mut result: U64 = 0
    for i in 0..n:
        match append(s, Pair(i, 3)):
            Ok(x):
                result += x
            Err(p):
                result += p.x
        match append(s, Pair(7, i)):
            Ok(x):
                result += x
            Err(p):
                result += p.y
    return result

fn main(out: Console<Write>):
    let s = Buffer(Cell.new(0), Cell.new(0), Cell.new(0))
    out.print_int(use_both(&s, 20))
    out.print_int(s.next.get())
    out.print_int(s.grows.get())
"""
    source.write_text(text)
    source.with_suffix(".expected").write_text("1314\n39\n5\n")

    def inspect(**opts):
        return reported_body(source, "use_both", "specialize", stage="inline", **opts)

    code, decision = inspect()
    assert decision.count("short-return") == 2, decision
    assert decision.count("result-slot-wrapper") == 2, decision
    assert code.count("call ") == 2 and "stack_addr" not in code, code
    assert "short-return" not in inspect(WITCHY_NATIVE_OPT_DISABLE="partial")[1]
    assert "stack_addr" in inspect(WITCHY_NATIVE_OPT_DISABLE="captures")[0]
    for opts in (dict(WITCHY_NATIVE_OPT="off"), dict(WITCHY_NATIVE_CHECKED="1")):
        body(source, "use_both", **opts)

    # The cached cursor can be used only on the fast arm. A successful
    # refill resets it. The new load must follow the failure check.
    reset = text.replace("    s.limit.set(n)", "    s.next.set(0)\n    s.limit.set(n)")
    source.write_text(reset)
    source.with_suffix(".expected").write_text("871\n19\n3\n")
    def reloads(ir):
        return re.findall(r"(v\d+) = load\.i64 [^\n]+\n\s+jump block\d+\(\1\)", ir)

    after, _ = reported_body(source, "use_both", "regions", "reloads", decision="guarded-reload")
    before = body(source, "use_both", WITCHY_NATIVE_OPT_DISABLE="pre")
    assert len(reloads(after)) == 2 and not reloads(before), (after, before)

    # Discovering the guard independently, before its wrapper, must
    # expose the same fast paths and leave the shared writes in order.
    source.write_text(text.replace("    out.print_int(use_both",
                                   "    out.print_int(reserve(&s))\n    out.print_int(use_both"))
    source.with_suffix(".expected").write_text("1\n1314\n39\n5\n")
    code, decision = inspect()
    assert decision.count("short-return") == 2 and "stack_addr" not in code, (decision, code)


def check_resolved_wrappers():
    # The method vanishes in this generic wrapper. Charge the remaining
    # checked arithmetic and both return arms when exposing it to a loop.
    source = Path(tmp) / "score.wy"
    source.write_text("""import console

trait Score:
    fn value(self: Self) -> U64

impl Score for U64:
    fn value(self: U64) -> U64:
        return self & 255

fn weight<T: Score>(value: T, n: U64) -> U64:
    let base = value.value()
    let scale = n + 7
    let shifted = (base ^ n) + 11
    if shifted > 33:
        return (shifted + scale) ^ 1
    return shifted * scale

fn sum(n: U64) -> U64:
    let mut result: U64 = 0
    for i in 0..n:
        result += weight(i, n)
    return result

fn gather(v: U64, n: U64) -> Result<U64, U64>:
    let mut total = n
    for i in 0..v:
        if i % 5 == 3:
            total += i * 9
        else if i % 3 == 2:
            total += i * 4
        else:
            total += 1
    if total % 7 == 2:
        return Err(total)
    return Ok(total)

fn classify<T: Score>(v: T, n: U64) -> Result<U64, U64>:
    let index = v.value() % 17 + 1
    if index > n:
        return Err(index + 5)
    if index % 3 != 1:
        let price = index * 3 + n
        if price < 300:
            return Ok(price + 7)
    return gather(index, n)

fn scan(n: U64) -> U64:
    let mut total: U64 = 0
    for i in 0..n + 2:
        match classify(i, n):
            Ok(value):
                total += value
            Err(code):
                total += 2 * code
    return total

fn main(out: Console<Write>):
    out.print_int(sum(0))
    out.print_int(sum(8))
    out.print_int(sum(129))
    out.print_int(scan(0))
    out.print_int(scan(8))
    out.print_int(scan(129))
""")
    def weight(i, n):
        v = ((i & 255) ^ n) + 11
        return (v + n + 7) ^ 1 if v > 33 else v * (n + 7)

    # An immediate tag test exposes the two direct exits of classify.
    # The remaining call must execute on its original path, including
    # both outcomes of the more expensive fallback.
    def item(i, n):
        index = i % 17 + 1
        if index > n:
            return 2 * (index + 5)
        price = index * 3 + n
        if index % 3 != 1 and price < 300:
            return price + 7
        total = n + sum(j * 9 if j % 5 == 3 else j * 4 if j % 3 == 2 else 1 for j in range(index))
        return 2 * total if total % 7 == 2 else total

    sizes = (0, 8, 129)
    expected = "".join(f"{sum(weight(i, n) for i in range(n))}\n" for n in sizes)
    expected += "".join(f"{sum(item(i, n) for i in range(n + 2))}\n" for n in sizes)
    source.with_suffix(".expected").write_text(expected)
    results = reported_functions(source, ("sum", "scan"), "specialize", "inline")
    code, decisions = results["sum"]
    assert "resolved-leaf" in decisions and "call " not in code, (decisions, code)
    assert "trapnz" in code and "brif" in code, code
    code, decisions = results["scan"]
    assert "tested-return" in decisions and code.count("call ") == 1, (decisions, code)
    assert "umulhi" in code and "trapnz" in code, code
    for options in (dict(WITCHY_NATIVE_OPT_DISABLE="leafwrappers"), dict(WITCHY_NATIVE_OPT_BUDGET="1"),
                    dict(WITCHY_NATIVE_OPT="off"), dict(WITCHY_NATIVE_CHECKED="1")):
        codes = inspected_functions(source, expected.encode(), **options)
        assert "call " in codes["sum"] and "umulhi" not in codes["scan"], codes
    for switch in ("tagcalls", "partial"):
        codes = inspected_functions(source, expected.encode(), WITCHY_NATIVE_OPT_DISABLE=switch)
        assert "call " not in codes["sum"] and "umulhi" not in codes["scan"], codes


def check_tag_wrappers():
    # Two independent error tags, a successful payload, and out-of-range
    # indices. The consumer should execute the leaf without either call.
    source = Path(tmp) / "tagged.wy"
    text = """import console

fn fetch(data: &[U8], i: U64) -> Result<U64, U64>:
    if i >= data.len():
        return Err(9)
    return Ok(U8.to_u64(data[i]))

fn decode(data: &[U8], i: U64) -> Result<U64, U64>:
    let v = fetch(data, i)?
    if v == 0:
        return Err(5)
    return Ok(v + 2)

fn visit(data: &[U8], n: U64) -> U64:
    let mut acc: U64 = 0
    for i in 0..n:
        match decode(data, i):
            Ok(v):
                acc += v
            Err(e):
                acc += 100 + e
    return acc

fn main(out: Console<Write>):
    let mut data: [U8; 8] = [13; 8]
    data[2] = 0
    for n in 0..11:
        out.print_int(visit(data.slice(), n))
"""
    source.write_text(text)
    totals = [sum(109 if i >= 8 else 105 if i == 2 else 15 for i in range(n)) for n in range(11)]
    source.with_suffix(".expected").write_text("".join(f"{n}\n" for n in totals))
    code, decision = reported_body(source, "visit", "specialize", stage="inline")
    assert "tag-wrapper" in decision and "call " not in code, (decision, code)
    for options in (dict(WITCHY_NATIVE_OPT_DISABLE="tagcalls"), dict(WITCHY_NATIVE_OPT_BUDGET="1"),
                    dict(WITCHY_NATIVE_INLINING="off")):
        assert "call " in body(source, "visit", **options)

    # A second call site defeats the one-leaf expansion bound.
    source.write_text(text.replace("return Ok(v + 2)", "return Ok(fetch(data, i)? + 2)"))
    assert "call " in body(source, "visit")

    # The second caller is discovered after the wrapper. Both consumers
    # should have the same opportunity, independent of source order.
    again = """fn read_one(data: &[U8], i: U64) -> U64:
    match decode(data, i):
        Ok(v):
            return v
        Err(e):
            return 100 + e

"""
    source.write_text(text.replace("fn main(", again + "fn main(")
                      + "        out.print_int(read_one(data.slice(), n))\n")
    source.with_suffix(".expected").write_text("".join(
        f"{total}\n{109 if n >= 8 else 105 if n == 2 else 15}\n" for n, total in enumerate(totals)))
    code, decision = reported_body(source, "read_one", "specialize", stage="inline")
    assert "tag-wrapper" in decision and "call " not in code, (decision, code)

    # A wider payload uses a caller-owned return area. One consumer
    # needs both fields, the other only the first. Retain both errors.
    wide = text.replace("fn main(", again + "fn main(") + "        out.print_int(read_one(data.slice(), n))\n"
    wide = wide.replace("fn decode", "type Reading:\n    value: U64\n    span: U64\n\nfn decode")
    wide = wide.replace("fn decode(data: &[U8], i: U64) -> Result<U64, U64>:",
                        "fn decode(data: &[U8], i: U64) -> Result<Reading, U64>:")
    wide = wide.replace("return Ok(v + 2)", "return Ok(Reading(v + 2, i))")
    wide = wide.replace("acc += v\n", "acc += v.value + v.span\n").replace("return v\n", "return v.value\n")
    source.write_text(wide)
    result = "".join(f"{total + sum(i for i in range(min(n, 8)) if i != 2)}\n"
                     f"{109 if n >= 8 else 105 if n == 2 else 15}\n" for n, total in enumerate(totals))
    source.with_suffix(".expected").write_text(result)
    results = reported_functions(source, ("visit", "read_one"), "specialize", "inline")
    for code, decision in results.values():
        assert "result-slot-wrapper" in decision, decision
        assert "call " not in code and "explicit_slot" not in code, code
    for options in (dict(WITCHY_NATIVE_OPT_DISABLE="tagcalls"), dict(WITCHY_NATIVE_OPT_BUDGET="1")):
        assert "call " in body(source, "visit", **options)
    source.write_text(wide.replace("Reading(v + 2, i)", "Reading(fetch(data, i)? + 2, i)"))
    assert "call " in body(source, "visit")

    # The wrapper is shared by an early and a late caller. Both arms
    # return a leaf's result and the whole wrapper fits the normal limit.
    branches = """    if i == 0:
        return fetch(data, 2)
    return fetch(data, i)

"""
    fork = text[:text.index("    let v = fetch")] + branches + text[text.index("fn visit"):]
    source.write_text(fork.replace("fn main(", again + "fn main(")
                      + "        out.print_int(read_one(data.slice(), n))\n")
    scores = [109 if i >= 8 else 0 if i in (0, 2) else 13 for i in range(11)]
    source.with_suffix(".expected").write_text("".join(
        f"{sum(scores[:i])}\n{v}\n" for i, v in enumerate(scores)))
    assert "call " not in body(source, "read_one")
    # Both schedules can make a small shared wrapper available. Exercise
    # each independently and keep the unscheduled counterexample.
    for disabled in ("tagcalls", "calleeorder"):
        assert "call " not in body(source, "read_one", WITCHY_NATIVE_OPT_DISABLE=disabled)
    assert "call " in body(source, "read_one", WITCHY_NATIVE_OPT_DISABLE="tagcalls,calleeorder")


def check_single_bit_divisors():
    # All incoming seeds and every back edge have to preserve the bit
    # bound. The "mixed" loop has one arm that invalidates it.
    source = """import console

fn suffix(x: U64, n: U64) -> U64:
    let mut window: U64 = 1
    for i in 0..n:
        window = window * 4
    return x % window

fn pages(x: U64, n: U64, wide: Bool) -> U64:
    let mut factor: U64 = 2
    if wide:
        factor = 8
    for i in 0..n:
        factor += factor
    return x / factor

fn mixed(x: U64, n: U64) -> U64:
    let mut step: U64 = 1
    for i in 0..n:
        if i == 3:
            step = 3
        else:
            step = step * 4
    return x % step

fn wrapped(x: U64, n: U64) -> U64:
    let mut factor: U64 = 1
    for i in 0..n:
        factor = U64.wrapping_mul(factor, 2)
    return x / factor

fn main(out: Console<Write>):
    for n in 0..32:
        for x in 0..8:
            let v = 18446744073709551615 - U64.wrapping_mul(x, 127345679)
            out.print_int(suffix(v, n))
            out.print_int(pages(v, n, x == 6))
            out.print_int(mixed(v, n))
            out.print_int(wrapped(v, n * 2 + 1))
"""
    expected = []
    for n in range(32):
        for x in range(8):
            value = 2**64 - 1 - x * 127345679
            mixed = 4**n if n < 4 else 3 * 4**(n - 4)
            expected.extend([value % 4**n, value // ((8 if x == 6 else 2) << n),
                             value % mixed, value >> (2 * n + 1)])

    def selected(rows):
        return {r["instance_key"].split("@")[0]: r["decisions"].count("single-bit-divisor")
                for r in rows if "single-bit-divisor" in r["decisions"]}

    isolated = dict(WITCHY_NATIVE_ARGUMENTS="off", WITCHY_NATIVE_INLINING="off")
    for disabled in ("", "bitfacts", "quotient"):
        _, rows = byte_program(source, streams="input=absent,output=local",
                               WITCHY_NATIVE_OPT_DISABLE=disabled, **isolated)
        assert selected(rows) == ({} if disabled else {"pages": 1, "suffix": 1, "wrapped": 1}), selected(rows)
        assert list(map(int, run(exe, "--output").stdout.splitlines())) == expected

    # A wrapped product may be zero. Both division and remainder must
    # still trap, and a checked product must keep its own overflow check.
    failing = """import console

fn shift(n: U64, x: U64, rem: Bool) -> U64:
    let mut d: U64 = 1
    for i in 0..n:
        d = U64.wrapping_mul(d, 2)
    if rem:
        return x % d
    return x / d

fn guarded(n: U64, x: U64) -> U64:
    let mut d: U64 = 1
    for i in 0..n:
        d = d * 4
    return x % d

fn main(out: Console<Write>, input: Console<Read>):
    let mode = input.next_byte()
    if mode == 0:
        out.print_int(shift(63, 18446744073709551615, false))
        out.print_int(guarded(31, 33))
    else if mode == 1:
        out.print_int(shift(64, 4, false))
    else if mode == 2:
        out.print_int(shift(65, 17, true))
    else:
        out.print_int(guarded(32, 90))
"""
    outcomes = []
    for disabled in ("", "quotient"):
        _, rows = byte_program(failing, streams="input=local,output=local",
                               WITCHY_NATIVE_OPT_DISABLE=disabled, **isolated)
        assert selected(rows) == ({} if disabled else {"shift": 2, "guarded": 1}), selected(rows)
        proved = {r["instance_key"].split("@")[0] for r in rows if "nonzero-divisor" in r["decisions"]}
        assert proved == (set() if disabled else {"guarded"}), proved
        outcomes.append(checked_failures(b"1\n33\n"))
    assert outcomes[0] == outcomes[1]


def check_divisor():
    divisor = Path(tmp) / "divisor.wy"
    divisor.write_text("""import console

fn normalize(d: U64) -> U64:
    requires d > 0
    ensures true
    proof:
        auto
    return d / d + d % d

fn unchecked(d: U64) -> U64:
    return d / d + d % d

fn main(console: Console<Write>):
    console.print_int(normalize(7))
    console.print_int(normalize(13))
    console.print_int(unchecked(7))
    console.print_int(unchecked(13))
""")
    divisor.with_suffix(".expected").write_bytes(b"1\n" * 4)
    proved = body(divisor, "normalize", WITCHY_NATIVE_INLINING="off")
    unproved = body(divisor, "unchecked", WITCHY_NATIVE_INLINING="off",
                    WITCHY_NATIVE_OPT_DISABLE="quotient")
    fallback = body(divisor, "normalize", WITCHY_NATIVE_INLINING="off",
                    WITCHY_NATIVE_OPT_DISABLE="divisors,quotient")
    for opcode in ("udiv", "urem"):
        assert opcode not in proved and opcode in fallback and opcode in unproved
    # With quotient reuse the unproved path must still trap on a zero divisor.
    checked_divide = body(divisor, "unchecked", WITCHY_NATIVE_INLINING="off")
    assert "udiv" in checked_divide
    quotient = Path(tmp) / "quotient.wy"
    quotient.write_text("""import console

fn low_first(x: U64, y: U64) -> U64:
    return x % y + x / y

fn high_first(x: U64, y: U64) -> U64:
    return x / y + x % y

fn main(console: Console<Write>):
    console.print_int(low_first(21, 8))
    console.print_int(low_first(99, 7))
    console.print_int(high_first(21, 8))
    console.print_int(high_first(99, 7))
""")
    quotient.with_suffix(".expected").write_bytes(b"7\n15\n" * 2)
    for name in ("low_first", "high_first"):
        shared, sites = reported_body(quotient, name, "quotient", **isolated)
        separate = body(quotient, name, WITCHY_NATIVE_INLINING="off",
                        WITCHY_NATIVE_OPT_DISABLE="quotient")
        assert "udiv" in separate and "urem" in separate
        if platform.machine() in ("aarch64", "arm64", "x86_64", "AMD64"):
            first = re.search(r"block\d+/(inst\d+):u(?:div|rem)=remember", sites)
            assert first and f"=pair({first[1]})" in sites, sites
            assert shared.count("udiv") == 1 and "urem" not in shared and "isub" in shared, shared
        else:
            assert shared == separate
    # An inlined remainder supplies a strict bound only for its
    # own divisor. Independent pairs can overlap in either order.
    nested = Path(tmp) / "residues.wy"
    nested.write_text("""import console

fn residue(x: U64, d: U64) -> U64:
    return x % d

fn normalize(x: U64, d: U64) -> U64:
    let r = residue(x, d)
    return r / d + r % d

fn interleave(x: U64, d: U64, y: U64) -> U64:
    let low = x % d
    let high = y / d
    return low + high + x / d + y % d

fn mixed(x: U64, d: U64, e: U64) -> U64:
    let r = x % d
    return r / e + r % e

fn main(console: Console<Write>):
    for i in 1..33:
        console.print_int(normalize(91, i))
        console.print_int(interleave(i, 7 + i % 3, 65 - i))
        console.print_int(mixed(91, i, 3 + i % 2))
""")
    expected = []
    for i in range(1, 33):
        d = 7 + i % 3
        expected.extend([91 % i, sum(divmod(i, d)) + sum(divmod(65 - i, d)),
                         sum(divmod(91 % i, 3 + i % 2))])
    nested.with_suffix(".expected").write_bytes("".join(f"{n}\n" for n in expected).encode())
    if platform.machine() in ("aarch64", "arm64", "x86_64", "AMD64"):
        code = body(nested, "normalize")
        assert code.count("urem") == 1 and "udiv" not in code, code
        # Either the edge fact or a merged producer exposes the bound.
        for switch in ("linear", "joined"):
            assert "udiv" not in body(nested, "normalize", WITCHY_NATIVE_OPT_DISABLE=switch)
        assert "udiv" in body(nested, "normalize", WITCHY_NATIVE_OPT_DISABLE="linear,joined")
        assert "udiv" in body(nested, "mixed")
        pairs = body(nested, "interleave")
        assert pairs.count("udiv") == 2 and "urem" not in pairs, pairs
        separate = body(nested, "interleave", WITCHY_NATIVE_OPT_DISABLE="quotient")
        assert separate.count("udiv") == separate.count("urem") == 2, separate

        # Neither operand alone identifies the divisor at this join.
        joined = Path(tmp) / "joined-residues.wy"
        source = """import console

fn residue(x: U64, d: U64) -> U64:
    return x % d

fn choose(x: U64, d: U64, y: U64, e: U64, pick: Bool) -> U64:
    let mut divisor = d
    let mut r = residue(x, d)
    if pick:
        divisor = e
        r = residue(y, e)
    return r / divisor + r % divisor

fn main(console: Console<Write>):
    for i in 1..33:
        console.print_int(choose(91, i, 64 - i, i + 1, i > 7))
"""
        for mismatch in (False, True):
            joined.write_text(source.replace("divisor = e", "divisor = e - 1") if mismatch else source)
            expected = []
            for i in range(1, 33):
                r = (64 - i) % (i + 1) if i > 7 else 91 % i
                selected = i if mismatch or i <= 7 else i + 1
                expected.append(sum(divmod(r, selected)))
            joined.with_suffix(".expected").write_text("".join(f"{n}\n" for n in expected))
            if mismatch:
                assert "udiv" in body(joined, "choose")
                continue
            chosen, sites = reported_body(joined, "choose", "scalar", "simplify")
            assert "joined-quotient-zero" in sites and "joined-residue" in sites, sites
            assert chosen.count("urem") == 2 and "udiv" not in chosen, chosen
            for switch in ("quotient", "joined"):
                assert "udiv" in body(joined, "choose", WITCHY_NATIVE_OPT_DISABLE=switch)
            assert "udiv" in body(joined, "choose", **isolated)

        # A header carries the residue and divisor together, but a
        # different modulus on the latch invalidates the next iteration.
        loop = Path(tmp) / "loop-residues.wy"
        source = """import console

fn residue(x: U64, d: U64) -> U64:
    return x % d

fn cycle(x: U64, d: U64, n: U64) -> U64:
    let mut divisor = d
    let mut r = residue(x, d)
    let mut value: U64 = 0
    for i in 0..n:
        value += r / divisor + r % divisor
        divisor = i % 7 + 1
        r = residue(x + i, divisor)
    return value

fn main(console: Console<Write>):
    for i in 1..33:
        console.print_int(cycle(91, i, i - 1))
"""
        for mismatch in (False, True):
            loop.write_text(source.replace("x + i, divisor)", "x + i, divisor + 2)") if mismatch else source)
            expected = []
            for d in range(1, 33):
                r, modulus, total = 91 % d, d, 0
                for i in range(d - 1):
                    total += sum(divmod(r, modulus))
                    modulus = i % 7 + 1
                    r = (91 + i) % (modulus + 2 * mismatch)
                expected.append(total)
            loop.with_suffix(".expected").write_text("".join(f"{n}\n" for n in expected))
            if mismatch:
                assert "udiv" in body(loop, "cycle")
                continue
            cycle, sites = reported_body(loop, "cycle", "scalar", "simplify")
            assert "joined-quotient-zero" in sites and "joined-residue" in sites, sites
            assert "udiv" not in cycle and cycle.count("urem") == 2, cycle
            assert "udiv" in body(loop, "cycle", WITCHY_NATIVE_OPT_DISABLE="joined")

    # Reconstructing a remainder from a proved quotient should
    # preserve its bound only for the matching divisor.
    residue = Path(tmp) / "reconstructed.wy"
    residue.write_text("""import console

fn same(x: U64, d: U64) -> U64:
    requires d > 0
    ensures true
    proof:
        auto
    let q = x / d
    let r = x % d
    return q ^ (r / d) ^ (r % d)

fn changed(x: U64, d: U64, e: U64) -> U64:
    requires d > 0 && e > 0
    ensures true
    proof:
        auto
    let q = x / d
    let r = x % d
    if x < 40:
        return r / d
    return q ^ (r / e) ^ (r % e)

fn reassigned(x: U64, d: U64) -> U64:
    requires d > 0
    ensures true
    proof:
        auto
    let q = x / d
    let mut r = x % d
    if x < 40:
        r = d
    return q ^ (r / d)

fn main(console: Console<Write>):
    console.print_int(same(18446744073709551615, 7))
    console.print_int(same(83, 11))
    console.print_int(changed(18446744073709551615, 7, 2))
    console.print_int(changed(83, 11, 3))
    console.print_int(changed(17, 4, 2))
    console.print_int(reassigned(17, 4))
    console.print_int(reassigned(83, 11))
""")
    expected = []
    for x, d, e in ((2**64-1, 7, 7), (83, 11, 11), (2**64-1, 7, 2), (83, 11, 3)):
        q, r = divmod(x, d)
        expected.append(q ^ (r // e) ^ (r % e))
    expected.extend([0, 5, 7])
    residue.with_suffix(".expected").write_text("".join(f"{v}\n" for v in expected))
    same, trace = reported_body(residue, "same", "divisors", "lower", **isolated)
    events = trace.split(",")
    assert [e.split("=")[-1] for e in events] == [
        "no-identity", "from-quotient", "residue", "residue"
    ], trace
    assert len(set(re.findall(r"(?:div|rem)@([0-9]+)", trace))) == 4, trace
    changed = body(residue, "changed", **isolated)
    assert same.count("udiv") == 1 and "urem" not in same, same
    assert changed.count("udiv") == 2, changed
    reassigned = body(residue, "reassigned", **isolated)
    assert reassigned.count("udiv") == 2, reassigned
    fallback = body(residue, "same", WITCHY_NATIVE_OPT_DISABLE="divisors,quotient", **isolated)
    assert fallback.count("udiv") == 2 and "urem" in fallback, fallback

    # The checked product carries exactness through the local binding.
    # The wrapping product has the same CLIF opcode but no such proof.
    divisor.write_text("""import console

fn cancel(x: U64, d: U64) -> U64:
    requires x <= 4096 && d > 0 && d <= 4096
    ensures true
    proof:
        auto
    let product = x * d
    return product / d + product % d

fn wrap(x: U64, d: U64) -> U64:
    requires d > 0
    ensures true
    proof:
        auto
    let product = U64.wrapping_mul(x, d)
    return product / d

fn main(console: Console<Write>):
    console.print_int(cancel(9, 2))
    console.print_int(cancel(17, 5))
    console.print_int(wrap(9223372036854775808, 2))
    console.print_int(wrap(19, 5))
""")
    divisor.with_suffix(".expected").write_bytes(b"9\n17\n0\n19\n")
    exact = body(divisor, "cancel", WITCHY_NATIVE_INLINING="off")
    assert "udiv" not in exact and "urem" not in exact, exact
    assert "udiv" in body(divisor, "wrap", WITCHY_NATIVE_INLINING="off")


def check_vector_windows():
    window = fixtures / "simd/guarded-window.wy"
    ir = body(window, "window")
    assert len(re.findall(r"\bload\.(?:i64x2|i8x16)\b", ir)) == 2, ir
    assert ir.count("vhigh_bits") == 1 and ir.count("icmp eq") == 2, ir
    assert not re.search(r"\b(trapnz|insertlane|extractlane|call)\b", ir), ir
    assert "trapnz" in body(window, "window", WITCHY_NATIVE_RANGES="off")
    ir = body(fixtures / "simd/swizzle.wy", "hex")
    if platform.machine() in ("x86_64", "AMD64"):
        assert not re.search(r"\b(trapnz|call)\b", ir), ir
    else:
        assert ir.count(" = swizzle ") == 1, ir
        assert not re.search(r"\b(trapnz|insertlane|extractlane|call)\b", ir), ir
    split = fixtures / "simd/split-window.wy"
    ir = body(split, "candidates")
    assert len(re.findall(r"\bload\.(?:i64x2|i8x16)\b", ir)) == 4, ir
    assert ir.count("vhigh_bits") == 2, ir
    assert not re.search(r"\b(trapnz|call)\b", ir), ir
    assert "trapnz" in body(split, "candidates", WITCHY_NATIVE_RANGES="off")
    proved = fixtures / "simd/proved-window.wy"
    assert b"main: never traps" in run(compiler, "wasm-traps", proved).stdout
    body(proved, "window")
    for rule in ("guards", "joins", "induction", "masks", "continuation", "forwarding", "combination"):
        body(window, "window", WITCHY_NATIVE_RANGES="no-" + rule)
    # Change only the guard, the stride, or the callee contract. Reuse
    # both the source and output paths across failed edits and restores.
    edit = Path(tmp) / "edit.wy"
    stride = fixtures / "simd/inferred-stride.wy"
    assert b"main: never traps" in run(compiler, "wasm-traps", stride).stdout
    contract = """import console

fn read(data: &[U8], pos: U64) -> U64:
    requires pos < data.len()
    ensures true
    proof:
        auto
    return U8.to_u64(data[pos])

fn caller(data: &[U8], pos: U64) -> U64:
    ensures true
    proof:
        auto
    if pos >= data.len():
        return 0
    return read(data, pos)

fn main(console: Console<Write>):
    let a: [U8; 1] = [7]
    console.print_int(caller(a.slice(), 0))
"""
    specialized = (fixtures / "nopanic/specialized-read.wy").read_text()
    for good, bad in (
        (specialized, specialized.replace("reader = Safe", "reader = Risk")),
        (proved.read_text(), (fixtures / "simd/past-window.refused.wy").read_text()),
        (proved.read_text(), proved.read_text().replace("offset < 16", "offset < 15")),
        (stride.read_text(), stride.read_text().replace("pos += 16", "pos += 17", 1)),
        (contract, contract.replace("requires pos <", "requires pos == 0 && pos <")),
    ):
        assert good != bad
        refusal = b"`pass<Risk>` is `nopanic`" if good == specialized else b"W0402"
        for target in ((), ("--target=native",)):
            output = exe if target else exe.with_suffix(".wasm")
            for source in (good, bad, good):
                edit.write_text(source)
                run(compiler, "build", edit, "-o", output, *target,
                    reject=refusal if source == bad else None)
                if source == bad:
                    assert output.read_bytes() == previous
                else:
                    previous = output.read_bytes()


def check_slice_proofs():
    mixed = fixtures / "slices/mixed-proof.wy"
    ir = body(mixed, "mixed", WITCHY_NATIVE_RANGES="off", **isolated)
    assert ir.count("trapnz") == 1, ir
    # A fixed offset range belongs to the slice whose length guarded
    # the addition. Change just the receiver, then reverse the endpoints.
    parts = fixtures / "slices/mixed-parts.wy"
    guarded = fixtures / "slices/guarded-offset-part.wy"
    assert "trapnz" not in body(guarded, "view", WITCHY_NATIVE_RANGES="off", **isolated)
    assert b"main: never traps" in run(compiler, "wasm-traps", guarded).stdout
    assert b"lengths: index out of range" in run(compiler, "wasm-traps", parts).stdout
    probe = Path(tmp) / "parts.wy"
    module = probe.with_suffix(".wasm")
    original = parts.read_text()
    same = original.replace("other.part", "data.part")
    reversed_part = same.replace("at + 8, at + 16", "at + 16, at + 8")
    for source, checks in ((original, 1), (same, 0), (reversed_part, 1), (original, 1)):
        probe.write_text(source)
        result = run(compiler, "build", probe, "-o", exe, "--target=native", "--profile=release",
                     WITCHY_NATIVE_CLIF="lengths", WITCHY_NATIVE_RANGES="off", **isolated)
        code = result.stderr.decode().split("; lengths after Cranelift's mid-end\n")[1].split("}", 1)[0]
        assert code.count("trapnz") == checks, code
        run(compiler, "build", probe, "-o", module)
        # Each dynamic part has two reason-8 checks per emitted copy.
        count = module.read_bytes().count(bytes.fromhex("04 40 41 08 1a 00 0b"))
        assert count % 2 == 0 and bool(count) == bool(checks), count
        if source == reversed_part:
            stopped = subprocess.run([exe, "--output"], env=env, capture_output=True, timeout=10)
            assert stopped.returncode != 0 and not stopped.stdout, stopped
        else:
            assert run(exe, "--output").stdout == parts.with_suffix(".expected").read_bytes()
    probe.write_text(original.replace("fn lengths(", "nopanic fn lengths("))
    for target in ([], ["--target=native"]):
        run(compiler, "build", probe, "-o", exe, *target, reject=b"index out of range")
    # A guarded word load needs neither the offset nor the remaining-length
    # test. The dynamic second load must retain both, even after inlining.
    words = fixtures / "slices/mixed-words.wy"
    ir = body(words, "pick", WITCHY_NATIVE_RANGES="off", **isolated)
    first, between, last = ir.split("load.i64")
    assert "trapnz" not in first + last and between.count("trapnz") == 2, ir
    assert b"pick: index out of range" in run(compiler, "wasm-traps", words).stdout
    wasm = Path(tmp) / "words.wasm"
    # The emitter uses reason 6 for bounds traps. This fixture has just
    # two unaligned i64 loads per copy of pick, including inlined copies.
    # Move the guard to the second offset at the same path, weaken it to
    # seven bytes and restore it. Only the applicable site may lose checks.
    probe = Path(tmp) / "words.wy"
    original = words.read_text()
    guard = "first > data.len() || data.len() - first < 8"
    for condition, tests in ((guard, (0, 2)), (guard.replace("first", "second"), (2, 0)),
                             (guard.replace("< 8", "< 7"), (2, 2)), (guard, (0, 2))):
        probe.write_text(original.replace(guard, condition))
        result = run(compiler, "build", probe, "-o", exe, "--target=native", "--profile=release",
                     WITCHY_NATIVE_CLIF="pick", WITCHY_NATIVE_RANGES="off", **isolated)
        code = result.stderr.decode().split("; pick after Cranelift's mid-end\n")[1].split("}", 1)[0]
        before, middle, after = code.split("load.i64")
        assert (before.count("trapnz"), middle.count("trapnz")) == tests, code
        assert "trapnz" not in after, code
        run(compiler, "build", probe, "-o", wasm)
        emitted = wasm.read_bytes()
        chunks = emitted.split(bytes.fromhex("29 00 00"))
        counts = [chunk.count(bytes.fromhex("04 40 41 06 1a 00 0b")) for chunk in chunks]
        assert len(counts) >= 3 and counts == list(tests) * (len(counts) // 2) + [0], counts


def check_promises_and_arguments():
    words = fixtures / "slices/mixed-words.wy"
    invalid = Path(tmp) / "promise.wy"
    invalid.write_text(words.read_text().replace("fn pick(", "nopanic fn pick("))
    for target in ([], ["--target=native"]):
        run(compiler, "build", invalid, "-o", exe, *target, reject=b"eight bytes read")
    short = fixtures / "slices/mixed-words.traps.wy"
    for settings in (isolated, {"WITCHY_NATIVE_CHECKED": "1"}):
        run(compiler, "build", short, "-o", exe, "--target=native", "--profile=release", **settings)
        stopped = subprocess.run([exe, "--output"], env=env, capture_output=True, timeout=10)
        assert stopped.returncode != 0 and not stopped.stdout, stopped
    args = fixtures / "functions/forward-arguments.wy"
    for name in ("inner", "relay", "second"):
        ir = body(args, name, "--allocator", **isolated)
        assert "(i64) -> i64" in ir.splitlines()[0], ir
        run(exe, "--output", reject=b"Allocator requires --allocator")
    ir = body(args, "inner", "--allocator", WITCHY_NATIVE_ARGUMENTS="off", **isolated)
    assert "(i64, i64, i64, i64)" in ir.splitlines()[0], ir
    chosen = Path(tmp) / "target.wy"
    chosen.write_text("""import console

fn chosen(out: &Console<Write>):
    static if target.backend == .Native:
        out.print_int(1)
    else:
        return

fn main(out: Console<Write>):
    chosen(&out)
""")
    for native in (True, False):
        chosen.write_text(chosen.read_text().replace(".Native", ".Native" if native else ".Wasm"))
        for target in ("native-effects", "wasm-effects"):
            blocks = native == (target == "native-effects")
            result = run(compiler, target, "--check", "chosen", "noblock", chosen,
                         reject=b"console write" if blocks else None)
            if not blocks:
                assert b"no modeled effects" in result.stdout
    for target in ("native-effects", "wasm-effects"):
        run(compiler, target, "--check", "inner", "noalloc", args)
        run(compiler, target, invalid, reject=b"eight bytes read")
    for promise in ("noalloc", "noblock", "noreentry", "nosuspend"):
        run(compiler, "wasm-effects", "--check", "inner", promise, args)
    run(compiler, "wasm-effects", "--check", "forward", "noblock", args,
        reject=b"forward -> emit")


def check_argument_modes():
    consensus = fixtures / "functions/consensus.wy"
    roots = fixtures / "fs/forward-roots.wy"
    # The largest accepted scalar record exercises the highest field bit.
    wide = Path(tmp) / "wide.wy"
    wide.write_text("import console\n\ntype Packet:\n"
                    + "".join(f"    x{i}: U64\n" for i in range(32))
                    + "\nfn project(p: Packet) -> U64:\n    return p.x31 * 100 + p.x1\n"
                    + "\nfn main(console: Console<Write>):\n    console.print_int(project(Packet("
                    + ", ".join(map(str, range(32))) + ")))\n")
    wide.with_suffix(".expected").write_bytes(b"3101\n")
    traps = []
    for mode in ("on", "off"):
        settings = isolated | {"WITCHY_NATIVE_ARGUMENTS": mode}
        ir = body(wide, "project", **settings)
        assert ir.splitlines()[0].split("->")[0].count("i64") == (2 if mode == "on" else 32), ir
        trap = Path(__file__).with_name("omitted-trap.wy")
        run(compiler, "build", trap, "-o", exe, "--target=native", "--profile=release", **settings)
        result = subprocess.run([exe, "--output"], env=env, capture_output=True, timeout=10)
        assert result.returncode != 0 and not result.stdout, result
        traps.append(result.returncode)
        sparse = fixtures / "tasks/sparse-input.wy"
        for name in ("forward", "select", "consume"):
            ir = body(sparse, name, "--allocator", **settings)
            count = (2 if mode == "on" else 4) + int(name == "select")
            assert ir.splitlines()[0].split("->")[0].count("i64") == count, ir
            if mode == "on" and name == "forward":
                assert "explicit_slot" not in ir, ir
        full = Path(__file__).with_name("sparse-full.wy")
        run(compiler, "build", full, "-o", exe, "--target=native", "--profile=release", **settings)
        assert run(exe, "--output", "--allocator").stdout == b"1113\n"
        # Recursive projection returns the two observed fields directly.
        if mode == "on":
            projected = body(consensus, "repeat_value", **settings)
            assert "(i64) -> i64, i64 " in projected.splitlines()[0], projected
        # With projection disabled the indirect result pointer stays first.
        ir = body(consensus, "repeat_value", WITCHY_NATIVE_OPT_DISABLE="results", **settings)
        count = 2 if mode == "on" else 5
        assert ir.splitlines()[0].count("i64") == count, ir
        # All callers agree on three unsigned maxima. The fourth
        # parameter varies, including across the forwarding edge.
        for name in ("pack", "relay_bytes"):
            ir = body(consensus, name, **settings)
            count = 1 if mode == "on" else 4
            assert ir.splitlines()[0].split("->")[0].count("i64") == count, ir
            if name == "pack":
                assert ir.count("uadd_overflow") == (1 if mode == "on" else 3), ir
        ir = body(consensus, "relay", **settings)
        assert "(i64) -> i64" in ir.splitlines()[0], ir
        ir = body(roots, "contains", "--dir=" + str(fixtures / "fs/root"), **settings)
        count = 2 if mode == "on" else 3
        assert ir.splitlines()[0].split("->")[0].count("i64") == count, ir
        for name, flags in (("functions/consensus", []), ("closures/authority", []),
                            ("tasks/sparse-input", ["--allocator"]),
                            ("tasks/array-large-task", ["--allocator"])):
            src = fixtures / (name + ".wy")
            run(compiler, "build", src, "-o", exe, "--target=native", "--profile=release",
                WITCHY_NATIVE_CHECKED="1", **settings)
            assert run(exe, "--output", *flags).stdout == src.with_suffix(".expected").read_bytes()
    # Reconstructing a known input must preserve both narrow overflow
    # and machine-word overflow, including when the result is discarded.
    limits = Path(tmp) / "limits.wy"
    for ty, left, op, right in (("U8", 255, "+", 1), ("U16", 0, "-", 1),
                                ("U32", 65536, "*", 65536), ("U64", 2**64-1, "+", 1)):
        limits.write_text(f"""import console

fn compute(a: {ty}, b: {ty}) -> {ty}:
    return a {op} b

fn main(console: Console<Write>):
    let unused = compute({left}, {right})
    console.print_int(1)
""")
        failures = []
        for mode in ("off", "on"):
            run(compiler, "build", limits, "-o", exe, "--target=native", "--profile=release",
                WITCHY_NATIVE_ARGUMENTS=mode, **isolated)
            stopped = subprocess.run([exe, "--output"], env=env, capture_output=True, timeout=10)
            assert stopped.returncode and not stopped.stdout, stopped
            failures.append(stopped.returncode)
        assert failures[0] == failures[1], failures
    assert traps[0] == traps[1], traps


def check_effect_reports():
    split = fixtures / "simd/split-window.wy"
    readers = fixtures / "effects/readers.wy"
    report = run(compiler, "wasm-effects", readers).stdout
    for witness in (b"deferred entry remote_part", b"run other code via main -> Task.step",
                    b"suspend via remote_part -> pause", b"release via main -> Task.close"):
        assert witness in report, report
    run(compiler, "wasm-effects", "--check", "two<Memory>", "nosuspend", readers)
    run(compiler, "wasm-effects", "--check", "remote_part", "nosuspend", readers,
        reject=b"remote_part -> pause")
    run(compiler, "wasm-effects", "--check", "main", "noblock",
        fixtures / "closures/authority.wy", reject=b"main -> run_steps<Closure")
    # The child may pause. The parent has to pause explicitly to
    # propagate the token, as outer does in the nested task example.
    nested = fixtures / "tasks/nested.wy"
    for target in ("wasm-effects", "native-effects"):
        for caller in ("Task.step", "main"):
            report = run(compiler, target, "--check", caller, "nosuspend", nested).stdout
            assert b"unknown effects of stepped task" in report, report
            assert b"run other code" in report, report
        run(compiler, target, "--check", "outer", "nosuspend", nested, reject=b"outer -> pause")
        for promise in ("noblock", "noalloc"):
            run(compiler, target, "--check", "Task.step", promise, nested,
                reject=b"dynamic task body")
        run(compiler, target, "--check", "Task.step", "noreentry", nested,
            reject=b"run other code")
    cleanup = fixtures / "discard/own-at-scope-end.wy"
    report = run(compiler, "wasm-effects", cleanup).stdout
    assert b"host console write via main -> Both.discard" in report, report
    run(compiler, "wasm-effects", "--check", "Vec.close<U64>", "noalloc", cleanup)
    recursive = fixtures / "effects/cleanup-recursion.wy"
    run(compiler, "wasm-effects", "--check", "finish", "noalloc", recursive,
        reject=b"finish -> Guard.discard -> Vec.push_mut")
    run(compiler, "wasm-effects", "--check", "recurse<ActionLog>", "noblock", recursive,
        reject=b"recurse<ActionLog> -> ActionLog.run")
    run(compiler, "wasm-effects", "--check", "halves", "noalloc",
        fixtures / "tokens/returned-halves.wy")
    run(compiler, "wasm-effects", "--check", "main", "noreentry", readers,
        reject=b"main -> Task.step")
    # A move invalidates its source. An ordinary copy only reads it.
    bulk_append = fixtures / "vec-string/bulk-append.wy"
    report = run(compiler, "wasm-effects", bulk_append).stdout
    assert b"allocate via Vec.reserve<U64> (try_grow)" in report, report
    assert b"release via Vec.reserve<U64> (grow allocation)" in report, report
    for name, operation, accesses in (
        ("Vec.reserve<U64>", "TryGrow", {"read heap local 0.0", "write heap local 0.0"}),
        ("memory_move_prefix<U64>", "MovePrefixUnchecked",
         {"read heap local 0", "write heap local 0", "write heap local 1"}),
        ("memory_copy_prefix<U64>", "CopyIntoUnchecked",
         {"read heap local 0", "write heap local 1"}),
        ("Vec.append_spare_utf8", "InitSliceUnchecked",
         {"read slice local 1", "write heap local 0.0"}),
    ):
        suffix = f" via {name} ({operation})"
        found = {line.removesuffix(suffix).strip() for line in report.decode().splitlines()
                 if line.endswith(suffix)}
        assert found == accesses, (name, found)
    text = fixtures / "borrowed-str/literal-part.wy"
    report = run(compiler, "wasm-effects", text).stdout
    assert b"read slice local 0 via greeting (text boundary check)" in report, report
    assert b"boundary check" not in run(compiler, "wasm-effects", split).stdout
    bulk = fixtures / "fs/bulk.wy"
    read = "File<Read>.read_some"
    report = run(compiler, "wasm-effects", "--check", read, "nosuspend", bulk).stdout
    assert b"write slice local 1 via File<Read>.read_some (ReadBulk)" in report, report
    run(compiler, "wasm-effects", "--check", read, "noblock", bulk,
        reject=b"File<Read> ReadBulk")



def check_poll():
    poll = Path(tmp) / "poll.wy"
    poll.write_text((fixtures / "pure/poll-direct.refused.wy").read_text().replace(
        "pure fn ready", "fn ready"))
    report = run(compiler, "wasm-effects", poll).stdout
    assert b"read slice local 0 via ready (Poll)" in report, report
    assert b"write slice local 0 via ready (Poll)" in report, report
    run(compiler, "wasm-effects", "--check", "ready", "noblock", poll,
        reject=b"implicit Poll")


def check_counted():
    counted = Path(tmp) / "counted.wy"
    counted.write_text("""import console

fn fixed(seed: U64) -> U64:
    let mut value = seed
    for i in 0..5:
        value = (value * 3 + i) % 997
    return value

fn range_sum(start: U64, stop: U64) -> U64:
    let mut total: U64 = 0
    let mut i = start
    while i < stop:
        total += i % 17
        i += 1
    return total

fn main(console: Console<Write>):
    console.print_int(fixed(2))
    for n in 0..16:
        console.print_int(range_sum(0, n))
    console.print_int(range_sum(8, 3))
    console.print_int(range_sum(18446744073709551615, 0))
    console.print_int(range_sum(18446744073709551615, 18446744073709551615))
    console.print_int(range_sum(18446744073709551611, 18446744073709551615))
    console.print_int(range_sum(18446744073709551608, 18446744073709551615))
""")
    expected = [544] + [n * (n - 1) // 2 for n in range(16)] + [0, 0, 0, 58, 91]
    counted.with_suffix(".expected").write_text("".join(f"{n}\n" for n in expected))
    assert "brif" not in body(counted, "fixed", **isolated)
    assert "brif" in body(counted, "fixed", WITCHY_NATIVE_OPT_DISABLE="unroll", **isolated)
    for factor in ("1", "2", "4"):
        ir = body(counted, "range_sum", WITCHY_NATIVE_UNROLL=factor, **isolated)
        assert ir.count("brif") == (1 if factor == "1" else 2), ir
        if factor != "1":
            assert ir.split("brif", 1)[0].split("jump", 1)[1].count("icmp ") == 1, ir
    baseline = body(counted, "range_sum", WITCHY_NATIVE_UNROLL="4",
                    WITCHY_NATIVE_OPT_DISABLE="arithmetic", **isolated)
    assert baseline.split("brif", 1)[0].split("jump", 1)[1].count("icmp ") == 2, baseline
    run(compiler, "build", counted, "-o", exe, "--target=native",
        WITCHY_NATIVE_UNROLL="3", reject=b"expected WITCHY_NATIVE_UNROLL")

    counted.write_text(counted.read_text().replace("i < stop", "stop > i").replace("i += 1", "i = 1 + i"))
    assert body(counted, "range_sum", **isolated).count("brif") == 2
    assert body(counted, "range_sum", WITCHY_NATIVE_OPT_DISABLE="canonical", **isolated).count("brif") == 1


def check_argument_ranges():
    carries = Path(tmp) / "carries.wy"
    carries.write_text("""import console

fn decide(x: U64, flag: Bool) -> U64:
    if flag:
        return x
    return 99

fn plus(x: U64) -> U64:
    let v = U64.wrapping_add(x & 248, 13)
    if v & 7 != 5:
        return 99
    return v

fn minus(x: U64) -> U64:
    let v = U64.wrapping_sub(x & 248, 3)
    if v & 7 != 5:
        return 99
    return v

fn product(x: U64, y: U64) -> U64:
    let v = U64.wrapping_mul(x | 3, y | 3)
    if v & 3 != 1:
        return 99
    return v

fn shifted(x: U64) -> U64:
    let v = (x | 2) << 4
    if v & 32 == 0:
        return 99
    return v

fn uncertain(x: U64, y: U64) -> U64:
    let v = U64.wrapping_mul(x | 1, y | 3)
    if v & 3 != 1:
        return 99
    return v

fn main(console: Console<Write>):
    for i in 0..256:
        console.print_int(plus(i))
        console.print_int(minus(i))
        console.print_int(decide(i, U64.wrapping_sub(i & 248, 3) & 7 == 5))
        console.print_int(decide(i, U64.wrapping_add(i & 248, 13) & 7 == 5))
        let y = 18446744073709551615 - i
        console.print_int(product(i, y))
        console.print_int(shifted(y))
        console.print_int(uncertain(i, y))
        console.print_int(decide(i, U64.wrapping_mul(i | 3, (i + 1) | 3) & 3 == 1))
""")
    expected = []
    mask = (1 << 64) - 1
    for i in range(256):
        y = mask - i
        maybe = ((i | 1) * (y | 3)) & mask
        expected.extend([(i & 248) + 13, ((i & 248) - 3) & mask, i, i,
                         ((i | 3) * (y | 3)) & mask, ((y | 2) << 4) & mask,
                         maybe if maybe & 3 == 1 else 99, i])
    carries.with_suffix(".expected").write_text("".join(f"{v}\n" for v in expected))
    uncertain = body(carries, "uncertain", **isolated)
    assert "select " in uncertain and "icmp" in uncertain, uncertain
    assert "brif" in body(carries, "uncertain", **isolated, WITCHY_NATIVE_OPT_DISABLE="selects")
    for name in ("plus", "minus", "product", "shifted"):
        proven = body(carries, name, **isolated)
        assert "brif" not in proven and "select " not in proven, proven
        assert "brif" in body(carries, name, **isolated, WITCHY_NATIVE_OPT_DISABLE="bitfacts,selects")
    assert "(i64) -> i64" in body(carries, "decide", **isolated)
    assert "brif" in body(carries, "decide", **isolated, WITCHY_NATIVE_OPT_DISABLE="computed,selects")

    source = Path(tmp) / "argument_ranges.wy"
    source.write_text("""import console

fn bounded(x: U64, flag: Bool) -> U64:
    if flag:
        return x + 5
    return x + 6

fn overlap(x: U64, flag: Bool) -> U64:
    if flag:
        return x + 7
    return x + 8

fn high(byte: U8) -> U64:
    let flipped: U8 = ~byte
    return U8.to_u64(flipped >> 4)

fn main(console: Console<Write>):
    let mut bytes: [U8; 3] = [0; 3]
    bytes[1] = 128
    bytes[2] = 255
    for i in 0..3:
        let n = high(bytes[i])
        console.print_int(bounded(i, n * 3 + 1 < 64))
        console.print_int(bounded(i, (i << 63) >> 63 <= 1))
        console.print_int(bounded(i, 16 > n))
        console.print_int(bounded(i, (n | 8) >= 8))
        console.print_int(overlap(i, n > 7))
""")
    expected = [v for i in range(3) for v in ([i + 5] * 4 + [i + (7 if i == 0 else 8)])]
    source.with_suffix(".expected").write_text("".join(f"{v}\n" for v in expected))
    for switch in ("", "computed", "compositional"):
        code = body(source, "bounded", **isolated, WITCHY_NATIVE_OPT_DISABLE=switch)
        assert ("brif" in code) == bool(switch), code
        assert ("(i64) -> i64" in code) == (not switch), code
    assert "brif" in body(source, "overlap", **isolated)


def check_known_arguments():
    source = Path(tmp) / "known.wy"
    source.write_text("""import console

fn route(x: U64, flag: Bool) -> U64:
    if flag:
        return x + 1
    return x + 2

fn masked(x: U64, flags: U64) -> U64:
    return route(x, (flags & 3) == 1)

fn observe(console: &Console<Write>, x: U64) -> Bool:
    console.print_int(x)
    return x == 3

fn selected(x: U64, flag: Bool) -> U64:
    if flag:
        return x + 4
    return x + 5

fn forced(x: U64, flag: Bool) -> U64:
    if flag:
        return x + 6
    return x + 7

fn main(console: Console<Write>):
    for i in 0..9:
        console.print_int(masked(i, 5))
        console.print_int(masked(i, 9))
        console.print_int(selected(i, observe(&console, i) || true))
        console.print_int(forced(i, ((i | 4) ^ 2) != 0))
""")
    expected = [v for i in range(9) for v in (i + 1, i + 1, i, i + 4, i + 6)]
    source.with_suffix(".expected").write_text("".join(f"{v}\n" for v in expected))
    for name in ("route", "selected", "forced"):
        for switch in ("", "computed"):
            code = body(source, name, **isolated, WITCHY_NATIVE_OPT_DISABLE=switch)
            assert ("brif" in code) == bool(switch), code
            assert ("(i64) -> i64" in code) == (not switch), code
    source.write_text(source.read_text().replace("masked(i, 9))", "masked(i, 9))\n        console.print_int(masked(i, 10))"))
    expected = [v for i in range(9) for v in (i + 1, i + 1, i + 2, i, i + 4, i + 6)]
    source.with_suffix(".expected").write_text("".join(f"{v}\n" for v in expected))
    assert "brif" in body(source, "route", **isolated)

    # Different values lose high bits at multiple direct and forwarded
    # calls. The low tag survives until a late caller disagrees.
    many = Path(tmp) / "many.wy"
    many.write_text("""import console

fn route(x: U64, flag: Bool) -> U64:
    if flag:
        return x + 1
    return x + 2

fn masked(x: U64, flags: U64) -> U64:
    return route(x, (flags & 3) == 1)

fn relay(x: U64, flags: U64) -> U64:
    return masked(x, flags)

fn main(console: Console<Write>):
    for i in 0..9:
        console.print_int(masked(i, 5))
        console.print_int(masked(i, 9))
        console.print_int(masked(i, 17))
        console.print_int(relay(i, 33))
        console.print_int(relay(i, 65))
""")
    many.with_suffix(".expected").write_text("".join(f"{i + 1}\n" * 5 for i in range(9)))
    code = body(many, "route", **isolated)
    assert "brif" not in code and "(i64) -> i64" in code, code
    assert "brif" in body(many, "route", **isolated, WITCHY_NATIVE_OPT_BUDGET="0")
    many.write_text(many.read_text().replace("relay(i, 65)", "relay(i, 66)"))
    many.with_suffix(".expected").write_text("".join(f"{i + 1}\n" * 4 + f"{i + 2}\n" for i in range(9)))
    assert "brif" in body(many, "route", **isolated)

    # Repeated weakening around a cycle preserves the low two bits
    # for a stride of four. A stride of two changes the predicate.
    cycle = Path(tmp) / "cycle.wy"
    program = """import console

fn choose(n: U64, active: Bool) -> U64:
    if active:
        return n + 1
    return n + 2

fn walk(n: U64, flags: U64) -> U64:
    if n == 0:
        return choose(flags, flags & 3 == 1)
    return walk(n - 1, U64.wrapping_add(flags, 4))

fn main(console: Console<Write>):
    for n in 0..64:
        console.print_int(walk(n, 5))
"""
    for step in (4, 2):
        cycle.write_text(program.replace("flags, 4", f"flags, {step}"))
        expected = [5 + n * step + (1 if n * step % 4 == 0 else 2) for n in range(64)]
        cycle.with_suffix(".expected").write_text("".join(f"{n}\n" for n in expected))
        code = body(cycle, "choose", **isolated)
        assert ("brif" in code) == (step == 2), code
        body(cycle, "choose", **isolated, WITCHY_NATIVE_OPT_BUDGET="32")


def check_returns():
    source = Path(tmp) / "returns.wy"
    source.write_text("""import console

fn observe(console: &Console<Write>, x: U64, base: U64) -> U64:
    console.print_int(x)
    if x == 0:
        return base + 1
    return 10

fn relay(console: &Console<Write>, x: U64) -> U64:
    let mode = observe(console, x, 9)
    return mode * 2

fn stable(x: U64, flag: Bool) -> U64:
    if flag:
        return x + 3
    return 1 / x

fn changing(x: U64) -> Bool:
    if x == 0:
        return true
    return false

fn variable(x: U64, flag: Bool) -> U64:
    if flag:
        return x + 7
    return x + 8

fn recursive(n: U64) -> U64:
    if n == 0:
        return 3
    return recursive(n - 1) + 1

fn dynamic(x: U64, delta: U64) -> U64:
    return x + delta

fn policy(mode: U64, x: U64) -> U64:
    let enabled = mode == 2
    if enabled:
        if mode > 1:
            return 7
        else:
            return 8
    return 50 / x

fn dispatch(x: U64, fast: Bool) -> U64:
    if fast:
        return x + 11
    return x + 12

fn alternate(flag: Bool) -> U64:
    if flag:
        return 4
    return 6

fn mixed(x: U64, amount: U64) -> U64:
    return x + amount

fn main(console: Console<Write>):
    for i in 0..9:
        console.print_int(stable(i, relay(&console, i) == 20))
        console.print_int(variable(i, changing(i)))
        console.print_int(dynamic(i, recursive(i)))
        console.print_int(dispatch(i, policy(2, i) == 7))
        console.print_int(mixed(i, alternate(true)))
        console.print_int(mixed(i, alternate(false)))
""")
    expected = [v for i in range(9) for v in (i, i + 3, i + (7 if i == 0 else 8), 2 * i + 3, i + 11, i + 4, i + 6)]
    source.with_suffix(".expected").write_text("".join(f"{v}\n" for v in expected))
    for switch in ("", "returns", "computed", "compositional"):
        code = body(source, "stable", **isolated, WITCHY_NATIVE_OPT_DISABLE=switch)
        assert ("brif" in code) == bool(switch), code
        assert ("(i64) -> i64" in code) == (not switch), code
    for switch in ("", "returns"):
        code = body(source, "dispatch", **isolated, WITCHY_NATIVE_OPT_DISABLE=switch)
        assert ("brif" in code) == bool(switch), code
        assert ("(i64) -> i64" in code) == (not switch), code
    for name in ("variable", "dynamic", "mixed"):
        assert "(i64, i64) -> i64" in body(source, name, **isolated)
    for budget in ("0", "3", "12"):
        body(source, "stable", **isolated, WITCHY_NATIVE_OPT_BUDGET=budget)


def check_computed():
    computed = Path(tmp) / "computed.wy"
    computed.write_text("""import console

fn route(x: U64, fast: Bool, offset: U64) -> U64:
    if fast:
        return x + offset
    return offset / x

fn translate(x: U64, mode: U64, enabled: Bool) -> U64:
    let selected = enabled && (mode & 7) == 2
    return route(x, selected, mode * 3 + 1)

fn outer(x: U64, base: U64) -> U64:
    return translate(x, base + 1, base != 0)

fn choose(x: U64, fast: Bool) -> U64:
    if fast:
        return x + 1
    return x + 2

fn varied(x: U64, mode: U64) -> U64:
    return choose(x, mode == 2)

fn walk(n: U64, mode: U64) -> U64:
    if n == 0:
        return mode
    return walk(n - 1, (mode + 1) % 7)

fn main(console: Console<Write>):
    for i in 0..32:
        console.print_int(outer(i, 9))
        console.print_int(varied(i, 2))
        console.print_int(varied(i, 3))
        console.print_int(walk(i, 1))
""")
    for disabled in ("", "computed", "calls"):
        result = run(compiler, "build", computed, "-o", exe, "--target=native",
                     "--profile=release", WITCHY_NATIVE_INLINING="off",
                     WITCHY_NATIVE_OPT_DISABLE=disabled, WITCHY_NATIVE_CLIF="")
        assert list(map(int, run(exe, "--output").stdout.splitlines())) == [
            v for i in range(32) for v in (i + 31, i + 1, i + 2, (i + 1) % 7)]
        def optimized_function(name):
            marker = f"; {name} after Cranelift's mid-end\n"
            return result.stderr.decode().split(marker)[1].split("}", 1)[0]
        route = optimized_function("route")
        assert ("(i64) -> i64" in route) == (not disabled), route
        assert ("brif" in route) == bool(disabled), route
        for name in ("choose", "walk"):
            code = optimized_function(name)
            assert "(i64, i64) -> i64" in code and "brif" in code, code


def check_local_call():
    local_call = Path(tmp) / "local-call.wy"
    local_call.write_text("""import console

fn adjust(value: U64, fast: Bool, shift: U64) -> U64:
    if fast:
        return value + shift
    return value / shift

fn relay(value: U64, fast: Bool) -> U64:
    let flag = fast
    let delta: U64 = 5
    let offset = delta
    return adjust(value, flag, offset)

fn main(console: Console<Write>):
    let enabled = true
    console.print_int(relay(30, enabled))
    console.print_int(relay(41, true))
""")
    expected_call = local_call.with_suffix(".expected")
    expected_call.write_bytes(b"35\n46\n")
    def check_call_report(source, function, field):
        path = source.with_suffix(".tsv")
        ir = body(source, function, WITCHY_NATIVE_OPT_REPORT=str(path), **isolated)
        image = exe.read_bytes()
        with path.open() as report:
            rows = list(csv.DictReader(report, delimiter="\t"))
        signatures = {row["instance_key"].split("@")[0]: row for row in rows if row["pass"] == "calls"}
        row = signatures[function]
        assert row["status"] == "applied" and int(row[field]), row
        assert ";arg" not in signatures["main"]["decisions"]
        assert "expressions-left=" in row["decisions"] and "results-left=" in row["decisions"]
        if function == "adjust":
            assert ";arg0=all;arg1=all->constant;arg2=all->constant;" in row["decisions"], row
        else:
            assert ";result=all->fields(0x4)" in row["decisions"], row
        assert not any("disabled-or-budget" in row["status"] for row in rows)
        assert body(source, function, **isolated) == ir
        assert exe.read_bytes() == image
        return ir

    ir = check_call_report(local_call, "adjust", "forwarded")
    assert "(i64) -> i64" in ir and "brif" not in ir, ir
    ir = body(local_call, "adjust", WITCHY_NATIVE_OPT_DISABLE="calls", **isolated)
    assert "(i64, i64, i64) -> i64" in ir and "brif" in ir, ir
    limited = Path(tmp) / "call-limit.tsv"
    body(local_call, "adjust", WITCHY_NATIVE_OPT_REPORT=str(limited), WITCHY_NATIVE_OPT_BUDGET="1", **isolated)
    with limited.open() as report:
        row = next(r for r in csv.DictReader(report, delimiter="\t")
                   if r["pass"] == "calls" and r["instance_key"].startswith("adjust@"))
    assert "locals=module-limit(0/3)" in row["decisions"], row
    # Disagreement must reach the leaf even across immutable copies.
    local_call.write_text(local_call.read_text().replace("relay(41, true)", "relay(41, false)"))
    expected_call.write_bytes(b"35\n8\n")
    ir = body(local_call, "adjust", **isolated)
    assert "(i64, i64) -> i64" in ir and "brif" in ir, ir

    projected = Path(tmp) / "project-call.wy"
    projected.write_text("""import console

type Stats:
    low: U64
    middle: U64
    high: U64

fn stats(x: U64) -> Stats:
    return Stats(low: x + 1, middle: 77 / x, high: x + 5)

fn main(console: Console<Write>):
    for n in 1..4:
        let row = stats(n)
        console.print_int(row.high)
""")
    projected.with_suffix(".expected").write_bytes(b"6\n7\n8\n")
    ir = check_call_report(projected, "stats", "folded")
    assert "(i64) -> i64" in ir and "store" not in ir and "udiv" in ir, ir
    full = body(projected, "stats", WITCHY_NATIVE_OPT_DISABLE="calls", **isolated)
    assert "(i64, i64)" in full and "store" in full, full
    # The discarded quotient must still trap before returning the selected field.
    projected.write_text(projected.read_text().replace("1..4", "0..4"))
    failures = []
    for disabled in ("calls", ""):
        run(compiler, "build", projected, "-o", exe, "--target=native", "--profile=release",
            WITCHY_NATIVE_OPT_DISABLE=disabled, **isolated)
        result = subprocess.run([exe, "--output"], capture_output=True, timeout=10)
        assert result.returncode and not result.stdout, result
        failures.append(result.returncode)
    assert failures[0] == failures[1], failures

    # Result demand flows from both projections through a recursive wrapper.
    wrapped = Path(tmp) / "wrapped-result.wy"
    wrapped.write_text(projected.read_text().split("fn main")[0] + """fn via(x: U64, depth: U64) -> Stats:
    if depth == 0:
        return stats(x)
    return via(x, depth - 1)

fn relay_stats(x: U64) -> Stats:
    return via(x, x)

fn main(console: Console<Write>):
    for n in 1..4:
        let row = relay_stats(n)
        let second = via(n, 0)
        console.print_int(row.high)
        console.print_int(second.low)
""")
    wrapped.with_suffix(".expected").write_bytes(b"6\n2\n7\n3\n8\n4\n")
    leaf = body(wrapped, "stats", **isolated)
    assert "(i64) -> i64, i64" in leaf and "udiv" in leaf and "store" not in leaf, leaf
    recursive = body(wrapped, "via", **isolated)
    assert "(i64, i64) -> i64, i64" in recursive and "store" not in recursive, recursive
    relay = body(wrapped, "relay_stats", **isolated)
    assert "(i64) -> i64" in relay and "store" not in relay, relay
    for opts in ({"WITCHY_NATIVE_OPT_DISABLE": "results"}, {"WITCHY_NATIVE_OPT_BUDGET": "1"}):
        leaf = body(wrapped, "stats", **isolated, **opts)
        assert "store" in leaf, leaf
    # The unused wrapper still evaluates the two lanes demanded by its siblings.
    original = wrapped.read_text()
    wrapped.write_text(original.replace("fn main", """fn unused(x: U64) -> Stats:
    return stats(x)

fn main""").replace("let row =", "let ignored = unused(n)\n        let row ="))
    leaf = body(wrapped, "stats", **isolated)
    assert "(i64) -> i64, i64" in leaf and "udiv" in leaf and "store" not in leaf, leaf
    unused = body(wrapped, "unused", **isolated)
    assert "->" not in unused.splitlines()[0] and "call fn" in unused, unused
    assert "store" in body(wrapped, "stats", WITCHY_NATIVE_OPT_DISABLE="results", **isolated)
    wrapped.write_text(original.replace("1..4", "0..4"))
    for disabled in ("results", ""):
        run(compiler, "build", wrapped, "-o", exe, "--target=native", "--profile=release",
            WITCHY_NATIVE_OPT_DISABLE=disabled, **isolated)
        result = subprocess.run([exe, "--output"], capture_output=True, timeout=10)
        assert result.returncode == failures[0] and not result.stdout, result

    # The wrapper branches on begin and forwards end through immutable copies.
    copied = Path(tmp) / "copied-result.wy"
    copied.write_text("""import console

type Summary:
    begin: U64
    end: U64
    size: U64

fn make(n: U64) -> Summary:
    return Summary(begin: n + 3, end: n + 4, size: 30 / n)

fn wrap(n: U64) -> Summary:
    let row = make(n)
    let duplicate = row
    if duplicate.begin == 5:
        return Summary(begin: 1, end: 99, size: 1)
    return duplicate

fn main(console: Console<Write>):
    for n in 1..4:
        let row = wrap(n)
        let copy = row
        console.print_int(copy.end)
""")
    copied.with_suffix(".expected").write_bytes(b"5\n99\n7\n")
    producer = body(copied, "make", **isolated)
    assert "(i64) -> i64, i64" in producer and "udiv" in producer, producer
    wrapper = body(copied, "wrap", **isolated)
    assert "(i64) -> i64" in wrapper.splitlines()[0] and "select " in wrapper, wrapper
    assert "brif" in body(copied, "wrap", WITCHY_NATIVE_OPT_DISABLE="selects", **isolated)
    assert "store" in body(copied, "make", WITCHY_NATIVE_OPT_DISABLE="results", **isolated)
    original = copied.read_text()
    copied.write_text(original.replace("let duplicate = row", "let mut duplicate = row"))
    assert "store" in body(copied, "make", **isolated)
    copied.write_text(original.replace("1..4", "0..4"))
    run(compiler, "build", copied, "-o", exe, "--target=native", "--profile=release", **isolated)
    result = subprocess.run([exe, "--output"], capture_output=True, timeout=10)
    assert result.returncode == failures[0] and not result.stdout, result

    consumed = Path(tmp) / "consumed.wy"
    consumed.write_text("""import console

type Stats:
    low: U64
    middle: U64
    high: U64

fn make_row(n: U64) -> Stats:
    return Stats(low: n + 9, middle: 45 / n, high: n + 20)

fn pick(row: Stats) -> U64:
    return row.high

fn pass_row(row: Stats) -> U64:
    return pick(row)

fn main(console: Console<Write>):
    for i in 1..4:
        console.print_int(pass_row(make_row(i)))
        let row = make_row(i + 1)
        let alias = row
        console.print_int(pass_row(alias))
""")
    expected = consumed.with_suffix(".expected")
    expected.write_bytes(b"21\n22\n22\n23\n23\n24\n")
    single = body(consumed, "make_row", **isolated)
    assert "(i64) -> i64" in single and "store" not in single and "udiv" in single, single
    assert "store" in body(consumed, "make_row", WITCHY_NATIVE_OPT_DISABLE="results", **isolated)
    original = consumed.read_text()
    # A direct nested consumer and an independent local consumer need different lanes.
    both = original.replace("fn main", """fn first_field(row: Stats) -> U64:
    return row.low

fn main""").replace("pass_row(alias)", "first_field(alias)")
    consumed.write_text(both)
    expected.write_bytes(b"21\n11\n22\n12\n23\n13\n")
    pair = body(consumed, "make_row", **isolated)
    assert "(i64) -> i64, i64" in pair and "store" not in pair, pair
    consumed.write_text(both.replace("return row.low", "return row.low + row.middle"))
    expected.write_bytes(b"21\n33\n22\n27\n23\n24\n")
    assert "store" in body(consumed, "make_row", **isolated)
    consumed.write_text(original.replace("1..4", "0..4"))
    run(compiler, "build", consumed, "-o", exe, "--target=native", "--profile=release", **isolated)
    result = subprocess.run([exe, "--output"], capture_output=True, timeout=10)
    assert result.returncode == failures[0] and not result.stdout, result


def check_local_array():
    aggregate = Path(tmp) / "local-array.wy"
    aggregate.write_text("""import console

fn rotate(seed: U64, reverse: Bool) -> U64:
    let mut cells: [U64; 4] = [seed; 4]
    cells[0] = seed + 1
    cells[1] = seed + 2
    if reverse:
        cells[2] = cells[0]
    else:
        cells[2] = cells[1]
    return cells[2] + cells[3]

fn main(console: Console<Write>):
    console.print_int(rotate(4, true))
    console.print_int(rotate(5, false))
""")
    aggregate.with_suffix(".expected").write_bytes(b"9\n12\n")
    ir, sites = reported_body(aggregate, "rotate", "aggregates", "storage", **isolated)
    assert re.search(r"local\d+=words\(4\)", sites), sites
    original = body(aggregate, "rotate", WITCHY_NATIVE_OPT_DISABLE="aggregates", **isolated)
    assert "explicit_slot 32" in original and "explicit_slot" not in ir, ir


    if platform.machine() in ("arm64", "aarch64", "x86_64", "AMD64"):
        # Mutating either copy must leave the other intact, including
        # when the dynamic indices coincide.
        snapshot = Path(tmp) / "snapshot.wy"
        program = """import console

fn snapshot(i: U64, j: U64) -> U64:
    let mut a: [U64; 12] = [3; 12]
    a[i] = 17
    let mut b = a
    a[j] = 51
    b[i] += 1
    return a[i] * 100 + b[j]

fn main(console: Console<Write>):
    console.print_int(snapshot(0, 11))
    console.print_int(snapshot(11, 11))
"""
        snapshot.with_suffix(".expected").write_bytes(b"1703\n5118\n")
        extended = arm_counts and sys.platform == "darwin"
        for length in (12, 13, 18):
            snapshot.write_text(program.replace("12]", f"{length}]"))
            fast = body(snapshot, "snapshot", **isolated)
            vectors = length // 2 if length <= 16 or extended else 0
            assert fast.count("load.i8x16") == vectors, fast
        if extended:
            # The former size cutoff still applies with wide moves disabled.
            assert "load.i8x16" not in body(snapshot, "snapshot", WITCHY_NATIVE_OPT_DISABLE="arraymoves", **isolated)
        snapshot.write_text(program)
        for disabled in ("snapshots", "pairs", "compositional"):
            slow = body(snapshot, "snapshot", WITCHY_NATIVE_OPT_DISABLE=disabled, **isolated)
            assert "load.i8x16" not in slow, slow
        limited = body(snapshot, "snapshot", WITCHY_NATIVE_OPT_BUDGET="4", **isolated)
        assert "load.i8x16" not in limited, limited

        # The last byte must be loaded alone, with no rounded-up access.
        octets = program.replace("12]", "31]").replace("[U64;", "[U8;").replace("11", "30")
        snapshot.write_text(octets.replace("a[i] * 100 + b[j]", "U8.to_u64(a[i]) * 100 + U8.to_u64(b[j])"))
        tail, sites = reported_body(snapshot, "snapshot", "pairs", "lower", **isolated)
        assert re.search(r"local\d+->local\d+:copy\(31\)", sites), sites
        assert re.findall(r"load\.(i\w+) ", tail)[:5] == ["i8x16", "i64", "i32", "i16", "i8"], tail

        # A nested numeric array is contiguous only in the first layout.
        records = """import console

type Cell:
    x: U64
    y: U64

fn trial(i: U64, j: U64) -> U64:
    let mut a: [Cell; 5] = [Cell(3, 4); 5]
    a[i] = Cell(17, 11)
    let mut b = a
    a[j] = Cell(51, 12)
    b[i] = Cell(18, 13)
    return a[i].x * 100 + b[j].x

fn main(console: Console<Write>):
    console.print_int(trial(0, 4))
    console.print_int(trial(4, 4))
"""
        snapshot.write_text(records)
        assert body(snapshot, "trial", **isolated).count("load.i8x16") == 5
        snapshot.write_text(records.replace("y: U64", "y: U8"))
        assert "load.i8x16" not in body(snapshot, "trial", **isolated)


def check_word_stores():
    if not arm_counts:
        return
    dynamic = dict(isolated, WITCHY_NATIVE_ARGUMENTS="off")
    src = Path(tmp) / "store-words.wy"
    src.write_text("""import console

fn bytes(a: U64, b: U64, i: U64) -> U64:
    let data: [U8; 16] = [
        U8.truncate(a), U8.truncate(a >> 8), U8.truncate(a >> 16), U8.truncate(a >> 24),
        U8.truncate(a >> 32), U8.truncate(a >> 40), U8.truncate(a >> 48), U8.truncate(a >> 56),
        U8.truncate(b), U8.truncate(b >> 8), U8.truncate(b >> 16), U8.truncate(b >> 24),
        U8.truncate(b >> 32), U8.truncate(b >> 40), U8.truncate(b >> 48), U8.truncate(b >> 56)]
    return U8.to_u64(data[i])

fn halves(a: U64, i: U64) -> U64:
    let data: [U16; 4] = [U16.truncate(a), U16.truncate(a >> 16), U16.truncate(a >> 32), U16.truncate(a >> 48)]
    return U16.to_u64(data[i])

fn swapped(a: U64, b: U64, i: U64) -> U64:
    let data: [U32; 2] = [U32.truncate(a), U32.truncate(b >> 32)]
    return U32.to_u64(data[i])

fn main(out: Console<Write>):
    let a: U64 = 18364758544493064720
    let b: U64 = 81985529216486895
    for i in 0..16:
        out.print_int(bytes(a, b, i))
        out.print_int(halves(a, i % 4))
        out.print_int(swapped(a, b, i % 2))
""")
    a, b = 18364758544493064720, 81985529216486895
    data = a.to_bytes(8, "little") + b.to_bytes(8, "little")
    expected = "".join(f"{d}\n{a >> (16 * (i % 4)) & 65535}\n{b >> 32 if i % 2 else a & 4294967295}\n"
                       for i, d in enumerate(data)).encode()
    before = inspected_functions(src, expected, **dynamic, WITCHY_NATIVE_OPT_DISABLE="arraymoves")
    after = inspected_functions(src, expected, **dynamic)
    assert before["bytes"].count("store ") == 16 and after["bytes"].count("store ") == 2, after
    assert after["halves"].count("store ") == 1, after
    assert after["swapped"].count("store ") == 2, after
    # One lane out of order must keep its specified byte.
    src.write_text(src.read_text().replace("a >> 24", "a >> 23"))
    ordered = expected.splitlines(keepends=True)
    ordered[9] = f"{a >> 23 & 255}\n".encode()
    altered = inspected_functions(src, b"".join(ordered), **dynamic)
    assert altered["bytes"].count("store ") == 16, altered


def check_array_moves():
    if not (arm_counts and sys.platform == "darwin"):
        return
    src = Path(tmp) / "array-moves.wy"
    src.write_text("""import console

fn next(counter: &mut U64) -> U8:
    *counter += 1
    return U8.truncate(*counter)

fn moves(i: U64, j: U64) -> U64:
    let mut counter: U64 = 0
    let mut a: [U8; 159] = [next(&mut counter); 159]
    a[i] = 17
    let mut b = a
    a[j] = 42
    let saved = b[i]
    b = a
    a[i] = 99
    let copied = b[j]
    b = [next(&mut counter); 159]
    return counter * 1000000 + U8.to_u64(saved) * 10000 + U8.to_u64(copied) * 100 + U8.to_u64(b[158])

fn edge(i: U64) -> U64:
    let mut a: [U64; 64] = [9; 64]
    a[i] = 5
    let mut b = a
    b[i] += 1
    return b[i] + a[i] * 10

fn too_big(i: U64) -> U64:
    let mut a: [U64; 65] = [9; 65]
    a[i] = 5
    let mut b = a
    b[i] += 1
    return b[i] + a[i] * 10

fn borrowed(a: &mut [U8; 19], seed: U8):
    *a = [seed; 19]

fn floating(seed: F64, i: U64) -> U64:
    let mut a: [F64; 7] = [seed; 7]
    a[i] = 4.0
    return F64.bits(a[6])

fn main(console: Console<Write>):
    console.print_int(moves(158, 158))
    console.print_int(moves(3, 141))
    console.print_int(edge(63))
    console.print_int(too_big(64))
    let mut c: [U8; 19] = [1; 19]
    borrowed(&mut c, 73)
    console.print_int(U8.to_u64(c[18]))
    console.print_int(floating(-0.0, 2))
""")
    expected = b"2174202\n2174202\n56\n56\n73\n9223372036854775808\n"
    report = src.with_suffix(".tsv")
    code = inspected_functions(src, expected, WITCHY_NATIVE_OPT_REPORT=str(report))
    with report.open() as stream:
        sites = {r["instance_key"].split("@")[0]: r["decisions"] for r in
                 csv.DictReader(stream, delimiter="\t") if r["pass"] == "pairs"}
    # A declaration and a reassignment. Each repeat evaluates the
    # counter increment once. Read the last cell of the second group.
    assert sites["moves"].count("fill(159,1)") == 2
    assert sites["moves"].count("copy(159)") == 2
    assert code["moves"].count("load.i8x16") == 18
    assert "fill(56,8)" in sites["floating"]
    assert "copy(512)" in sites["edge"] and code["edge"].count("load.i8x16") == 32
    assert not sites["too_big"] and not sites["borrowed"]
    # A record copy must not pack a local array after the size check declined it.
    assert "load.i8x16" not in code["too_big"], code["too_big"]
    for options in (dict(WITCHY_NATIVE_OPT_DISABLE="arraymoves"), dict(WITCHY_NATIVE_OPT_BUDGET="1"),
                    dict(WITCHY_NATIVE_CHECKED="1")):
        original = inspected_functions(src, expected, **options)
        assert "load.i8x16" not in original["edge"] + original["moves"]


def check_local_slots():
    aggregate = Path(tmp) / "local-slots.wy"
    aggregate.write_text("""import console

fn pick(x: U64, offset: U64) -> U64:
    let mut a: [U64; 12] = [x; 12]
    a[2] = x + 1
    let first = a[offset]
    let mut b: [U64; 12] = [first; 12]
    b[1] = first + 3
    return b[offset]

fn main(console: Console<Write>):
    console.print_int(pick(11, 2))
    console.print_int(pick(12, 1))
""")
    aggregate.with_suffix(".expected").write_bytes(b"12\n15\n")
    ir, sites = reported_body(aggregate, "pick", "aggregates", "storage", **isolated)
    assert re.search(r"local\d+=share\(local\d+\)", sites), sites
    original = body(aggregate, "pick", WITCHY_NATIVE_OPT_DISABLE="aggregates", **isolated)
    assert original.count("explicit_slot 96") == 2, original
    assert ir.count("explicit_slot 96") == 1 and "trapnz" in ir, ir


def check_array_loan():
    aggregate = Path(tmp) / "array-loan.wy"
    aggregate.write_text("""import console

fn consume(data: &[U64], i: U64) -> U64:
    return data[i]

fn select(seed: U64, i: U64) -> U64:
    let mut a: [U64; 4] = [seed; 4]
    a[1] += 7
    let mut b: [U64; 4] = [seed; 4]
    b[2] += 5
    return consume(a.slice(), i) + b[i]

fn main(console: Console<Write>):
    for i in 0..4:
        console.print_int(select(3, i))
""")
    aggregate.with_suffix(".expected").write_bytes(b"6\n13\n11\n6\n")
    ir = body(aggregate, "select", **isolated)
    original = body(aggregate, "select", WITCHY_NATIVE_OPT_DISABLE="aggregates", **isolated)
    assert ir.count("explicit_slot 32") == original.count("explicit_slot 32") == 2, ir


def check_late_counts():
    if platform.machine() not in ("arm64", "aarch64", "x86_64", "AMD64"):
        return
    source = Path(tmp) / "counts.wy"
    text = """import console

fn updated(total: U64, x: U8, value: U8) -> U64:
    if x == value:
        return total + 1
    return total

fn contribution(threshold: U8, value: U8) -> U64:
    if threshold >= value:
        return 0
    return 1

fn matches(bytes: &[U8], key: U8, from: U64, initial: U64) -> U64:
    let mut i = from
    let mut total = initial
    while i < bytes.len():
        total = updated(total, bytes[i], key)
        i += 1
    return total

fn above(data: &[U8], low: U8, start: U64) -> U64:
    let mut cursor = start
    let mut found: U64 = 3
    while cursor < data.len():
        found += contribution(low, data[cursor])
        cursor += 1
    return found

fn main(out: Console<Write>):
    let mut a: [U8; 65] = [4; 65]
    a[15] = 7
    a[16] = 7
    a[64] = 7
    for i in 0..68:
        out.print_int(matches(a.slice(), 7, i, i))
        out.print_int(above(a.slice(), 4, i))
    out.print_int(matches(a.slice(), 0, 0, 18446744073709551615))
    out.print_int(matches(a.slice(), 7, 18446744073709551615, 1))
"""
    source.write_text(text)
    expected = []
    for start in range(68):
        hits = sum(start <= k for k in (15, 16, 64))
        expected.extend([start + hits, 3 + hits])
    expected.extend([2**64 - 1, 1])
    source.with_suffix(".expected").write_text("".join(f"{n}\n" for n in expected))
    for name in ("matches", "above"):
        fast, decision = reported_body(source, name, "latecounts")
        assert "x16" in decision and fast.count("load.i8x16") == 1, (decision, fast)
        assert_scan(fast, "count")
        assert "trapnz" in fast and "load.i8 " in fast, fast
        assert "load.i8x16" not in body(source, name, WITCHY_NATIVE_OPT_DISABLE="latecounts")
    for options in (dict(WITCHY_NATIVE_OPT="off"), dict(WITCHY_NATIVE_OPT_DISABLE="scan"),
                    dict(WITCHY_NATIVE_OPT_BUDGET="1"), isolated):
        assert "load.i8x16" not in body(source, "matches", **options)
    portable = body(source, "above", WITCHY_NATIVE_OPT_DISABLE="lanes")
    assert "vhigh_bits" in portable and "popcnt" in portable, portable
    # Same answers for these inputs, but the update can fail on a different
    # byte. Preserve the other check even when its value is otherwise dead.
    changed = text.replace("return total + 1", "return total + 7 / U8.to_u64(x)")
    source.write_text(changed)
    assert "load.i8x16" not in body(source, "matches")
    failures = []
    for switch in ("", "latecounts"):
        source.write_text(text.replace("a.slice(), 0, 0,", "a.slice(), 7, 0,"))
        run(compiler, "build", source, "-o", exe, "--target=native", "--profile=release",
            WITCHY_NATIVE_OPT_DISABLE=switch)
        result = subprocess.run([exe, "--output"], capture_output=True, timeout=10)
        assert result.returncode, result
        failures.append((result.returncode, result.stdout))
    assert failures[0] == failures[1]


def check_scan():
    scan = Path(tmp) / "scan.wy"
    scan.write_text("""import console

fn first(bytes: &[U8], needle: U8) -> U64:
    let mut i: U64 = 0
    while i < bytes.len():
        if bytes[i] == needle:
            return i
        i += 1
    return bytes.len()

fn count(bytes: &[U8], needle: U8, initial: U64) -> U64:
    let mut total = initial
    let mut i: U64 = 0
    while i < bytes.len():
        if bytes[i] == needle:
            total += 1
        i += 1
    return total

fn main(console: Console<Write>):
    let mut values: [U8; 65] = [0; 65]
    values[31] = 7
    values[63] = 7
    console.print_int(first(values.slice(), 7))
    console.print_int(count(values.slice(), 7, 4))
    console.print_int(first(values.slice(), 2))
    console.print_int(count(values.slice(), 0, 3))
""")
    scan.with_suffix(".expected").write_bytes(b"31\n6\n65\n66\n")
    if platform.machine() in ("arm64", "aarch64", "x86_64", "AMD64"):
        for name in ("first", "count"):
            ir = body(scan, name, **isolated)
            assert_scan(ir, name)
            assert "load.i8x16" not in body(scan, name, WITCHY_NATIVE_OPT_DISABLE="scan", **isolated)
        original = body(scan, "count", WITCHY_NATIVE_OPT_DISABLE="lanes", **isolated)
        assert "vhigh_bits" in original and "popcnt" in original, original
        # Group-off uses the original per-chunk overflow check even
        # when the current pipeline can guard the entire prefix once.
        baseline = body(scan, "count", WITCHY_NATIVE_OPT_DISABLE="compositional", **isolated)
        assert "popcnt" in baseline and " = -17" in baseline, baseline
        assert " = -17" not in original, original
        direct = scan.read_text()
        # Every possible first lane, duplicate hits, two full groups
        # and a partial vector. The input starts one byte off alignment.
        locations = Path(tmp) / "positions.wy"
        locations.write_text(direct.split("fn main(")[0] + """fn main(console: Console<Write>):
    let mut bytes: [U8; 151] = [0; 151]
    for i in 1..150:
        bytes[i] = 7
        bytes[150] = 7
        console.print_int(first(bytes.slice().part(1, 151), 7))
        bytes[i] = 0
    for size in 0..151:
        console.print_int(first(bytes.slice().part(1, size + 1), 3))
""")
        locations.with_suffix(".expected").write_text("".join(
            f"{n}\n" for n in [*range(149), *range(151)]))
        selected = body(locations, "first", **isolated)
        portable = body(locations, "first", WITCHY_NATIVE_OPT_DISABLE="lanes", **isolated)
        assert "vhigh_bits" in portable and "ctz" in portable, portable
        if arm_counts:
            assert selected.count("load.i8x16") == 5 and "vany_true" in selected, selected
            assert "vhigh_bits" not in selected and "ctz" in selected, selected
        # Widening both bytes directly must preserve the same order as
        # the extracted helper below, including the reversed comparison.
        wide = Path(tmp) / "wide-scan.wy"
        widened = direct.replace("bytes[i] == needle", "U8.to_u64(needle) < U8.to_u64(bytes[i])")
        wide.write_text(widened)
        wide.with_suffix(".expected").write_bytes(b"65\n4\n31\n5\n")
        for name in ("first", "count"):
            assert_scan(body(wide, name, **isolated), name)
            assert "load.i8x16" not in body(wide, name, WITCHY_NATIVE_OPT_DISABLE="conditions", **isolated)
        wide.write_text(widened.replace("U8.to_u64(bytes[i])", "U8.to_u64(bytes[i]) + 1"))
        wide.with_suffix(".expected").write_bytes(b"31\n6\n31\n68\n")
        assert "load.i8x16" not in body(wide, "count", **isolated)
        # Consensus can remove a constant parameter before late recovery.
        # Preserve byte provenance through named conversions and copies.
        named = Path(tmp) / "named-scan.wy"
        helper = """fn above(a: U8, b: U8) -> Bool:
    let x = U8.to_u64(a)
    let y = U8.to_u64(b)
    let other = x
    return y < other

"""
        fixed = direct.replace("fn first", helper + "fn first").replace(
            "bytes[i] == needle", "above(bytes[i], needle)").replace(
            "values[31] = 7", "values[31] = 255").replace(
            "values.slice(), 2", "values.slice(), 7").replace("values.slice(), 0", "values.slice(), 7")
        named.write_text(fixed)
        named.with_suffix(".expected").write_bytes(b"31\n5\n31\n4\n")
        for name in ("first", "count"):
            assert_scan(body(named, name), name)
            assert "load.i8x16" not in body(named, name, WITCHY_NATIVE_OPT_DISABLE="conditions")
        named.write_text(fixed.replace("let other = x", "let other = x + 1"))
        named.with_suffix(".expected").write_bytes(b"31\n6\n31\n5\n")
        assert "load.i8x16" not in body(named, "count")
        # first uses one visit. With one left, above may finish, decline
        # on shape, or need a further visit to a private dependency.
        nested_helper = fixed.replace("fn above", "fn inner").replace(
            "fn first", "fn above(a: U8, b: U8) -> Bool:\n    return inner(a, b)\n\nfn first")
        for outcome, text in (("unsupported", named.read_text()), ("applied", fixed), ("budget", nested_helper)):
            named.write_text(text)
            if outcome != "unsupported":
                named.with_suffix(".expected").write_bytes(b"31\n5\n31\n4\n")
            limit_report = Path(tmp) / f"summary-{outcome}.tsv"
            body(named, "first", WITCHY_NATIVE_OPT_BUDGET="2", WITCHY_NATIVE_OPT_REPORT=str(limit_report))
            with limit_report.open() as stream:
                rows = [r for r in csv.DictReader(stream, delimiter="\t") if r["pass"] == "conditions"
                        and r["stage"] == "summary" and r["instance_key"].startswith("above@")]
            assert len(rows) == 1 and rows[0]["visits"] == "1" and rows[0]["status"] == outcome, rows
        # Reuse the same total forwarding proof as a byte reduction
        # when specialization hides a parameter of the outer predicate.
        forwarded = fixed.replace("U8.to_u64(", "convert(").replace("fn above", """fn convert(z: U8) -> U64:
    let value = U8.to_u64(z)
    return value

fn above""")
        named.write_text(forwarded)
        for name in ("first", "count"):
            assert_scan(body(named, name), name)
            assert "load.i8x16" not in body(named, name, WITCHY_NATIVE_OPT_DISABLE="widen")
        named.write_text(forwarded.replace("return value", "return value % 255"))
        named.with_suffix(".expected").write_bytes(b"65\n4\n65\n3\n")
        assert "load.i8x16" not in body(named, "first")
        # Inlining both widenings exposes a reversed byte comparison.
        # Feed the relation back into typed scans without copying CLIF.
        late = Path(tmp) / "late-condition.wy"
        wrappers = """fn widen(x: U8) -> U64:
    return U8.to_u64(x)

fn above(a: U8, b: U8) -> Bool:
    return widen(b) < widen(a)

"""
        indirect = direct.replace("fn first", wrappers + "fn first").replace(
            "bytes[i] == needle", "above(bytes[i], needle)")
        late.write_text(indirect)
        late.with_suffix(".expected").write_bytes(b"65\n4\n31\n5\n")
        for name in ("first", "count"):
            assert_scan(body(late, name), name)
            assert "load.i8x16" not in body(late, name, WITCHY_NATIVE_OPT_DISABLE="lateconditions")
        assert "load.i8x16" not in body(late, "count", **isolated)
        # A tiny helper still needs scalar cleanup before publication.
        identity = indirect.replace(wrappers, helper.replace("y < other", "y < (other | 0)"))
        late.write_text(identity)
        for name in ("first", "count"):
            assert_scan(body(late, name), name)
            assert "load.i8x16" not in body(late, name, WITCHY_NATIVE_OPT_DISABLE="joined")
        # Merging the fallthrough return exposes a selected Boolean.
        selected = identity.replace("return y < (other | 0)",
                                    "if y < (other | 0):\n        return true\n    return false")
        late.write_text(selected)
        assert_scan(body(late, "first"), "first")
        assert "load.i8x16" not in body(late, "first", WITCHY_NATIVE_OPT_DISABLE="selects")
        late.write_text(selected.replace("return true\n    return false", "return false\n    return true"))
        late.with_suffix(".expected").write_bytes(b"0\n69\n0\n66\n")
        assert_scan(body(late, "count"), "count")
        late.write_text(identity.replace("other | 0", "other | 1"))
        late.with_suffix(".expected").write_bytes(b"65\n4\n31\n68\n")
        assert "load.i8x16" not in body(late, "count")
        late.with_suffix(".expected").write_bytes(b"65\n4\n31\n5\n")
        # A non-leaf dependency must be available before the predicate,
        # even when both loops use it. Keep its two calls under opt-out.
        nested = indirect.replace("fn widen(", "fn widened(").replace(
            "fn above(", "fn widen(x: U8) -> U64:\n    return widened(x)\n\nfn above(")
        late.write_text(nested)
        for name in ("first", "count"):
            assert_scan(body(late, name), name)
            assert "load.i8x16" not in body(late, name, WITCHY_NATIVE_OPT_DISABLE="dependencies")
        for limit, outcome in ((7, "budget"), (10, "budget"), (11, "applied")):
            limited = Path(tmp) / f"dependency-{limit}.tsv"
            body(late, "count", WITCHY_NATIVE_OPT_REPORT=str(limited), WITCHY_NATIVE_OPT_BUDGET=str(limit))
            with limited.open() as stream:
                row, = (r for r in csv.DictReader(stream, delimiter="\t") if r["pass"] == "dependencies")
            assert row["status"] == outcome and int(row["visits"]) == limit, row
        # A relation exposed by inlining can simplify another helper
        # even when its short-circuit join survives in the lowered body.
        compound = Path(tmp) / "compound-condition.wy"
        joined = nested.replace("if above(", "if meets(").replace(
            "fn first", "fn meets(a: U8, b: U8) -> Bool:\n    return above(a, b) || a == b\n\nfn first")
        compound.write_text(joined)
        compound.with_suffix(".expected").write_bytes(b"31\n6\n31\n68\n")
        for name in ("first", "count"):
            assert_scan(body(compound, name), name)
            assert "load.i8x16" not in body(compound, name, WITCHY_NATIVE_OPT_DISABLE="revisitconditions")
        # The wrapper fits the remaining work even below the per-body ceiling.
        limited = Path(tmp) / "typed-revisit.tsv"
        body(compound, "count", WITCHY_NATIVE_OPT_REPORT=str(limited), WITCHY_NATIVE_OPT_BUDGET="50")
        with limited.open() as stream:
            row, = (r for r in csv.DictReader(stream, delimiter="\t")
                    if r["pass"] == "conditions" and r["stage"] == "post-inline"
                    and r["instance_key"].startswith("meets@"))
        assert row["status"] == "applied" and row["visits"] == "4" and "typed-revisit=true" in row["decisions"], row
        # A shared widening dependency does not consume the published relation.
        separate = Path(tmp) / "predicate-consumers.wy"
        separate.write_text(joined.replace("fn meets", """fn unrelated(a: U8, b: U8) -> Bool:
    return widen(a) + 1 < widen(b)

fn meets""").replace("    values[63] = 7", """    values[63] = 7
    if unrelated(values[0], values[31]):
        console.print_int(1)
    if unrelated(values[31], values[0]):
        console.print_int(2)"""))
        separate.with_suffix(".expected").write_bytes(b"1\n31\n6\n31\n68\n")
        report = separate.with_suffix(".tsv")
        assert_scan(body(separate, "count", WITCHY_NATIVE_OPT_REPORT=str(report)), "count")
        def predicate_rows(trace):
            with trace.open() as stream:
                return {r["instance_key"].split("@")[0]: r for r in csv.DictReader(stream, delimiter="\t")
                        if r["pass"] == "conditions" and r["stage"] == "post-inline"}
        retries = predicate_rows(report)
        details = retries["meets"]["decisions"]
        assert "typed-revisit=true" in details and "lowered=size" in details, retries
        assert "lowered-visits=0,typed-visits=4" in details, retries
        assert f"callee={retries['above']['instance']}:found" in details, retries
        assert "typed-revisit=false" in retries["unrelated"]["decisions"], retries
        # An unavailable second relation must remain visible even after a successful lookup.
        separate.write_text(separate.read_text().replace("above(a, b) || a == b", "above(a, b) || unrelated(a, b)"))
        separate.with_suffix(".expected").write_bytes(b"1\n0\n67\n0\n5\n")
        missing = separate.with_suffix(".missing.tsv")
        assert "load.i8x16" not in body(separate, "count", WITCHY_NATIVE_OPT_REPORT=str(missing))
        retries = predicate_rows(missing)
        assert retries["meets"]["status"] == "unsupported", retries
        assert f"callee={retries['unrelated']['instance']}:missing" in retries["meets"]["decisions"], retries
        # A partial operation remains observable on the second arm.
        compound.write_text(joined.replace("|| a == b", "|| 10 / widen(a) == widen(b)"))
        traps = []
        for mode in ("off", "on"):
            run(compiler, "build", compound, "-o", exe, "--target=native", "--profile=release",
                WITCHY_NATIVE_OPT=mode)
            result = subprocess.run([exe, "--output"], capture_output=True, timeout=10)
            traps.append((result.returncode, result.stdout, result.stderr))
        assert traps[0] == traps[1] and traps[0][0] < 0 and not traps[0][1], traps
        # A cycle is never itself evidence for eliminating a call.
        late.write_text(nested.replace("    return widened(x)",
            "    if x == 255:\n        return widen(x)\n    return widened(x)"))
        assert "load.i8x16" not in body(late, "count")
        # The same comparison with an observable failing operation must
        # retain its ordinary execution even when the result is unused.
        late.write_text(indirect.replace("    return widen(b)", "    let _ = 10 / widen(a)\n    return widen(b)"))
        failures = []
        for mode in ("off", "on"):
            run(compiler, "build", late, "-o", exe, "--target=native", "--profile=release",
                WITCHY_NATIVE_OPT=mode)
            result = subprocess.run([exe, "--output"], capture_output=True, timeout=10)
            failures.append((result.returncode, result.stdout, result.stderr))
        assert failures[0] == failures[1] and failures[0][0] < 0, failures

        tables = Path(tmp) / "scan-tables.wy"
        helpers = """fn invert(a: Bool) -> Bool:
    if a:
        return false
    return true

fn either(a: Bool, b: Bool) -> Bool:
    if a:
        return true
    return b

fn same_key(a: U8, b: U8) -> Bool:
    return invert(either(a < b, b < a))

fn keep(a: Bool, b: Bool) -> Bool:
    return a

"""
        program = direct.replace("fn first", helpers + "fn first")
        equality = "bytes[i] == needle"
        composed = "invert(either(bytes[i] < needle, bytes[i] > needle))"
        program = program.replace(equality, "same_key(bytes[i], needle)", 1).replace(equality, composed)
        tables.write_text(program)
        tables.with_suffix(".expected").write_bytes(scan.with_suffix(".expected").read_bytes())
        for name in ("first", "count"):
            assert_scan(body(tables, name, **isolated), name)
            assert "load.i8x16" not in body(tables, name, WITCHY_NATIVE_OPT_DISABLE="conditions", **isolated)
        for limit in ("0", "1", "4096"):
            report = Path(tmp) / f"conditions-{limit}.tsv"
            options = dict(isolated, WITCHY_NATIVE_OPT_BUDGET=limit)
            code = body(tables, "first", **options, WITCHY_NATIVE_OPT_REPORT=str(report))
            with report.open() as stream:
                rows = [r for r in csv.DictReader(stream, delimiter="\t") if r["pass"] == "conditions"]
            assert rows and sum(int(r["visits"]) for r in rows) <= int(limit), rows
            if limit == "4096":
                assert_scan(code, "first")
                assert any("summary=boolean" in r["decisions"] for r in rows), rows
                assert any("summary=relation" in r["decisions"] for r in rows), rows
            else:
                assert any(r["status"] == "budget" for r in rows), rows
                assert "load.i8x16" not in code, code
            binary = Path(exe).read_bytes()
            body(tables, "first", **options)
            assert Path(exe).read_bytes() == binary
        # The ignored argument can fail and must still be evaluated.
        tables.write_text(program.replace(composed, "keep(bytes[i] == needle, 31 / initial == 1)"))
        assert "load.i8x16" not in body(tables, "count", **isolated)

        # A constant discards the checked arm in the helper. The range
        # endpoint is copied before the loop and guards the visible index.
        guarded = Path(tmp) / "scan-guards.wy"
        program = """import console

fn matches_key(a: U8, b: U8) -> Bool:
    let enabled = true
    let mut key = a
    if enabled:
        key = b
    else:
        key = a + 1
    return a == key

fn count(data: &[U8], stop: U64, key: U8) -> U64:
    let mut n: U64 = 0
    for i in 0..stop:
        if i < stop && matches_key(data[i], key):
            n += 1
    return n

fn sum(data: &[U8], stop: U64, key: U8) -> U64:
    let mut n: U64 = 0
    for i in 0..stop:
        if stop <= i:
            return 999
        else:
            if matches_key(data[i], key) && i != stop:
                n += U8.to_u64(data[i])
    return n

fn first(data: &[U8], stop: U64, key: U8) -> U64:
    let mut i: U64 = 0
    while i < stop:
        if i >= stop || matches_key(data[i], key):
            return i
        i += 1
    return stop

fn main(console: Console<Write>):
    let mut data: [U8; 65] = [255; 65]
    data[31] = 7
    data[63] = 7
    console.print_int(first(data.slice(), 65, 7))
    console.print_int(count(data.slice(), 65, 255))
    console.print_int(sum(data.slice(), 65, 7))
"""
        guarded.write_text(program)
        guarded.with_suffix(".expected").write_bytes(b"31\n63\n14\n")
        for name in ("first", "count", "sum"):
            assert "load.i8x16" in body(guarded, name, **isolated)
            assert "load.i8x16" not in body(guarded, name, WITCHY_NATIVE_OPT_DISABLE="conditions", **isolated)

        # Compound guards use the loop relation in source order. The
        # overflowing expression is unreachable only on the right.
        compound = program.replace("i < stop &&", "(!(stop <= i) || stop + 1 == i) &&") \
                          .replace("if stop <= i:", "if !(i < stop && stop != i):") \
                          .replace("i >= stop ||", "(i >= stop && stop + 1 == i) ||")
        guarded.write_text(compound)
        for name in ("first", "count", "sum"):
            assert "load.i8x16" in body(guarded, name, **isolated)
            assert "load.i8x16" not in body(guarded, name, WITCHY_NATIVE_OPT_DISABLE="conditions", **isolated)
        guarded.write_text(compound.replace("!(stop <= i) || stop + 1 == i", "stop + 1 == i || !(stop <= i)"))
        assert "load.i8x16" not in body(guarded, "count", **isolated)

        # A different endpoint or a changing accumulator cannot supply
        # the loop test, even if the initial SSA values agree.
        guarded.write_text(program.replace("i < stop &&", "i < 32 &&"))
        guarded.with_suffix(".expected").write_bytes(b"31\n31\n14\n")
        assert "load.i8x16" not in body(guarded, "count", **isolated)
        guarded.write_text(program.replace("let mut n: U64 = 0", "let mut n = stop", 1)
                           .replace("i < stop &&", "i < n &&"))
        guarded.with_suffix(".expected").write_bytes(b"31\n128\n14\n")
        assert "load.i8x16" not in body(guarded, "count", **isolated)

        # The remaining length is a conservative count bound. Sparse
        # matches can reach the exact maximum through scalar fallback.
        scan.write_text(direct.split("fn main(")[0] + """fn main(console: Console<Write>):
    let mut values: [U8; 65] = [0; 65]
    values[31] = 7
    values[63] = 7
    console.print_int(count(values.slice(), 7, 18446744073709551613))
    console.print_int(count(values.slice(), 9, 18446744073709551615))
    console.print_int(count(values.slice(), 0, 18446744073709551550))
""")
        scan.with_suffix(".expected").write_text(f"{2**64 - 1}\n{2**64 - 1}\n{2**64 - 3}\n")
        ir = body(scan, "count", **isolated)
        chunk = next(block for block in ir.split("\nblock") if "load.i8x16" in block)
        header = chunk.split("(")[0]
        assert f"block{header}(" in chunk and "bnot" not in chunk, chunk
        scan.with_suffix(".expected").write_bytes(b"31\n6\n65\n66\n")
        explicit = direct.replace("i < bytes.len()", "bytes.len() > i").replace(
            "i += 1", "i = i + 1").replace("total += 1", "total = 1 + total")
        scan.write_text(explicit)
        assert_scan(body(scan, "count", **isolated), "count")
        assert_scan(body(scan, "first", **isolated), "first")
        for switch in ("canonical", "compositional"):
            assert "load.i8x16" not in body(scan, "count", WITCHY_NATIVE_OPT_DISABLE=switch, **isolated)
        scan.write_text(explicit.replace("i = i + 1", "i = i + 2"))
        scan.with_suffix(".expected").write_bytes(b"65\n4\n65\n36\n")
        assert "load.i8x16" not in body(scan, "count", **isolated)
        scan.with_suffix(".expected").write_bytes(b"31\n6\n65\n66\n")
        # The lane reduction costs four extra CLIF instructions. Keep
        # a vectorized leaf inlineable when the caller repeats the count.
        repeated = direct.replace("fn main(", """fn repeat(bytes: &[U8], target: U8, times: U64) -> U64:
    let mut result: U64 = 0
    for j in 0..times:
        result += count(bytes, target, 0)
    return result

fn main(""").replace("count(values.slice(), 7, 4)", "repeat(values.slice(), 7, 3)").replace(
            "count(values.slice(), 0, 3)", "repeat(values.slice(), 0, 1) + 3")
        scan.write_text(repeated)
        code = body(scan, "repeat")
        assert_scan(code, "count")
        assert "call " not in code, code
        scan.write_text(direct)
        helper = direct.replace("fn first(", """fn same(left: U8, right: U8) -> Bool:
    return left == right

fn first(""").replace("bytes[i] == needle", "same(bytes[i], needle)")
        scan.write_text(helper)
        for name in ("first", "count"):
            ir = body(scan, name, **isolated)
            assert_scan(ir, name)
        for switch in ("predicates", "compositional"):
            assert "load.i8x16" not in body(scan, "count", WITCHY_NATIVE_OPT_DISABLE=switch)
        compound = direct.replace("bytes[i] == needle", "bytes[i] <= needle && needle <= bytes[i]")
        wrapped = helper.replace("fn same(", """fn at_most(x: U8, y: U8) -> Bool:
    return y >= x

fn same(""").replace("return left == right", """let low = at_most(left, right)
    let copy = right
    return low && at_most(copy, left)""")
        methods = direct.replace("fn first(", """trait Matches:
    fn matches(self: Self, other: Self) -> Bool

impl Matches for U8:
    fn matches(self: U8, other: U8) -> Bool:
        return other == self

fn same<T: Matches>(a: T, b: T) -> Bool:
    return a.matches(b)

fn first(""")
        generic = methods.replace("bytes[i] == needle", "same(bytes[i], needle)")
        method = methods.replace("bytes[i] == needle", "bytes[i].matches(needle)")
        guarded = helper.replace("return left == right", """if left < right:
        return false
    if right < left:
        return false
    return true""")
        nested = helper.replace("return left == right", """if left <= right:
        let copy = right
        if copy > left:
            return false
        else:
            return true
    return false""")
        unreachable = guarded.replace("    return true", """    if left != right:
        return left + 1 == right
    return true""")
        joined = helper.replace("return left == right", """let mut keep = false
    if left <= right:
        keep = right <= left
    if keep:
        if left != right:
            return left + 1 == right
    return keep""")
        split = helper.replace("return left == right", """let mut reject = true
    if left < right:
        return false
    else:
        if left > right:
            reject = true
        else:
            reject = false
    return !reject""")
        disjunction = helper.replace("return left == right", """if left != right:
        return false
    return left == right || left + 1 == right""")
        conjunction = helper.replace("return left == right", """let low = left <= right
    return low && (right <= left || (left >= right && left + 1 == right))""")
        direct_paths = direct.replace("bytes[i] == needle",
            "bytes[i] <= needle && (needle <= bytes[i] || (bytes[i] >= needle && bytes[i] + 1 == needle))")
        for variant in (compound, wrapped, generic, method, guarded, nested, unreachable,
                        joined, split, disjunction, conjunction, direct_paths):
            scan.write_text(variant)
            assert_scan(body(scan, "count", **isolated), "count")
            assert "load.i8x16" not in body(scan, "count", WITCHY_NATIVE_OPT_DISABLE="conditions", **isolated)
        # One live ordering reaching the checked operand blocks the whole rewrite.
        for variant in (disjunction.replace("left == right ||", "left < right ||").replace(
                "left + 1 == right", "left + 1 == right + 1"),
                conjunction.replace("left >= right &&", "left <= right &&").replace(
                "left + 1 == right", "left + 1 == right + 1")):
            scan.write_text(variant)
            assert "load.i8x16" not in body(scan, "count", **isolated)
        # Reversing the guard makes the checked expression reachable.
        scan.write_text(joined.replace("if left != right:", "if left == right:").replace(
            "return left + 1 == right", "return left + 1 == right + 1"))
        assert "load.i8x16" not in body(scan, "count", **isolated)
        # A reachable arm can fail even when these inputs never overflow.
        scan.write_text(guarded.replace("    return true", "    return left + 1 == right + 1"))
        assert "load.i8x16" not in body(scan, "count", **isolated)
        # Even an unused local must keep its original checked evaluation.
        scan.write_text(wrapped.replace("let copy = right", "let _ = right + 1\n    let copy = right"))
        assert "load.i8x16" not in body(scan, "count", **isolated)
        # A checked expression with the same result on these inputs can trap.
        scan.write_text(helper.replace("return left == right",
                                       "return left + 1 == right + 1"))
        assert "load.i8x16" not in body(scan, "count", **isolated)
        scan.write_text(direct)
        # Conditional updates to another live value invalidate the scan.
        scan.write_text(scan.read_text().replace("total += 1", "total += 1\n            total += i"))
        scan.with_suffix(".expected").write_text(f"31\n100\n65\n{66 + sum(range(65)) - 94}\n")
        assert "load.i8x16" not in body(scan, "count", **isolated)


def check_text():
    pipeline = Path(tmp) / "text.wy"
    pipeline.write_text("""import console
import iter

fn digits(data: &[U8], offset: U64, ceiling: U64) -> U64:
    let mut total: U64 = 0
    for value in filter(map(0..data.len(), fn(i: U64) -> U64: U8.to_u64(data[i]) + offset), fn(n: U64) -> Bool: n >= 48 && n <= ceiling):
        total += value - 48
    return total

fn main(console: Console<Write>):
    let row: [U8; 8] = [99, 49, 44, 50, 51, 46, 57, 10]
    console.print_int(digits(row.slice(), 0, 57))
    console.print_int(digits(row.slice(), 1, 56))
    let long: [U8; 32] = [57; 32]
    console.print_int(digits(long.slice(), 0, 57))
""")
    pipeline.with_suffix(".expected").write_text('15\n9\n288\n')
    fast = body(pipeline, "digits")
    slow = body(pipeline, "digits", WITCHY_NATIVE_OPT_DISABLE="captures")
    assert "load.i64" in slow and "store " in slow, slow
    assert all(op not in fast for op in ("load.i64", "store ", "call ")), fast
    assert fast.count("load.i8 ") == 1 and fast.count("load.i8x16 ") == 1, fast
    assert "iadd_pairwise" in fast and "trapnz" in fast, fast
    # Isolate dispatch cleanup from the additional vector prefix.
    scalar = body(pipeline, "digits", WITCHY_NATIVE_OPT_DISABLE="stream")
    assert scalar.count("load.i8 ") == 1 and "load.i8x16" not in scalar, scalar
    assert all(op not in scalar for op in ("load.i64", "store ", "call ")), scalar
    dispatch = body(pipeline, "digits", WITCHY_NATIVE_OPT_DISABLE="edges,stream")
    assert dispatch.count("brif ") >= scalar.count("brif ") + 2, dispatch
    assert "trap user1" not in dispatch
    isolated_dispatch = body(pipeline, "digits", WITCHY_NATIVE_OPT_DISABLE="edges,stream,linear")
    assert "trap user1" in isolated_dispatch and "trap user1" not in fast and "trap user1" not in scalar
    assert "trapnz" in scalar, scalar


def assert_capture_storage(pipeline, name):
    # Without capture specialization there are two distinct closure
    # slots. Stack regions let Cranelift recover their values across
    # stores. Isolate both passes and keep the full no-storage check.
    disabled = dict(WITCHY_NATIVE_OPT_DISABLE="captures")
    slow = body(pipeline, name, WITCHY_NATIVE_ALIAS="0", **disabled)
    forwarded = body(pipeline, name, **disabled)
    fast = body(pipeline, name)
    assert "load.i64" in slow and "store " in slow, slow
    assert "load.i64" not in forwarded and "store " in forwarded, forwarded
    assert all(op not in fast for op in ("load.i64", "store ", "call ")), fast


def check_fold():
    pipeline = Path(tmp) / "fold.wy"
    pipeline.write_text("""import console
import iter

fn fold(start: U64, stop: U64, factor: U64, limit: U64) -> U64:
    let mut total: U64 = 0
    for item in filter(map(start..stop, fn(n: U64) -> U64: n * factor), fn(v: U64) -> Bool: v > limit):
        total += item
    return total

fn main(console: Console<Write>):
    console.print_int(fold(3, 19, 7, 41))
    console.print_int(fold(0, 0, 0, 0))
""")
    pipeline.with_suffix(".expected").write_text('1092\n0\n')
    assert_capture_storage(pipeline, "fold")


def check_early():
    pipeline = Path(tmp) / "early.wy"
    pipeline.write_text("""import console
import iter

fn pick(start: U64, stop: U64, by: U64, min: U64) -> U64:
    for value in filter(map(start..stop, fn(n: U64) -> U64: 40 / (by - n)), fn(v: U64) -> Bool: v > min):
        return value
    return 0

fn main(console: Console<Write>):
    console.print_int(pick(0, 10, 3, 15))
    console.print_int(pick(2, 2, 0, 0))
""")
    pipeline.with_suffix(".expected").write_text('20\n0\n')
    assert_capture_storage(pipeline, "pick")


def check_pairs():
    pairs = Path(tmp) / "pairs.wy"
    pairs.write_text("""import console

type Point:
    x: F64
    y: F64

type Words:
    low: U64
    high: U64

fn affine(p: Point, scale: Point, bias: Point) -> Point:
    return Point(p.x * scale.x + bias.x, p.y * scale.y + bias.y)

fn divide(p: Point, q: Point) -> Point:
    return Point(p.x / q.x, p.y / q.y)

fn cross(p: Point, q: Point) -> Point:
    return Point(p.x - q.y, p.y - q.x)

fn mix(a: Words, b: Words) -> Words:
    return Words(U64.wrapping_add(a.low, b.low), U64.wrapping_add(a.high, b.high))

fn main(console: Console<Write>):
    let rounded = affine(Point(1.0000000000000002, 0.0), Point(0.9999999999999999, -1.0), Point(-1.0, -0.0))
    console.print_int(F64.bits(rounded.x))
    console.print_int(F64.bits(rounded.y))
    let special = divide(Point(0.0, -1.0), Point(0.0, 0.0))
    console.print_int(F64.bits(special.x))
    console.print_int(F64.bits(special.y))
    let swapped = cross(Point(3.0, 4.0), Point(5.0, 7.0))
    console.print_int(F64.bits(swapped.x))
    console.print_int(F64.bits(swapped.y))
    let sum = mix(Words(18446744073709551615, 3), Words(2, 5))
    console.print_int(sum.low)
    console.print_int(sum.high)
""")
    pairs.with_suffix(".expected").write_text("".join(f"{n}\n" for n in (
        0, 1 << 63, 0x7ff8000000000000, 0xfff0000000000000,
        0xc010000000000000, 0xbff0000000000000, 1, 8)))
    for fn, op in [("affine", "fmul"), ("divide", "fdiv"), ("mix", "iadd")]:
        ir, sites = reported_body(pairs, fn, "pairs", "lower", **isolated)
        assert f":packed({2 if fn == 'affine' else 1})" in sites, sites
        assert ir.count(" = " + op + " ") == 1 and "extractlane" not in ir and "fma" not in ir, ir
        ir = body(pairs, fn, WITCHY_NATIVE_OPT_DISABLE="pairs", **isolated)
        assert ir.count(" = " + op + " ") == 2 and "extractlane" in ir, ir
    cross, sites = reported_body(pairs, "cross", "pairs", "lower", **isolated)
    assert cross.count(" = fsub ") == 2 and ":incompatible" in sites, sites


def check_vector_helpers():
    if not (arm_counts and sys.platform == "darwin"):
        return
    src = Path(tmp) / "vector-helpers.wy"
    src.write_text("""import console
import simd

fn right(x: U8x16) -> U8x16:
    return x.shift_right(3)

fn left(x: U8x16) -> U8x16:
    return x.shift_left(2)

fn across(x: U8x16) -> U8x16:
    return U8x16((x.low << 3) & 0xfff8fff8fff8fff8, (x.high << 3) & 0xfff8fff8fff8fff8)

fn word(v: U64, k: U64) -> U64:
    return (((v << 9) & 0xff00ff00ff00ff00) | ((v >> 6) & 0x00ff00ff00ff00ff)) ^ (~k)

fn mix(x: U8x16, k: U8x16) -> U8x16:
    let lo = word(x.low, k.low)
    let hi = word(x.high, k.high)
    return U8x16(lo, hi)

fn cross(x: U8x16, k: U8x16) -> U8x16:
    return U8x16((x.low >> 3) | k.high, (x.high >> 3) | k.low)

fn different(x: U8x16) -> U8x16:
    return U8x16(x.low >> 3, x.high >> 5)

fn clipped(x: U8x16) -> U8x16:
    return U8x16((x.low >> 5) & 0x070707070707070f, (x.high >> 5) & 0x070707070707070f)

fn interleaved(x: U8x16) -> U64:
    let pair = U64.packed_swizzle_8_pair(x.low, x.high, 0x1f03020108070900, 0x0f0d0b0907050301)
    return pair.first ^ pair.second

fn painted(x: U8x16, n: U64) -> U64:
    let mask = U64.wrapping_mul(n & 255, 0x0101010101010101)
    return U64.packed_xor_8_pair(x.low, x.high, mask, mask).first

fn carried(x: U8x16, n: U64) -> U64:
    let mask = U64.wrapping_mul(n, 0x0101010101010101)
    return U64.packed_xor_8_pair(x.low, x.high, mask, mask).first

fn main(console: Console<Write>):
    let x = U8x16(2455979432135829945, 1748797329344095521)
    let k = U8x16(13975688213982752873, 1579929347582451611)
    console.print_int(right(x).low)
    console.print_int(left(x).high)
    console.print_int(across(x).low)
    console.print_int(mix(x, k).high)
    console.print_int(cross(x, k).low)
    console.print_int(different(x).high)
    console.print_int(clipped(x).low)
    console.print_int(interleaved(x))
    console.print_int(painted(x, k.high))
    console.print_int(carried(x, k.high))
""")
    x, y, k = 2455979432135829945, 1748797329344095521, 1579929347582451611
    ones = (1 << 64) - 1
    right = int.from_bytes(bytes(b >> 3 for b in x.to_bytes(8, "little")), "little")
    left = int.from_bytes(bytes((b << 2) & 255 for b in y.to_bytes(8, "little")), "little")
    mix = (((y << 9) & 0xff00ff00ff00ff00) | ((y >> 6) & 0x00ff00ff00ff00ff)) ^ (k ^ ones)
    lanes = x.to_bytes(8, "little") + y.to_bytes(8, "little")
    irregular = bytes(lanes[i] for i in [0, 9, 7, 8, 1, 2, 3]) + bytes(1)
    interleaved = int.from_bytes(irregular, "little") ^ int.from_bytes(lanes[1::2], "little")
    expected = "".join(f"{value}\n" for value in (
        right, left, (x << 3) & 0xfff8fff8fff8fff8, mix, (x >> 3) | k, y >> 5,
        (x >> 5) & 0x070707070707070f, interleaved,
        x ^ ((k & 255) * (ones // 255)), x ^ ((k * (ones // 255)) & ones))).encode()
    report = src.with_suffix(".tsv")
    code = inspected_functions(src, expected, WITCHY_NATIVE_OPT_REPORT=str(report))
    with report.open() as stream:
        rows = {(r["pass"], r["instance_key"].split("@")[0]): r
                for r in csv.DictReader(stream, delimiter="\t")}
    for name, op in (("right", "ushr.i8x16"), ("left", "ishl.i8x16"), ("across", "ishl.i16x8")):
        row = rows["pairbits", name]
        assert op in row["decisions"] and row["stage"] == "post-simplify", row
        assert "extractlane" not in code[name] and "call fn" not in code[name], code[name]
    assert "vector-wrapper" in rows["specialize", "right"]["decisions"]
    assert "logic.i64x2" in rows["pairbits", "mix"]["decisions"]
    assert "extractlane" not in code["mix"] and code["mix"].count(" = bxor ") == 1
    assert all(rows["pairbits", name]["status"] == "no-match" for name in ("cross", "different"))
    # Only one output word selects regular lanes. The other includes
    # an out-of-range byte. A multiplication with carries cannot splat.
    assert "unzip" in rows["pairbits", "interleaved"]["decisions"]
    assert "shuffle" in code["interleaved"] and "swizzle" in code["interleaved"]
    assert "broadcast" in rows["pairbits", "painted"]["decisions"]
    assert "broadcast" not in rows["pairbits", "carried"]["decisions"]
    # The low byte retains one bit from its neighbour. A word mask is legal,
    # a byte shift would give a different result.
    assert "ushr.i8x16" not in rows["pairbits", "clipped"]["decisions"]
    assert "call fn" in inspected_functions(src, expected, WITCHY_NATIVE_OPT_DISABLE="vectorwrappers")["right"]
    for options in (dict(WITCHY_NATIVE_OPT_DISABLE="pairbits"), dict(WITCHY_NATIVE_OPT_DISABLE="pairs"),
                    dict(WITCHY_NATIVE_OPT_BUDGET="1"), dict(WITCHY_NATIVE_CHECKED="1")):
        scalar = inspected_functions(src, expected, **options)
        assert "extractlane" in scalar["across"] and "extractlane" in scalar["mix"]


def check_divide_folds():
    import struct

    source = Path(tmp) / "folds.wy"
    source.write_text("""import console

type Scores:
    left: F64
    right: F64

type Output:
    a: U64
    b: U64

fn ratios(data: &[F64], seed: F64) -> Output:
    let mut sums = Scores(seed, -0.0)
    for i in 0..data.len():
        let x = data[i]
        let gains = Scores(x, x)
        let count = U64.wrapping_add(i, 5)
        let width = U64.wrapping_mul(count, count)
        let next = U64.wrapping_add(width, count)
        let scales = Scores(F64.from_u64(width), F64.from_u64(next))
        sums = Scores(sums.left + gains.left / scales.left,
            sums.right + gains.right / scales.right)
    return Output(F64.bits(sums.left), F64.bits(sums.right))

fn quotient(a: Scores, b: Scores) -> Scores:
    return Scores(a.left / b.left, a.right / b.right)

fn difference(a: Scores, b: Scores) -> Scores:
    return Scores(a.left - b.left, a.right - b.right)

fn residuals(data: &[F64], seed: F64) -> Output:
    let mut sums = Scores(-0.0, seed)
    for i in 0..data.len():
        let x = data[i]
        let gains = Scores(x, x + 1.0)
        let count = U64.wrapping_add(i, 7)
        let width = U64.wrapping_mul(count, count)
        let volume = U64.wrapping_mul(width, count)
        let scales = Scores(F64.from_u64(volume), F64.from_u64(width))
        sums = difference(quotient(gains, scales), sums)
    return Output(F64.bits(sums.left), F64.bits(sums.right))

fn transfer(values: &[F64], seed: F64) -> Scores:
    let mut sums = Scores(seed, 0.5)
    for i in 0..values.len():
        let x = values[i]
        let nums = Scores(x, x)
        let count = U64.wrapping_add(i, 1)
        let next = U64.wrapping_add(count, 1)
        let dens = Scores(F64.from_u64(count), F64.from_u64(next))
        sums = Scores(sums.left + nums.left / dens.left,
            sums.right + nums.right / dens.right)
    return sums

fn simultaneous(data: &[F64], seed: F64) -> Output:
    let mut sums = Scores(seed, -0.0)
    for i in 0..data.len():
        let x = data[i]
        let nums = Scores(x, x)
        let dens = Scores(x + 1.0, x + 2.0)
        sums = Scores(sums.left + nums.left / dens.left,
            sums.right + nums.right / dens.right)
    return Output(F64.bits(sums.left), F64.bits(sums.right))

fn scaled(data: &[F64], divisor: Scores) -> Output:
    let mut sums = Scores(0.0, -0.0)
    for i in 0..data.len():
        let x = data[i]
        let gains = Scores(x, x + 1.0)
        sums = Scores(sums.left + gains.left / divisor.left,
            sums.right + gains.right / divisor.right)
    return Output(F64.bits(sums.left), F64.bits(sums.right))

fn main(out: Console<Write>):
    let items: [F64; 7] = [1.0, 3.0, 5.0, -0.5, -0.0, 0.5, 0.0000000000001]
    for i in 0..8:
        let chunk = items.slice().part(0, i)
        let a = ratios(chunk, 0.5)
        out.print_int(a.a)
        out.print_int(a.b)
        let b = residuals(chunk, -1.0)
        out.print_int(b.a)
        out.print_int(b.b)
        let result = transfer(chunk, 0.25)
        out.print_int(F64.bits(result.left))
        out.print_int(F64.bits(result.right))
        let c = scaled(chunk, Scores(0.25, 2.0))
        out.print_int(c.a)
        out.print_int(c.b)
        let d = simultaneous(chunk, 1.0)
        out.print_int(d.a)
        out.print_int(d.b)
""")
    # Compute both lanes independently. Every prefix includes the exact
    # original seed, including the sign of zero for the empty prefix.
    expected = []
    a, b, c, d = 0.5, -0.0, -0.0, -1.0
    e, f, g, h = 0.25, 0.5, 0.0, -0.0
    u, v = 1.0, -0.0
    for i, x in enumerate([None, 1.0, 3.0, 5.0, -0.5, -0.0, 0.5, 1e-13], start=-1):
        if x is not None:
            a += x / (i + 5)**2
            b += x / ((i + 5) * (i + 6))
            c = x / (i + 7)**3 - c
            d = (x + 1.0) / (i + 7)**2 - d
            e += x / (i + 1)
            f += x / (i + 2)
            g += x / 0.25
            h += (x + 1.0) / 2.0
            u += x / (x + 1.0)
            v += x / (x + 2.0)
        for value in (a, b, c, d, e, f, g, h, u, v):
            expected.append(str(struct.unpack("<Q", struct.pack("<d", value))[0]))
    output = ("\n".join(expected) + "\n").encode()
    for enabled in (True, False):
        report = Path(tmp) / f"folds-{enabled}.tsv"
        functions = inspected_functions(source, output, WITCHY_NATIVE_OPT_REPORT=str(report),
                                        WITCHY_NATIVE_OPT_DISABLE="" if enabled else "pairfolds")
        with report.open() as stream:
            sites = {row["instance_key"].split("@")[0] for row in csv.DictReader(stream, delimiter="\t")
                     if row["pass"] == "pairfolds" and "scalar-divide-fold" in row["decisions"]}
        selected = enabled and arm_counts and sys.platform == "darwin"
        # The caller inlines ratios and other folds. Its first eligible
        # recurrence splits too, within the one-per-function budget.
        assert sites == ({"ratios", "residuals", "main"} if selected else set()), sites
        if arm_counts or platform.machine() in ("x86_64", "AMD64"):
            for name in ("ratios", "residuals", "transfer", "scaled", "simultaneous"):
                # Keep SIMD for whole pairs, packed inputs and equal-depth divisors.
                count = 2 if name in sites else 1
                assert functions[name].count(" = fdiv") == count, functions[name]


def check_tail_calls():
    source = Path(tmp) / "recursion.wy"
    source.write_text("""import console

fn swap_left(n: U64, a: U64, b: U64) -> Result<U64, U64>:
    if n == 0:
        return Ok(a)
    if a == 0:
        return Err(b)
    return swap_left(n - 1, b, a)

fn suffix(items: &[U64], i: U64, seed: U64) -> U64:
    if i == items.len():
        return seed
    return items[i] + suffix(items, i + 1, seed)

fn visit(keys: &[U64], at: U64) -> U64:
    let left = keys[at]
    if left == 0:
        return 1
    return visit(keys, left) + visit(keys, left + 1)

fn record(trace: &mut [U64], x: U64) -> U64:
    if x == 0:
        return 1
    let before = record(trace, x - 1)
    let old = trace[0]
    trace[0] = old * 10 + x
    return before + x

fn main(out: Console<Write>):
    for i in 0..4:
        match swap_left(i, 7, 19):
            Ok(first):
                out.print_int(first)
            Err(other):
                out.print_int(other)
    let mut a: [U64; 5] = [0; 5]
    a[0] = 1
    a[1] = 3
    out.print_int(visit(a.slice(), 0))
    out.print_int(suffix(a.slice(), 0, 42))
    out.print_int(suffix(a.slice(), 1, 18446744073709551612))
    a[0] = 0
    out.print_int(record(a.slice_mut(), 4))
    out.print_int(a[0])
""")
    source.with_suffix(".expected").write_bytes(b"7\n19\n7\n19\n3\n46\n18446744073709551615\n11\n1234\n")
    for name in ("swap_left", "suffix", "visit"):
        code, decision = reported_body(source, name, "tailcalls", stage="pre-inline")
        assert ("=tail" if name == "swap_left" else "=checked-sum") in decision, decision
        assert code.count("call fn") == (1 if name == "visit" else 0), code
        assert "call fn" in body(source, name, WITCHY_NATIVE_OPT_DISABLE="tailcalls")
    for opts in ({"WITCHY_NATIVE_OPT_DISABLE": "recursion"}, {"WITCHY_NATIVE_OPT_BUDGET": "1"},
                 {"WITCHY_NATIVE_INLINING": "baseline"}, {"WITCHY_NATIVE_OPT": "off"}):
        assert "call fn" in body(source, "suffix", **opts)
    assert "call fn" in body(source, "record")

    # An overflowing partial sum must not preempt the work at the deepest
    # invocation. Write more than the console buffer, then fail on unwind.
    source.write_text("""import console

fn mark(out: &Console<Write>):
    for i in 0..2000:
        out.line("reached the base")

fn deferred(out: &Console<Write>, remaining: U64, term: U64) -> U64:
    if remaining == 0:
        mark(out)
        return 0
    return term + deferred(out, remaining - 1, term)

fn main(out: Console<Write>):
    out.print_int(deferred(&out, 3, 9223372036854775808))
""")
    text = source.read_text()
    for base in (0, 1):
        # Both forms must defer overflow, including the saturating form
        # that is legal when every normal base result is positive.
        source.write_text(text.replace("        return 0", f"        return {base}"))
        failures = []
        for switch in ("", "tailcalls"):
            report = Path(tmp) / "deferred.tsv"
            run(compiler, "build", source, "-o", exe, "--target=native", "--profile=release",
                WITCHY_NATIVE_OPT_DISABLE=switch, WITCHY_NATIVE_OPT_REPORT=str(report))
            assert ("=checked-sum" in report.read_text()) == (not switch)
            report.unlink()
            result = subprocess.run([exe, "--output"], capture_output=True, timeout=10)
            assert result.returncode and result.stdout.startswith(b"reached the base\n"), result.returncode
            failures.append((result.returncode, result.stdout, result.stderr))
        assert failures[0] == failures[1]


def check_recursive_calls():
    # Short arithmetic tests may repeat at a non-leaf. A write before the
    # test has to execute once, even on paths that recurse again.
    source = Path(tmp) / "branching.wy"
    text = """import console

fn ways(n: U64) -> U64:
    if n < 2:
        return n
    return ways(n - 1) + ways(n - 2)

fn fill(a: &mut [U64], start: U64, n: U64, seed: U64):
    if n == 1:
        a[start] = seed
        return
    let half = n / 2
    fill(a, start, half, seed + 3)
    fill(a, start + half, n - half, seed * 2)

fn count(log: &mut [U64], depth: U64):
    log[0] += 1
    if depth > 0:
        count(log, depth - 1)
        count(log, depth - 1)
        return
    log[1] += 1

fn halve(n: U64) -> U64:
    if n == 0:
        return 0
    return 1 + halve(n / 2)

fn main(out: Console<Write>):
    let mut a: [U64; 5] = [0; 5]
    fill(a.slice_mut(), 0, 5, 11)
    for i in 0..5:
        out.print_int(a[i])
    out.print_int(ways(12))
    let mut log: [U64; 2] = [0; 2]
    count(log.slice_mut(), 5)
    out.print_int(log[0])
    out.print_int(log[1])
    out.print_int(halve(49))
"""
    source.write_text(text)
    source.with_suffix(".expected").write_bytes(b"17\n28\n25\n47\n88\n144\n63\n32\n6\n")
    for settings in ({}, {"WITCHY_NATIVE_OPT_DISABLE": "recursion"},
                     {"WITCHY_NATIVE_OPT_BUDGET": "1"}, {"WITCHY_NATIVE_INLINING": "baseline"}):
        report = source.with_suffix(".tsv")
        code = body(source, "count", WITCHY_NATIVE_OPT_REPORT=str(report), **settings)
        with report.open() as stream:
            events = {r["instance_key"].split("@")[0]: r for r in csv.DictReader(stream, delimiter="\t")
                      if r["pass"] == "specialize" and "recursive-" in r["decisions"]}
        report.unlink()
        if settings:
            assert not events, events
        else:
            assert set(events) == {"ways", "fill", "count"}, events
            for name, row in events.items():
                expected = "recursive-step" if name == "count" else "recursive-base"
                assert row["inlined"] == "2" and row["decisions"].count(expected) == 2, row
            assert code.count("call fn") == 4, code
    # A late failing leaf still traps before any output.
    source.write_text(text.replace("a.slice_mut(), 0, 5", "a.slice_mut(), 1, 5"))
    outcomes = []
    for switch in ("", "recursion"):
        run(compiler, "build", source, "-o", exe, "--target=native", "--profile=release",
            WITCHY_NATIVE_OPT_DISABLE=switch)
        result = subprocess.run([exe, "--output"], capture_output=True, timeout=10)
        assert result.returncode and not result.stdout, result
        outcomes.append(result.returncode)
    assert outcomes[0] == outcomes[1]


def check_choice():
    # Different callers need different arms. A changing loop flag
    # cannot use the first iteration's value on subsequent iterations.
    choice = Path(tmp) / "choice.wy"
    choice.write_text("""import console

fn adjust(x: U64, mode: U64, limit: U64) -> U64:
    if mode == 7:
        return x + 3
    let mut n = x
    for i in 0..limit:
        if n % 2 == 0:
            n = n / 2
        else:
            n = n * 3 + 1
        if n > 1000:
            n = (n + 3) / 4
        if n > 10000:
            return n
        if n == 1:
            return i
    return n

fn sum(n: U64, flag: U64) -> U64:
    let mut total: U64 = 0
    let fast = flag
    for i in 0..n:
        total += adjust(i, fast, 5)
    return total

fn oscillate(n: U64) -> U64:
    let mut mode: U64 = 7
    let mut total: U64 = 0
    for i in 0..n:
        total += adjust(i, mode, 0)
        mode = 15 - mode
    return total

fn main(console: Console<Write>):
    console.print_int(oscillate(4))
    console.print_int(sum(5, 7))
    console.print_int(adjust(25, 8, 7))
""")
    choice.with_suffix(".expected").write_bytes(b"12\n25\n44\n")
    selected = body(choice, "sum")
    assert "call fn" not in selected and "trapnz" in selected, selected
    for settings in ({"WITCHY_NATIVE_OPT_DISABLE": "specialize"}, isolated):
        assert "call fn" in body(choice, "sum", **settings)
    assert "call fn" in body(choice, "oscillate")
    # A nested copy of sum must also carry the known flag into its caller.
    nested = body(choice, "main")
    generic = body(choice, "main", WITCHY_NATIVE_OPT_DISABLE="specialize")
    assert nested.count("call fn") + 1 == generic.count("call fn"), nested

    # The two adjacent modes straddle the unsigned boundary. A changing
    # backedge must keep the generic call even with a constant first trip.
    choice.write_text(choice.read_text().replace("mode == 7", "mode < 8"))
    assert "call fn" not in body(choice, "sum")
    assert "call fn" in body(choice, "sum", WITCHY_NATIVE_OPT_DISABLE="relations")
    assert "call fn" in body(choice, "oscillate")

    # Site identities and decisions must survive a second build. Time
    # varies, but the same specialization sees the same call instructions.
    observations = []
    for run_index in range(2):
        trace = Path(tmp) / f"choice-{run_index}.tsv"
        body(choice, "sum", WITCHY_NATIVE_OPT_REPORT=str(trace))
        with trace.open() as stream:
            rows = list(csv.DictReader(stream, delimiter="\t"))
        assert all(row["instance_key"] and row["symbol"] and row["stage"] for row in rows)
        fields = ("requires", "reads", "writes", "invalidates", "charges", "consumers")
        assert all(None not in row and all(row[k] for k in fields) for row in rows)
        contracts = {row["pass"]: tuple(row[k] for k in fields) for row in rows}
        assert "flow" in contracts["guards"][3].split(",")
        assert "columns" in contracts["guards"][5].split(",")
        assert all(tuple(row[k] for k in fields) == contracts[row["pass"]] for row in rows)
        decisions = [(row["instance_key"], row["symbol"], row["decisions"])
                     for row in rows if row["pass"] == "specialize" and row["decisions"]]
        assert any("=applied" in events for _, _, events in decisions), decisions
        assert any("=unknown-" in events for _, _, events in decisions), decisions
        observations.append((decisions, exe.read_bytes()))
    assert observations[0] == observations[1]
    body(choice, "sum")
    assert exe.read_bytes() == observations[0][1]

    # A positive ceiling can still be smaller than the first callee.
    trace = Path(tmp) / "choice-limited.tsv"
    body(choice, "sum", WITCHY_NATIVE_OPT_REPORT=str(trace), WITCHY_NATIVE_OPT_BUDGET="32")
    with trace.open() as stream:
        limited = [row for row in csv.DictReader(stream, delimiter="\t")
                   if row["pass"] == "specialize" and "=work-limit" in row["decisions"]]
    assert limited
    for row in limited:
        assert row["status"] == "budget", row
        assert int(row["declined"]) == len(row["decisions"].split(",")), row

    # A checked prefix and a large cold arm exceed normal leaf admission.
    # Only the selected residual may inline, never the changing mode.
    enlarged = choice.read_text().replace(
        "if mode < 8:\n        return x + 3", "let next = x + 3\n    if mode < 8:\n        return next"
    ).replace("if n > 10000:\n            return n", "if n > 10000:\n            return n / 7")
    choice.write_text(enlarged)
    report = Path(tmp) / "large-leaf.tsv"
    chosen = body(choice, "sum", WITCHY_NATIVE_OPT_REPORT=str(report))
    assert "call fn" not in chosen and "trapnz" in chosen, chosen
    with report.open() as stream:
        events = {r["instance_key"].split("@")[0]: r["decisions"]
                  for r in csv.DictReader(stream, delimiter="\t") if r["pass"] == "specialize"}
    assert 64 < int(events["adjust"].split("leaf-reserve=")[1]) <= 128, events
    assert "=applied" in events["sum"] and "=unknown-" in events["oscillate"], events
    assert "call fn" in body(choice, "oscillate")
    for switch in ("specialize", "relations", "compositional"):
        assert "call fn" in body(choice, "sum", WITCHY_NATIVE_OPT_DISABLE=switch)
    assert "call fn" in body(choice, "sum", WITCHY_NATIVE_OPT_BUDGET="64")


def check_repeated_guards():
    repeated = Path(tmp) / "repeated.wy"
    repeated.write_text("""import console

fn classify(x: U64, limit: U64, extra: U64) -> U64:
    if x >= limit:
        return 4
    if extra == 0:
        return 5
    if limit > x:
        return 6
    return 7

fn cascade(x: U64, limit: U64) -> U64:
    if x < limit:
        if x < limit:
            return 1
    if x >= limit:
        return 2
    return 100 / x

fn live_join(x: U64, limit: U64, gate: Bool) -> U64:
    if x < limit:
        if gate:
            return 1
    if x >= limit:
        return 2
    return 100 / x

fn ordered(x: U64, limit: U64) -> U64:
    if x > limit:
        return 1
    if x == limit:
        return 2
    if limit > x:
        return 3
    return 70 / x

fn weak(x: U64, limit: U64) -> U64:
    if x > limit:
        return 1
    if limit > x:
        return 3
    return 70 / x

fn main(console: Console<Write>):
    console.print_int(classify(9, 7, 1))
    console.print_int(classify(3, 7, 0))
    console.print_int(classify(3, 7, 1))
    console.print_int(cascade(0, 3))
    console.print_int(cascade(0, 0))
    console.print_int(cascade(5, 3))
    console.print_int(live_join(0, 3, true))
    console.print_int(live_join(5, 3, true))
    console.print_int(live_join(5, 7, false))
    console.print_int(ordered(0, 18446744073709551615))
    console.print_int(ordered(18446744073709551615, 0))
    console.print_int(ordered(0, 0))
    console.print_int(weak(5, 5))
    console.print_int(weak(0, 1))
""")
    expected = b"4\n5\n6\n1\n2\n2\n1\n2\n20\n3\n1\n2\n14\n3\n"
    repeated.with_suffix(".expected").write_bytes(expected)
    # These five functions share the same source, options and output.
    # Inspect their bodies from one build with inlining disabled.
    bodies = inspected_functions(repeated, expected, **isolated)
    unreported = exe.read_bytes()
    for settings, defaults in (({}, body(repeated, "classify")), (isolated, bodies["classify"])):
        # Range dispatch also resolves this comparison. Require the
        # integrated result and then isolate the guard rewrite.
        fast = body(repeated, "classify", WITCHY_NATIVE_RANGES="no-dispatch", **settings)
        slow = body(repeated, "classify", WITCHY_NATIVE_RANGES="no-dispatch",
                    WITCHY_NATIVE_OPT_DISABLE="guards", **settings)
        assert defaults.count("brif") == fast.count("brif") == 1, (defaults, fast)
        assert fast.count("brif") + 1 == slow.count("brif"), (fast, slow)
    trace = Path(tmp) / "guard-sites.tsv"
    reported = inspected_functions(repeated, expected, **isolated, WITCHY_NATIVE_OPT_REPORT=str(trace))
    assert exe.read_bytes() == unreported
    assert reported == bodies
    cascade = bodies["cascade"]
    with trace.open() as stream:
        guards = [row for row in csv.DictReader(stream, delimiter="\t") if row["pass"] == "guards"]
    assert any(int(row["removed"]) for row in guards)
    for row in guards:
        committed = [event for event in row["decisions"].split(",")
                     if event.endswith(("=taken", "=fallthrough"))]
        assert all(event.startswith("inst") for event in committed), row
        assert len(committed) == int(row["removed"]), row
    assert cascade.count("brif") == 1 and "udiv" not in cascade, cascade
    assert "udiv" in body(repeated, "cascade", WITCHY_NATIVE_OPT_DISABLE="revisit", WITCHY_NATIVE_RANGES="no-dispatch", **isolated)
    assert "udiv" in bodies["live_join"]
    ordered = bodies["ordered"]
    assert "udiv" not in ordered and ordered.count("brif") == ordered.count("select ") == 1, ordered
    assert body(repeated, "ordered", WITCHY_NATIVE_OPT_DISABLE="selects", **isolated).count("brif") == 2
    assert "udiv" in body(repeated, "ordered", WITCHY_NATIVE_OPT_DISABLE="dominators", **isolated)
    assert "udiv" in bodies["weak"]

    # The unreachable arm supplies a conflicting argument until the guard
    # walk consults executable predecessors. Keep the live counterexample
    # and the value-numbering cases in the same non-inlined fixture.
    join = Path(tmp) / "refresh.wy"
    branch = """fn absent(x: U64, y: U64, limit: U64) -> U64:
    if x < limit:
        let mut selected = x
        if x - x != 0:
            selected = y
        if selected < limit:
            return 11
        return 22
    return 33
"""
    # These two inputs become equal without any change to control flow.
    # Checking addition also requires preserving the first overflow trap.
    equivalent = """fn same_bits(x: U64, y: U64, limit: U64) -> U64:
    let sum = x ^ y
    if sum < limit:
        let mut selected = sum
        if x < y:
            selected = y ^ x
        if selected < limit:
            return 11
        return 22
    return 33
"""
    join.write_text("\n".join([
        "import console\n",
        branch,
        branch.replace("absent", "present").replace("x - x != 0", "y != 0"),
        equivalent,
        equivalent.replace("same_bits", "same_sum").replace(" ^ ", " + "),
        equivalent.replace("same_bits", "different").replace("selected = y ^ x", "selected = (y ^ x) ^ 32"),
        """fn main(console: Console<Write>):
    for i in 0..32:
        console.print_int(absent(i, 32 - i, 16))
        console.print_int(present(i, 32 - i, 16))
        console.print_int(same_bits(i, 13 + i % 2, 29 + i % 3))
        console.print_int(same_sum(i, 13 + i % 2, 29 + i % 3))
        console.print_int(different(i, 13 + i % 2, 29 + i % 3))
"""]))
    answers = []
    for x in range(32):
        y, limit = 13 + x % 2, 29 + x % 3
        answers.extend((11 if x < 16 else 33, 22 if x < 16 else 33,
                       11 if x ^ y < limit else 33, 11 if x + y < limit else 33,
                       33 if x ^ y >= limit else 22 if x < y else 11))
    assert set(answers[4::5]) == {11, 22, 33}
    expected = "".join(f"{n}\n" for n in answers).encode()
    for disabled in ("", "dominators", "joined"):
        codes = inspected_functions(join, expected, **isolated, WITCHY_NATIVE_OPT_DISABLE=disabled)
        if disabled != "joined":
            code = codes["absent"]
            assert code.count("brif") + code.count("select ") == (2 if disabled else 1), code
        if disabled != "dominators":
            for name, tests in (("same_bits", 2), ("same_sum", 3)):
                code = codes[name]
                assert code.count("brif") + code.count("select ") == (tests if disabled else 1), code
            assert "trapnz" in codes["same_sum"], codes["same_sum"]


def check_ledger_calls():
    # Retain the call and its possible traps. Only an independent field
    # can survive this update through a mutable parameter.
    ledger = Path(tmp) / "ledger.wy"
    ledger.write_text("""import console

type Account:
    points: U64

fn credit(other: &mut Account, amount: U64) -> U64:
    let mut bonus = amount
    for i in 0..amount:
        if i % 2 == 1:
            bonus += i % 5
        else:
            bonus += i % 7
        if bonus > 100:
            bonus = bonus / 3
        if bonus % 9 == 0:
            bonus += 1
    other.points = other.points + bonus
    return other.points

fn audit(current: &Account, other: &mut Account, amount: U64) -> U64:
    let before = current.points
    let result = credit(other, amount)
    return before + result + current.points

fn update(current: &mut Account, amount: U64) -> U64:
    let before = current.points
    let result = credit(current, amount)
    return before + result + current.points

fn main(console: Console<Write>):
    let a = Account(3)
    let mut b = Account(7)
    console.print_int(audit(&a, &mut b, 5))
    console.print_int(update(&mut b, 2))
""")
    ledger.with_suffix(".expected").write_bytes(b"28\n72\n")
    stable = body(ledger, "audit")
    changed = body(ledger, "update")
    baseline = body(ledger, "audit", WITCHY_NATIVE_OPT_DISABLE="regions")
    assert "call fn" in stable and stable.count("load.i64") == 1, stable
    assert "call fn" in changed and changed.count("load.i64") == 2, changed
    assert baseline.count("load.i64") == 2, baseline


def check_account():
    # A discarded write should stop clobbering caller fields. An
    # adjacent reachable threshold must still invalidate the read.
    live = Path(tmp) / "live-writes.wy"
    live.write_text("""import console

type Account:
    points: U64
    reserve: U64

fn adjust(account: &mut Account, amount: U8):
    let n = U8.to_u64(amount)
    if (n & 15) > 15:
        account.reserve += 1
    account.points += n

fn audit(account: &mut Account, amount: U8) -> U64:
    let before = account.reserve
    adjust(account, amount)
    return before + account.reserve + account.points

fn main(console: Console<Write>):
    let mut row = Account(4, 20)
    console.print_int(audit(&mut row, 7))
    console.print_int(audit(&mut row, 255))
""")
    live.with_suffix(".expected").write_bytes(b"51\n306\n")
    for disabled in ("", "revisit", "fields"):
        ir = body(live, "audit", **isolated, WITCHY_NATIVE_OPT_DISABLE=disabled)
        assert "call fn" in ir and ir.count("load.i64") == (3 if disabled else 2), ir
    live.write_text(live.read_text().replace("> 15", "> 14"))
    live.with_suffix(".expected").write_bytes(b"51\n307\n")
    assert body(live, "audit", **isolated).count("load.i64") == 3

    account = Path(tmp) / "account.wy"
    account.write_text("""import console

type Account:
    points: U64
    reserve: U64
    epoch: U64

fn bump(account: &mut Account, n: U64):
    account.points += 20 / n
    if n > 2:
        account.epoch += 1

type Envelope:
    prefix: U64
    row: Account

fn delegate(account: &mut Envelope, n: U64):
    bump(&mut account.row, n)

fn readback(account: &mut Envelope, n: U64) -> U64:
    let a = account.row.reserve
    let b = account.row.epoch
    let c = account.row.points
    delegate(account, n)
    return a + account.row.reserve + b + account.row.epoch + c + account.row.points

fn main(console: Console<Write>):
    let mut row = Envelope(44, Account(3, 9, 7))
    console.print_int(readback(&mut row, 2))
    console.print_int(readback(&mut row, 4))
""")
    account.with_suffix(".expected").write_bytes(b"48\n64\n")
    for disabled in ("", "fields", "regions"):
        ir = body(account, "readback", WITCHY_NATIVE_INLINING="off",
                  WITCHY_NATIVE_OPT_DISABLE=disabled)
        assert "call fn" in ir and ir.count("load.i64") == (6 if disabled else 5), ir
    # A possible write on just one path must invalidate the cached field.
    original = account.read_text()
    account.write_text(original.replace("account.epoch += 1",
                                        "account.epoch += 1\n        account.reserve += 3"))
    account.with_suffix(".expected").write_bytes(b"48\n67\n")
    ir = body(account, "readback", WITCHY_NATIVE_INLINING="off")
    assert "call fn" in ir and ir.count("load.i64") == 6, ir
    account.write_text(original.replace("&mut row, 2", "&mut row, 0"))
    for disabled in ("", "regions"):
        run(compiler, "build", account, "-o", exe, "--target=native", "--profile=release",
            WITCHY_NATIVE_INLINING="off", WITCHY_NATIVE_OPT_DISABLE=disabled)
        result = subprocess.run([exe, "--output"], capture_output=True, timeout=10)
        assert result.returncode and not result.stdout, result


def check_route():
    # A join forgets the direction of the inner branch but preserves
    # the range established before the fork.
    route = Path(tmp) / "route.wy"
    route.write_text("""import console

fn choose(code: U64, upper: U64, enabled: Bool) -> U64:
    if code >= upper:
        return 0
    let mut fee: U64 = 7
    if enabled:
        fee = 19
    if code < upper:
        return fee
    return 99

fn main(console: Console<Write>):
    console.print_int(choose(3, 7, true))
    console.print_int(choose(9, 8, false))
    console.print_int(choose(7, 8, false))
""")
    route.with_suffix(".expected").write_bytes(b"19\n0\n7\n")
    # Range dispatch independently proves the repeated condition.
    default = body(route, "choose", **isolated)
    fast = body(route, "choose", WITCHY_NATIVE_RANGES="no-dispatch", **isolated)
    slow = body(route, "choose", WITCHY_NATIVE_RANGES="no-dispatch",
                WITCHY_NATIVE_OPT_DISABLE="dominators", **isolated)
    for op in ("brif", "select ", "icmp"):
        assert default.count(op) == fast.count(op), (default, fast)
    assert fast.count("brif") == slow.count("brif") == 1, (fast, slow)
    assert fast.count("select ") == 1 and slow.count("select ") == 2, (fast, slow)
    assert fast.count("icmp") + 1 == slow.count("icmp"), (fast, slow)


def check_input_runs():
    # Dropping and stopping at different bytes exercises both scalar
    # continuations. Read one more byte to observe the exact final cursor.
    text = """import console
import vec

fn main(console: Console<Write>, input: Console<Read>, allocator: Allocator):
    let Ok(made): Vec<U8> = Vec.with_capacity(&allocator, 17) else Err(code):
        return
    let mut output = made
    let mut active = true
    while active:
        match input.read_byte():
            Ok(byte):
                if byte == 255:
                    active = false
                else if byte != 13:
                    if let Err(back) = output.push_mut(&allocator, byte):
                        unreachable
            Err(code):
                active = false
    console.write_bytes(output.as_slice())
    output.close()
    console.print_int(input.next_byte())
"""
    data = Path(tmp).resolve() / "runs"
    # All prefix lengths in a vector, several growth points and a refill.
    groups = [bytes((128 + n,)) * (32 + n) + b"\r" for n in range(16)]
    inputs = [b"", b"\xffZ", b"\r" * 8193, b"a" * 17, b"".join(groups) * 20 + b"\xff\x93",
              b"abcde\r" * 1400 + b"z\r\xffK", b"a\r" * 68 + b"\r" * 31 + b"\xff",
              b"a" * 8191 + b"\r" + b"b" * 8192 + b"\xff"]
    # A long prefix can end in a skipped byte immediately followed by
    # a stop byte, or the stop byte can itself end the prefix.
    inputs.extend(b"x" * n + suffix + b"yz" * 32 for n in (8, 12, 15)
                  for suffix in (b"\r\xff", b"\xff\r"))
    # Distinct neighbors detect shifting the wrong half of a word.
    # Exercise every combination of single- and multiple-byte skips.
    mixed = bytes(13 if mask >> k & 1 else 65 + k
                  for mask in range(256) for k in range(8))
    inputs.append((b"0123456789" + mixed) * 5 + b"\xffZ")

    changed = text.replace("let mut active", "let mut seen: U64 = 0\n    let mut active")
    changed = changed.replace("if let Err(back)", "seen += 1\n                    if let Err(back)")
    changed = changed.replace("output.close()", "output.close()\n    console.print_int(seen)")
    # The append arm is still eligible. Dropping this delimiter now has
    # another effect, so the original branch must execute on every hit.
    counted = changed.replace("                    seen += 1\n", "")
    counted = counted.replace("            Err(code):",
                              "                else:\n                    seen += 1\n            Err(code):")
    for source, option in ((text, {}), (text, dict(WITCHY_NATIVE_OPT_DISABLE="inputruns")),
                           (changed, {}), (counted, {})):
        code, rows = byte_program(source, streams="input=buffered,output=local", **option)
        expect = source != changed and not option
        assert any(r["pass"] == "inputruns" and r["status"] == "applied" for r in rows) == expect
        assert (b"load.i8x16" in code) == expect
        assert (b"istore32" in code) == (source == text and not option)
        for payload in inputs:
            data.write_bytes(payload)
            before, _, rest = payload.partition(b"\xff")
            out = before.replace(b"\r", b"")
            if source == changed:
                out += f"{len(out)}\n".encode()
            if source == counted:
                out += f"{before.count(13)}\n".encode()
            out += f"{rest[0] if rest else 256}\n".encode()
            assert run(exe, "--output", "--allocator", "--input=" + str(data)).stdout == out

    # A helper borrows the input and a second helper performs the append.
    helper = """import console
import vec

fn add(output: &mut Vec<U8>, alloc: &Allocator, b: U8):
    if let Err(back) = output.push_mut(alloc, b):
        unreachable

fn copy(input: &Console<Read>, output: &Console<Write>, alloc: &Allocator):
    let mut cells: Vec<U8> = Vec.new()
    let mut reading = true
    while reading:
        match input.read_byte():
            Ok(byte):
                if byte != 1:
                    add(&mut cells, alloc, byte)
            Err(done):
                reading = false
    output.write_bytes(cells.as_slice())
    cells.close()

fn main(out: Console<Write>, input: Console<Read>, allocator: Allocator):
    copy(&input, &out, &allocator)
"""
    plain = helper.replace("                if byte != 1:\n    ", "")
    for source in (helper, plain):
        _, rows = byte_program(source, streams="input=buffered,output=local")
        assert any(r["pass"] == "inputruns" and r["instance_key"].startswith("copy@")
                   and r["status"] == "applied" for r in rows)
        for payload in (bytes(range(256)) * 34, b"\x01" * 19, b"w" * 16385, (b"q" * 11 + b"\x01") * 700):
            data.write_bytes(payload)
            want = payload if source == plain else payload.replace(b"\x01", b"")
            assert run(exe, "--output", "--allocator", "--input=" + str(data)).stdout == want


def check_filtered():
    # The same loop removes a two-byte token or a single-byte token.
    # One destination starts empty and the other runs out of room
    # between groups, so the scalar loop has to resume before growth.
    text = """import console
import vec

fn token_at(b: &[U8], i: U64, sign: &[U8]) -> Result<U64, U64>:
    let mut j: U64 = 0
    let mut end = i
    while j < sign.len():
        if end == b.len() || b[end] != sign[j]:
            return Err(0)
        j += 1
        end += 1
    return Ok(end)

fn strip(xs: &[U8], sep: &str, alloc: &Allocator, start: U64) -> Result<Vec<U8>, U64>:
    let Ok(x): Vec<U8> = Vec.with_capacity(alloc, start) else Err(code):
        return Err(code)
    let mut dst = x
    let mut pos: U64 = 0
    while pos < xs.len():
        match token_at(xs, pos, sep.as_bytes()):
            Ok(last):
                pos = last
            Err(other):
                if let Err(unused) = dst.push_mut(alloc, xs[pos]):
                    dst.close()
                    return Err(2)
                pos += 1
    return Ok(dst)

fn main(src: Console<Read>, out: Console<Write>, alloc: Allocator):
    let mut buf: Vec<U8> = Vec.new()
    let mut seen = true
    while seen:
        match src.read_byte():
            Ok(c):
                if let Err(back) = buf.push_mut(&alloc, c):
                    unreachable
            Err(code):
                seen = false
    let Ok(a) = strip(buf.as_slice(), "ab", &alloc, 43) else Err(code):
        unreachable
    out.write_bytes(a.as_slice())
    a.close()
    let Ok(b) = strip(buf.as_slice(), "?", &alloc, 0) else Err(code):
        unreachable
    out.write_bytes(b.as_slice())
    b.close()
    buf.close()
"""
    counted = text.replace("let mut pos", "let mut n: U64 = 0\n    let mut pos")
    counted = counted.replace("pos += 1", "n += 1\n                pos += 1")
    counted = counted.replace("return Ok(dst)", "if n != dst.len():\n        unreachable\n    return Ok(dst)")
    data = Path(tmp).resolve() / "bytes"
    source = Path(tmp) / "strip.wy"
    args = ("--allocator", "--input=" + str(data))
    groups = b"".join(b"x" * (32 + n) + b"ab" + b"y" * (16 + n) + b"?" for n in range(16))
    cases = (groups, b"", b"?", b"a", b"abab?" * 80, b"x" * 16 + b"ab",
             b"x" * 17, b"a" * 15 + b"b?", bytes(range(256)) * 5 + b"aba?")
    for program, disabled in ((text, ""), (text, "filtered"), (counted, "")):
        source.write_text(program)
        for i, raw in enumerate(cases):
            data.write_bytes(raw)
            expected = raw.replace(b"ab", b"") + raw.replace(b"?", b"")
            if i == 0:
                ir = inspected_functions(source, expected, *args, WITCHY_NATIVE_OPT_DISABLE=disabled)["strip"]
                fast = arm_counts and not disabled and program == text
                assert ("store.i8x16" in ir) == fast, ir
                assert ("vhigh_bits" in ir) == fast, ir
            else:
                assert run(exe, "--output", *args).stdout == expected


def check_byte_paths():
    # Exercise every byte pair, including hash collisions. A caller uses
    # a known literal, a different literal and a value passed via a relay.
    text = """import console

fn member(keys: &[U8], c: U8) -> Bool:
    let mut k: U64 = 0
    while k < keys.len():
        if keys[k] == c:
            return true
        k += 1
    return false

fn one(xs: &[U8], i: U64, keys: &[U8]) -> U64:
    if i == xs.len():
        return 81
    if member(keys, xs[i]):
        return i + 50
    return 8

fn rate(keys: &str, xs: &[U8]) -> U64:
    let mut i: U64 = 0
    let mut s: U64 = 0
    while i <= xs.len():
        let n = one(xs, i, keys.as_bytes())
        s += n + one(xs, i, "Q".as_bytes())
        i += 1
    return s

fn pair(keys: &[U8], xs: &[U8], i: U64) -> Result<U64, U64>:
    if i == xs.len():
        return Err(5)
    if xs[i] == keys[0] || xs[i] == keys[2]:
        if i + 1 < xs.len() && xs[i + 1] == keys[1]:
            return Ok(11 + i)
        if i + 1 == xs.len():
            return Err(6)
    return Err(7)

fn value(xs: &[U8], keys: &str) -> U64:
    let mut i: U64 = 0
    let mut s: U64 = 0
    while i <= xs.len():
        match pair(keys.as_bytes(), xs, i):
            Ok(n):
                s += n
            Err(code):
                s += code
        i += 1
    return s

fn relay(xs: &[U8], mask: &str) -> U64:
    return value(xs, mask)

fn token(at: U64, cells: &[U8], name: &[U8]) -> Bool:
    let mut i = at
    let mut n: U64 = 0
    while n < name.len():
        if i == cells.len() || cells[i] != name[n]:
            return false
        i += 1
        n += 1
    return true

fn visit(cells: &[U8], name: &str) -> U64:
    let mut at: U64 = 0
    let mut n: U64 = 0
    while at <= cells.len():
        if token(at, cells, name.as_bytes()):
            n += at + 1
        at += 1
    return n

fn mixed(s: &str, data: &[U8]) -> U64:
    let mut i: U64 = 0
    let mut total: U64 = 0
    while i < data.len():
        if token(i, data, s.as_bytes()):
            total += i + 1
        i += 1
    return total

fn main(out: Console<Write>):
    let mut data: [U8; 2] = [0; 2]
    for i in 0..65536:
        data[0] = U8.truncate(i)
        data[1] = U8.truncate(i >> 8)
        let xs = data.slice()
        out.print_byte(U8.truncate(value(xs, "AzQ")))
        out.print_byte(U8.truncate(value(xs, "Qa!")))
        out.print_byte(U8.truncate(relay(xs, "zzz")))
        out.print_byte(U8.truncate(rate("AZa", xs)))
        out.print_byte(U8.truncate(mixed("?", xs) + 4 * mixed("33", xs)
            + 8 * mixed("xD", xs) + 16 * mixed("a", xs)))
    out.print_int(value(data.slice().part(0, 0), "jkm"))
    out.print_int(rate("", data.slice()))
    let mut row: [U8; 5] = [65; 5]
    row[1] = 66
    row[2] = 67
    row[3] = 68
    for n in 0..6:
        let bytes = row.slice().part(0, n)
        out.print_int(visit(bytes, "ABCD"))
        out.print_int(visit(bytes, "BCDA"))
"""
    def pair(a, b, key):
        first = 11 if a in key[::2] and b == key[1] else 7
        return first + (6 if b in key[::2] else 7) + 5

    def rate(a, b, key):
        return (50 if a in key else 8) + (51 if b in key else 8) + 81

    expected = bytearray()
    for n in range(65536):
        a, b = n & 255, n >> 8
        for key in (b"AzQ", b"Qa!", b"zzz"):
            expected.append(pair(a, b, key))
        expected.append((rate(a, b, b"AZa") + rate(a, b, b"Q")) & 255)
        # Both "?" and "33" hash to bucket 63. Neither may treat the
        # width selector as proof that the helper can be skipped.
        expected.append((a == 63) + 2 * (b == 63) + 4 * (a == b == 51)
                        + 8 * ((a, b) == (120, 68)) + 16 * (a == 97) + 32 * (b == 97))
    expected += b"5\n194\n"
    for n in range(6):
        expected += f"{int(n >= 4)}\n{2 if n == 5 else 0}\n".encode()

    def selected(rows):
        return {r["instance_key"].split("@")[0]: r["decisions"].split("=")[-1]
                for r in rows if r["pass"] == "scan" and "byte-path" in r["decisions"]}

    full = {"rate": "byte-path", "value": "byte-path2", "visit": "byte-path4",
            "mixed": "byte-path-mixed"}
    for options, want in (({}, full),
                          (dict(WITCHY_NATIVE_OPT_DISABLE="prefixkeys"), full),
                          (dict(WITCHY_NATIVE_OPT_BUDGET="32768"), full | {"visit": "byte-path2"}),
                          (dict(WITCHY_NATIVE_OPT_DISABLE="bytepaths"), {}),
                          (dict(WITCHY_NATIVE_ARGUMENTS="off"), {})):
        _, rows = byte_program(text, streams="input=absent,output=local", **options)
        assert selected(rows) == want, selected(rows)
        assert run(exe, "--output").stdout == expected

    if arm_counts:
        source = Path(tmp) / "program.wy"
        for disabled in ("", "prefixkeys"):
            ir = inspected_functions(source, expected, WITCHY_NATIVE_OPT_DISABLE=disabled)
            for name in ("mixed", "visit", "value"):
                assert ("vany_true" in ir[name]) == (not disabled), (name, ir[name])

    # A shorter literal can fail on the default path. A cursor past the
    # last byte must also reach the ordinary checked access.
    failing = """import console

fn choose(numbers: &[U8], markers: &[U8], pos: U64) -> U64:
    if numbers[pos] == markers[0]:
        return 2
    if numbers[pos] == markers[1]:
        return 3
    return 4

fn run(numbers: &[U8], pattern: &str, limit: U64) -> U64:
    let mut pos: U64 = 0
    let mut total: U64 = 0
    while pos < limit:
        let v = choose(numbers, pattern.as_bytes(), pos)
        total += v
        pos += 1
    return total

fn main(out: Console<Write>, input: Console<Read>):
    let data: [U8; 3] = [65; 3]
    let mode = input.next_byte()
    if mode == 0:
        out.print_int(run(data.slice(), "AB", 3))
    else if mode == 1:
        out.print_int(run(data.slice(), "B", 3))
    else if mode == 2:
        out.print_int(run(data.slice(), "CD", 4))
    else:
        out.print_int(run(data.slice(), "", 1))
"""
    outcomes = []
    for disabled in ("", "bytepaths"):
        _, rows = byte_program(failing, streams="input=buffered,output=local",
                               WITCHY_NATIVE_OPT_DISABLE=disabled)
        assert selected(rows) == ({} if disabled else {"run": "byte-path"})
        outcomes.append(checked_failures(b"6\n"))
    assert outcomes[0] == outcomes[1]

    # The same entry point receives returned literals and shortened
    # views with the very same address. Accesses beyond a view must fail.
    producer = """fn markers(id: U64) -> &'static str:
    if id == 0:
        return "AB"
    return "CD"

"""
    views = failing[:failing.index("fn main")] + producer + """fn main(out: Console<Write>, input: Console<Read>):
    let data: [U8; 3] = [65; 3]
    let mode = input.next_byte()
    if mode == 0:
        out.print_int(run(data.slice(), markers(0), 3))
        out.print_int(run(data.slice(), markers(1), 3))
    else if mode == 1:
        out.print_int(run(data.slice(), markers(1).part(0, 1), 3))
    else if mode == 2:
        out.print_int(run(data.slice(), markers(1), 4))
    else:
        out.print_int(run(data.slice(), markers(0).part(0, 0), 1))
"""
    outcomes = []
    for disabled in ("", "bytepaths"):
        _, rows = byte_program(views, streams="input=buffered,output=local",
                               WITCHY_NATIVE_OPT_DISABLE=disabled)
        decisions = [r["decisions"] for r in rows if r["pass"] == "scan"
                     and r["instance_key"].startswith("run@")]
        assert any("descriptor-guards=2" in d for d in decisions) == (not disabled), decisions
        outcomes.append(checked_failures(b"6\n12\n"))
    assert outcomes[0] == outcomes[1]


def check_dispatch_index():
    # Shared immutable source, early return, a step that can go past the
    # last element, another source in the same loop, and an unindexed caller.
    text = """import console

fn skip(source: &[U8], start: U64) -> U64:
    let mut i = start
    let mut total: U64 = 0
    while i < source.len():
        let b = source[i]
        if b == 255:
            total += i + 2
            i += 2
        else if b == 121:
            return total + i * 3
        else if b == 128:
            total += i + 4
            i += 1
        else:
            i += 1
    return total + i

fn repeat(source: &[U8], other: &[U8]) -> U64:
    let mut i: U64 = 0
    let mut result: U64 = 0
    while i < source.len():
        let n = skip(source, i)
        result += n + skip(other, i)
        i += 1
    return result

fn altered(xs: &[U8]) -> U64:
    let mut index: U64 = 0
    let mut seen: U64 = 0
    while index < xs.len():
        let b = xs[index]
        if b == 2:
            index += 2
        else if b == 121:
            return index + seen
        else:
            seen += 1
            index += 1
    return seen

fn user(data: &[U8]) -> U64:
    let mut at: U64 = 0
    let mut result: U64 = 0
    while at < data.len():
        let n = altered(data)
        result += n
        at += 1
    return result

fn main(console: Console<Write>):
    let mut input: [U8; 137] = [17; 137]
    input[2] = 255
    input[3] = 121
    input[4] = 128
    input[29] = 121
    input[31] = 255
    input[62] = 128
    input[64] = 121
    input[118] = 255
    input[136] = 128
    let mut other: [U8; 137] = [0; 137]
    other[1] = 121
    other[39] = 128
    other[63] = 255
    for end in 0..138:
        let data = input.slice().part(0, end)
        console.print_int(repeat(data, other.slice()))
        console.print_int(user(data))
        console.print_int(skip(data, 1))
"""
    data, other = [17] * 137, [0] * 137
    for i, byte in ((2, 255), (3, 121), (4, 128), (29, 121), (31, 255),
                    (62, 128), (64, 121), (118, 255), (136, 128)):
        data[i] = byte
    other[1], other[39], other[63] = 121, 128, 255

    def skip(xs, i):
        total = 0
        while i < len(xs):
            if xs[i] == 255:
                total += i + 2
                i += 2
            elif xs[i] == 121:
                return total + i * 3
            else:
                if xs[i] == 128:
                    total += i + 4
                i += 1
        return total + i

    expected = []
    for n in range(len(data) + 1):
        xs = data[:n]
        # The extra increment in altered's ordinary arm must inhibit skipping.
        expected.extend((sum(skip(xs, i) + skip(other, i) for i in range(n)),
                         n * (6 if n > 3 else n), skip(xs, 1)))
    for option in ({}, dict(WITCHY_NATIVE_OPT_DISABLE="indexes"),
                   dict(WITCHY_NATIVE_ARGUMENTS="off"), dict(WITCHY_NATIVE_OPT_BUDGET="1")):
        _, rows = byte_program(text, streams="input=absent,output=local", **option)
        hits = {r["instance_key"].split("@")[0]: r["decisions"].split("=")[-1]
                for r in rows if r["pass"] == "scan" and "index-" in r["decisions"]}
        assert hits == ({} if option else {"repeat": "index-build", "skip": "index-skip"}), hits
        assert list(map(int, run(exe, "--output").stdout.splitlines())) == expected


def check_field_words():
    if not arm_counts:
        return
    source = Path(tmp) / "records.wy"
    source.write_text("""import console

type Range:
    lo: U32
    hi: U32

fn assign(rows: &mut [Range], seed: U64):
    for i in 0..rows.len():
        rows[i] = Range(U32.truncate(seed + i), U32.truncate(seed - i))

fn weighted(rows: &[Range]) -> U64:
    let mut total: U64 = 0
    for i in 0..rows.len():
        let r = rows[i]
        total += U32.to_u64(r.lo) + 3 * U32.to_u64(r.hi)
    return total

fn main(out: Console<Write>):
    let mut values: [Range; 17] = [Range(11, 13); 17]
    assign(values.slice_mut(), 4294967295)
    out.print_int(weighted(values.slice()))
    assign(values.slice_mut(), 4294967307)
    out.print_int(weighted(values.slice()))
""")
    mask = (1 << 32) - 1
    def total(n):
        return sum(((n + i) & mask) + 3 * ((n - i) & mask) for i in range(17))
    source.with_suffix(".expected").write_text(f"{total(mask)}\n{total(mask + 12)}\n")
    loads, detail = reported_body(source, "weighted", "fieldwords", **isolated)
    assert "loads=1" in detail and "load.i64" in loads and "load.i32" not in loads, (loads, detail)
    stores, detail = reported_body(source, "assign", "fieldwords", **isolated)
    assert "stores=1" in detail and stores.count("store ") == 1, (stores, detail)
    old = body(source, "weighted", WITCHY_NATIVE_OPT_DISABLE="fieldwords", **isolated)
    assert old.count("load.i32") == 2, old
    old = body(source, "assign", WITCHY_NATIVE_OPT_DISABLE="pairs", **isolated)
    assert old.count("store ") == 2, old
    # The inlined copies still contain the same two complete fields.
    main, detail = reported_body(source, "main", "fieldwords")
    assert "loads=2,stores=2" == detail, (main, detail)


def check_initializers():
    source = Path(tmp) / "fields.wy"
    source.write_text("""import console

type Pixel:
    blue: U32
    green: U32

type Space:
    narrow: U8
    wide: U32

fn channel(x: Pixel) -> U64:
    return U32.to_u64(x.blue) + 3 * U32.to_u64(x.green)

fn pass_on(sample: Pixel) -> U64:
    return channel(sample)

fn report(out: &Console<Write>, n: U32) -> U32:
    out.print_int(U32.to_u64(n))
    return n

fn initialize(x: &mut Pixel):
    *x = Pixel(305419896, 4294967295)

fn padded(x: &mut Space):
    *x = Space(7, 7)

fn main(out: Console<Write>):
    out.print_int(pass_on(Pixel(0, 0)))
    out.print_int(pass_on(Pixel(0, report(&out, 5))))
    let mut a = Pixel(9, 10)
    initialize(&mut a)
    out.print_int(U32.to_u64(a.blue))
    out.print_int(U32.to_u64(a.green))
    let mut b = Space(3, 4)
    padded(&mut b)
    out.print_int(U8.to_u64(b.narrow))
    out.print_int(U32.to_u64(b.wide))
""")
    source.with_suffix(".expected").write_text("0\n5\n15\n305419896\n4294967295\n7\n7\n")
    code, calls = reported_body(source, "channel", "calls", "signature")
    assert "->fields(0x2)" in calls, calls
    assert code.splitlines()[0].count("i64") == 2, code
    for opts in ({"WITCHY_NATIVE_OPT_DISABLE": "initializers"}, {"WITCHY_NATIVE_OPT": "off"},
                 {"WITCHY_NATIVE_OPT_BUDGET": "1"}):
        assert body(source, "channel", **opts).splitlines()[0].count("i64") == 3
    if platform.machine() in ("arm64", "aarch64", "x86_64", "AMD64"):
        fast, stores = reported_body(source, "initialize", "pairs", "lower")
        assert "constant-store(8)" in stores and fast.count("store") == 1, (fast, stores)
        assert body(source, "initialize", WITCHY_NATIVE_OPT_DISABLE="initializers").count("store") == 2
        assert body(source, "padded").count("store") == 2
    source.write_text(source.read_text().replace("Pixel(0, 0)", "Pixel(2, 0)"))
    source.with_suffix(".expected").write_text("2\n5\n15\n305419896\n4294967295\n7\n7\n")
    code, calls = reported_body(source, "channel", "calls", "signature")
    assert "->fields" not in calls and code.splitlines()[0].count("i64") == 3, (calls, code)

    if platform.machine() in ("arm64", "aarch64", "x86_64", "AMD64"):
        # The same ordinary private argument feeds a complete fill. Keep
        # both the empty range and a range that spans several kilobytes.
        text = """import console
import vec

type Shade:
    a: U32
    b: U32

fn fill(out: &Console<Write>, allocator: &Allocator, n: U64):
    let Ok(data): Vec<Shade> = Vec.filled(allocator, n, Shade(0, 0)) else Err(code):
        return
    for i in 0..data.len():
        let shade = data[i]
        out.print_int(U32.to_u64(shade.a) + U32.to_u64(shade.b))
    data.close()

fn main(out: Console<Write>, allocator: Allocator):
    fill(&out, &allocator, 0)
    fill(&out, &allocator, 513)
"""
        for other in (0, 1):
            source.write_text(text.replace("Shade(0, 0)", f"Shade(0, {other})"))
            source.with_suffix(".expected").write_text(f"{other}\n" * 513)
            report = source.with_suffix(".tsv")
            fast = body(source, "Vec.filled", "--allocator", WITCHY_NATIVE_OPT_REPORT=str(report))
            assert ("byte-fill(8)" in report.read_text()) == (other == 0), fast
            report.unlink()
            body(source, "Vec.filled", "--allocator", WITCHY_NATIVE_OPT_DISABLE="initializers",
                 WITCHY_NATIVE_OPT_REPORT=str(report))
            assert "byte-fill(" not in report.read_text()
            report.unlink()


def check_loop_bounds():
    source = Path(tmp) / "cursors.wy"
    source.write_text("""import console

type Action:
    Plus
    Times
    Set(U64)
    Previous
    Stop
    Other

fn dispatch(data: &[U64], events: &[Action], start: U64) -> U64:
    let mut cursor = start
    let mut total: U64 = 1
    for step in events:
        match step:
            Plus:
                total += data[cursor]
            Times:
                total *= data[cursor]
            Set(n):
                cursor = *n
            Previous:
                cursor -= 1
            Stop:
                break
            Other:
                total += 10
    return total

fn main(out: Console<Write>):
    let xs: [U64; 4] = [2, 3, 5, 7]
    let events: [Action; 11] = [Other, Previous, Plus, Set(2), Times, Set(4), Other, Previous, Plus, Stop, Times]
    let ys = events.slice()
    out.print_int(dispatch(xs.slice(), ys, 4))
    out.print_int(dispatch(xs.slice(), ys, 1))
    out.print_int(dispatch(xs.slice(), ys.part(0, 0), 99))
    out.print_int(dispatch(xs.slice(), ys.part(9, 11), 99))
""")
    # An invalid pair may be repaired, never inspected, or produced by
    # an arbitrary assignment in the middle of otherwise valid events.
    expected = b"107\n82\n1\n1\n"
    report = source.with_suffix(".tsv")
    normal = inspected_functions(source, expected, WITCHY_NATIVE_OPT_REPORT=str(report))
    assert "br_table " not in normal["dispatch"]
    # The loop transformation must still work with table lowering isolated.
    fast = inspected_functions(source, expected, WITCHY_NATIVE_OPT_DISABLE="dispatch")
    slow = inspected_functions(source, expected, WITCHY_NATIVE_OPT_DISABLE="loopbounds,dispatch")
    with report.open() as stream:
        row, = [r for r in csv.DictReader(stream, delimiter="\t")
                if r["pass"] == "loopbounds" and r["instance_key"].startswith("dispatch@")]
    assert row["status"] == "applied" and "revalidate=1,checks=2" in row["decisions"], row
    assert fast["dispatch"].count("br_table ") == 2 and slow["dispatch"].count("br_table ") == 1
    inspected_functions(source, expected, WITCHY_NATIVE_OPT_BUDGET="1")
    inspected_functions(source, expected, WITCHY_NATIVE_CHECKED="1")

    # Preserve both a failing decrement and the first actual invalid access.
    original = source.read_text()
    for start in (0, 5):
        source.write_text(original + f"    out.print_int(dispatch(xs.slice(), ys, {start}))\n")
        failures = []
        for disable in ["", "loopbounds"]:
            run(compiler, "build", source, "-o", exe, "--target=native",
                "--profile=release", WITCHY_NATIVE_OPT_DISABLE=disable)
            result = subprocess.run([exe, "--output"], capture_output=True, timeout=10)
            assert result.returncode, start
            failures.append((result.returncode, result.stdout))
        assert failures[0] == failures[1], failures


def check_extent_guards():
    source = Path(tmp) / "quadratic.wy"
    source.write_text("""import console

fn curve(start: U64, end: U64) -> U64:
    let mut x = start
    let mut value: U64 = 17
    while x * x <= end:
        value = 3 * x * x + 9
        x += 1
    return value

fn pairs(end: U64) -> U64:
    let mut x: U64 = 1
    let mut value: U64 = 0
    while end > x * x:
        let mut y: U64 = 1
        while y * y < end:
            if y <= x:
                value += 2 * x * x - y * y
            y = y + 1
        x += 1
    return value

fn changing(n: U64) -> U64:
    let mut stop = n
    let mut x: U64 = 1
    let mut value: U64 = 0
    while x * x <= stop:
        value = 3 * x * x + 9
        stop -= 1
        x += 1
    return value

fn main(out: Console<Write>):
    out.print_int(curve(3, 25))
    out.print_int(curve(4, 0))
    out.print_int(curve(65535, 4294967295))
    out.print_int(curve(65536, 4294967296))
    out.print_int(curve(4294967295, 100))
    out.print_int(pairs(38))
    out.print_int(pairs(0))
    out.print_int(changing(25))
""")
    pairs = sum(2 * i * i - j * j for i in range(1, 7) for j in range(1, i + 1))
    expected = [84, 17, 3 * 65535**2 + 9, 3 * 65536**2 + 9, 17, pairs, 0, 57]
    output = "".join(f"{n}\n" for n in expected).encode()
    active = inspected_functions(source, output)
    disabled = inspected_functions(source, output, WITCHY_NATIVE_OPT_DISABLE="extentguards")
    inspected_functions(source, output, WITCHY_NATIVE_CHECKED="1")
    curve = active["curve"]
    assert "0xffff_ffff" in curve and "imul" in curve and "umul_overflow" in curve, curve
    assert "0xffff_ffff" not in disabled["curve"], disabled["curve"]
    # The ordered difference is safe, but its unbounded accumulation remains checked.
    code = active["pairs"]
    assert "isub" in code and "usub_overflow" in code and code.count("uadd_overflow") >= 2, code
    assert "0xffff_ffff" not in active["changing"], active["changing"]

    # The initial square can fail even when the extent is zero. An
    # unrelated subtraction in the fast path can also fail on its first visit.
    original = source.read_text()
    for variant in (original + "    out.print_int(curve(4294967296, 0))\n",
                    original.replace("3 * x * x + 9", "3 * x * x + 9 - end - end", 1)):
        source.write_text(variant)
        failures = []
        for disabled in ["", "extentguards"]:
            run(compiler, "build", source, "-o", exe, "--target=native",
                "--profile=release", WITCHY_NATIVE_OPT_DISABLE=disabled)
            result = subprocess.run([exe, "--output"], capture_output=True, timeout=10)
            assert result.returncode, variant
            failures.append((result.returncode, result.stdout))
        assert failures[0] == failures[1], failures


def check_ordered_extrema():
    source = Path(tmp) / "extrema.wy"
    source.write_text("""import console

fn lowest(bytes: &[U8], seed: U8, threshold: U8) -> U64:
    let mut best = seed
    let mut at: U64 = 999
    let mut i: U64 = 0
    while i < bytes.len():
        let byte = bytes[i]
        if byte < best:
            best = byte
            at = i
            if best <= threshold:
                break
        i += 1
    return at * 100000 + i * 1000 + U8.to_u64(best)

fn highest(bytes: &[U8], seed: U8, slot: U64) -> U64:
    let mut best = seed
    let mut indices: [U64; 3] = [999; 3]
    for i in 0..bytes.len():
        if best < bytes[i]:
            best = bytes[i]
            indices[slot] = i
    return indices[slot] * 1000 + U8.to_u64(best)

fn main(out: Console<Write>):
    let mut data: [U8; 51] = [7; 51]
    data[12] = 9
    data[13] = 9
    data[15] = 4
    data[16] = 2
    data[17] = 1
    data[21] = 12
    data[34] = 12
    data[49] = 0
    for i in 0..51:
        let bytes = data.slice().part(1, i + 1)
        out.print_int(lowest(bytes, 10, 4))
        out.print_int(lowest(bytes, 2, 4))
        out.print_int(lowest(bytes, 10, 0))
        out.print_int(highest(bytes, 7, i % 3))
        out.print_int(highest(bytes, 12, i % 3))
""")

    data = [7] * 51
    for i, byte in [(12, 9), (13, 9), (15, 4), (16, 2), (17, 1), (21, 12), (34, 12), (49, 0)]:
        data[i] = byte
    results = []
    for size in range(51):
        row = data[1:size + 1]
        for best, threshold in [(10, 4), (2, 4), (10, 0)]:
            pos, cursor = 999, 0
            for i, byte in enumerate(row):
                if byte < best:
                    best, pos = byte, i
                    if best <= threshold:
                        break
                cursor += 1
            results.append(pos * 100000 + cursor * 1000 + best)
        for best in (7, 12):
            pos = 999
            for i, byte in enumerate(row):
                if best < byte:
                    best, pos = byte, i
            results.append(pos * 1000 + best)
    expected = "".join(f"{v}\n" for v in results).encode()
    active = inspected_functions(source, expected)
    disabled = inspected_functions(source, expected, WITCHY_NATIVE_OPT_DISABLE="extrema")
    for name, op in [("lowest", "umin"), ("highest", "umax")]:
        assert "load.i8x16" in active[name] and op in active[name], active[name]
        assert "load.i8x16" not in disabled[name], disabled[name]
    inspected_functions(source, expected, WITCHY_NATIVE_CHECKED="1")

    # A destination depending on the current lane retains all the writes.
    source.write_text(source.read_text().replace("indices[slot] = i", "indices[i % 3] = i"))
    run(compiler, "build", source, "-o", exe, "--target=native",
        "--profile=release", WITCHY_NATIVE_OPT="off")
    expected = run(exe, "--output").stdout
    code = inspected_functions(source, expected)
    assert "load.i8x16" not in code["highest"], code["highest"]


def check_narrow_remainder():
    source = Path(tmp) / "narrow-remainder.wy"
    source.write_text("""import console

fn divide(n: U64) -> U64:
    return n % 65521 + (n / 65521) * 100000

fn wrapped(n: &[U16; 5], i: U64) -> U64:
    return divide(U16.to_u64((*n)[i]))

fn below(n: &[U16; 5], i: U64) -> U64:
    return U16.to_u64((*n)[i]) % 65537

fn masked(n: U64) -> U64:
    return (n & 255) % 149

fn two(n: U64) -> U64:
    return (n & 511) % 149

fn main(out: Console<Write>):
    let data: [U16; 5] = [0, 17, 65520, 65521, 65535]
    for i in 0..5:
        out.print_int(wrapped(&data, i))
        out.print_int(below(&data, i))
    for j in 0..4:
        out.print_int(masked(j * 149))
        out.print_int(two(j * 149))
    out.print_int(divide(131042))
""")
    results = [x for n in (0, 17, 65520, 65521, 65535)
               for x in (n % 65521 + (n // 65521) * 100000, n)]
    results.extend((n & mask) % 149 for n in range(0, 596, 149) for mask in (255, 511))
    expected = b"".join(f"{x}\n".encode() for x in results + [200000])
    on = inspected_functions(source, expected)
    off = inspected_functions(source, expected, WITCHY_NATIVE_OPT_DISABLE="quotient")
    for name in ("wrapped", "masked", "below"):
        assert "umulhi" not in on[name] and "umulhi" in off[name], (name, on[name], off[name])
    for name in ("two", "divide"):
        assert "umulhi" in on[name], (name, on[name])
    inspected_functions(source, expected, WITCHY_NATIVE_CHECKED="1")


def check_remainder_bounds():
    source = Path(tmp) / "residues.wy"
    source.write_text("""import console

type Window:
    length: U64
    tag: U64

fn fits(w: &Window, n: U64) -> Bool:
    let slot = n % w.length
    if w.tag == 0:
        return false
    return slot < w.length

fn change(w: &mut Window, n: U64) -> Bool:
    let slot = n % w.length
    w.length = w.tag
    return slot < w.length

fn main(out: Console<Write>):
    for i in 0..8:
        let mut w = Window(i + 1, i % 2)
        if fits(&w, 24):
            out.print_int(1)
        else:
            out.print_int(2)
        if change(&mut w, 24):
            out.print_int(3)
        else:
            out.print_int(4)
""")
    expected = b"2\n4\n1\n3\n" * 4
    optimized = inspected_functions(source, expected)
    disabled = inspected_functions(source, expected, WITCHY_NATIVE_OPT_DISABLE="rembounds")
    assert "urem " in optimized["fits"] and not re.search(r"icmp(?:\.i64)? ult", optimized["fits"]), optimized["fits"]
    assert re.search(r"icmp(?:\.i64)? ult", disabled["fits"]), disabled["fits"]
    assert re.search(r"icmp(?:\.i64)? ult", optimized["change"]), optimized["change"]
    # A zero divisor must fail even on the path that ignores the slot.
    source.write_text(source.read_text().replace("Window(i + 1,", "Window(i,"))
    run(compiler, "build", source, "-o", exe, "--target=native", "--profile=release")
    stopped = subprocess.run([exe, "--output"], env=env, capture_output=True, timeout=10)
    assert stopped.returncode != 0 and not stopped.stdout, stopped


def check_forwarded_words():
    # The inner reader writes only to its own frame. The outer reader
    # updates an independent exclusive loan before forwarding the key.
    # Its short return can be expanded while the fallback still calls it.
    source = Path(tmp) / "forward.wy"
    source.write_text("""import console

type Tally:
    count: U64
    last: U64

fn bucket(key: &U64, count: U64) -> U64:
    let scratch: [U64; 4] = [*key, 19, 3, 41]
    let mut i: U64 = 0
    let mut v = *key
    while i < count:
        v = (v * 23 + scratch[i % 4]) % 43
        if v == *key:
            return i
        if v < 11:
            v = (v + *key * 5) % 37
        else if v == 21:
            v = (v + count * 3) % 41
        i += 1
    return v

fn query(t: &mut Tally, key: &U64, count: U64) -> U64:
    if *key == 3:
        return 27
    t.count += 1
    t.last = *key
    let bin = bucket(key, count)
    if bin > 20:
        return (bin * 11 + *key) % 103
    return bin + *key

fn main(out: Console<Write>):
    let mut t = Tally(0, 0)
    for i in 0..19:
        let x = i * 2 + 1
        out.print_int(query(&mut t, &x, i))
    out.print_int(t.count)
    out.print_int(t.last)
""")

    def query(key, count):
        if key == 3:
            return 27
        scratch = [key, 19, 3, 41]
        v = key
        for i in range(count):
            v = (v * 23 + scratch[i % 4]) % 43
            if v == key:
                v = i
                break
            if v < 11:
                v = (v + key * 5) % 37
            elif v == 21:
                v = (v + count * 3) % 41
        return (v * 11 + key) % 103 if v > 20 else v + key

    results = [query(2 * i + 1, i) for i in range(19)] + [18, 37]
    expected = "".join(f"{v}\n" for v in results).encode()
    active = inspected_functions(source, expected)
    assert "call " in active["query"], active["query"]
    assert "call " in active["main"], active["main"]
    original = inspected_functions(source, expected, WITCHY_NATIVE_OPT_DISABLE="forwardwords")
    for name in ("bucket", "query"):
        assert active[name].count("load.i64") == 1, active[name]
        assert original[name].count("load.i64") > 1, original[name]
    inspected_functions(source, expected, WITCHY_NATIVE_CHECKED="1")


def check_callee_order():
    # Either call can discover the shared generic reader first. Its
    # dependency on the slice helper should be ready in both orders.
    src = Path(tmp) / "order.wy"
    prefix = """import console
import vec

fn tally(rows: &Vec<[U64; 2]>, stop: U64) -> U64:
    let mut n: U64 = 0
    for i in 0..stop:
        let row = rows.cell(i)
        if (*row)[1] < i:
            n += (*row)[0] * i
        else:
            n += (*row)[1]
    return n

fn main(out: Console<Write>, heap: Allocator):
    let Ok(rows): Vec<[U64; 2]> = Vec.filled(&heap, 29, [3, 5]) else Err(code):
        return
"""
    read = "    let first = rows.cell(1)\n"
    loop = "    let n = tally(&rows, 23)\n"
    suffix = """    out.print_int(n + (*first)[0])
    rows.close()
"""
    value = 3 + sum(3 * i if i > 5 else 5 for i in range(23))
    expected = f"{value}\n".encode()
    for sequence in (loop + read, read + loop):
        src.write_text(prefix + sequence + suffix)
        code = inspected_functions(src, expected, "--allocator")["tally"]
        assert "call " not in code, code
    old = inspected_functions(src, expected, "--allocator", WITCHY_NATIVE_OPT_DISABLE="calleeorder")
    assert "call " in old["tally"], old["tally"]


def check_field_loads():
    # Padded nested fields consume one cell. A second consumer needs
    # two. Keep all the calls producing a temporary, even the unselected
    # element, and evaluate the effectful index exactly once.
    source = Path(tmp) / "project.wy"
    source.write_text("""import console
import int
import float

type Pair:
    weight: F64
    code: U16

type Row:
    tag: U8
    data: Pair
    length: U64

fn picked(rows: &[Row], i: U64) -> U64:
    return U16.to_u64(rows[i].data.code)

fn measured(rows: &[Row], i: U64) -> U64:
    return rows[i].length + U8.to_u64(rows[i].tag)

fn tick(index: &mut U64) -> U64:
    *index += 1
    return *index

fn next(index: &mut U64) -> Row:
    return Row(17, Pair(2.5, 1007), tick(index))

fn main(out: Console<Write>):
    let mut i: U64 = 0
    let rows = [next(&mut i), next(&mut i)]
    for j in 0..2:
        out.print_int(picked(rows.slice(), j))
        out.print_int(measured(rows.slice(), j))
    out.print_f64(rows.slice()[1].data.weight, 1)
    let mut k: U64 = 0
    out.print_int([next(&mut i), next(&mut i)][tick(&mut k)].length)
    out.print_int(i)
    out.print_int(k)
""")
    output = b"1007\n18\n1007\n19\n2.5\n4\n4\n1\n"
    def read(**options):
        return inspected_functions(source, output, **isolated, WITCHY_NATIVE_ARGUMENTS="off", **options)
    before = read(WITCHY_NATIVE_OPT_DISABLE="fieldloads")
    after = read()
    for name, count in (("picked", 1), ("measured", 2)):
        assert before[name].count("load.") >= 4, before[name]
        assert after[name].count("load.") == count, after[name]
        assert "trap" in after[name], after[name]
    inspected_functions(source, output, WITCHY_NATIVE_CHECKED="1")


def check_loan_values():
    # The first source argument disappears under demand propagation.
    # The second stays live across several blocks and a loop after inlining.
    source = Path(tmp) / "reader.wy"
    source.write_text("""import console

fn stir(x: U64, y: U64) -> U64:
    return (x * 23 + y) % 1009

fn classify(salt: U64, value: &U64, width: U64) -> U64:
    let mut v = stir(salt, *value)
    for j in 0..width:
        if v > 721:
            v = stir(v, *value) + j
        else if v == 51:
            return *value
        else:
            v = stir(v, j)
    return v + *value

fn run(n: U64) -> U64:
    let mut sum: U64 = 0
    let mut state: U64 = 3
    for i in 0..n:
        state = (i + 1) % 193
        sum += classify(41, &state, i % 4)
    return sum + state

fn main(out: Console<Write>):
    for i in 0..20:
        out.print_int(run(i * 37))
""")

    def classify(state, width):
        v = (41 * 23 + state) % 1009
        for j in range(width):
            if v > 721:
                v = (v * 23 + state) % 1009 + j
            elif v == 51:
                return state
            else:
                v = (v * 23 + j) % 1009
        return v + state

    def total(n):
        return sum(classify((i + 1) % 193, i % 4) for i in range(n)) + (n % 193 if n else 3)

    output = "".join(f"{total(i * 37)}\n" for i in range(20)).encode()
    source.with_suffix(".expected").write_bytes(output)
    code, decisions = reported_body(source, "classify", "loanvalues", stage="private")
    assert "slot=1" in decisions and "load.i64" not in code, (decisions, code)
    caller = body(source, "run")
    assert "call " in caller and "stack_addr" not in caller, caller
    for options in (dict(WITCHY_NATIVE_OPT_DISABLE="loanvalues"),
                    dict(WITCHY_NATIVE_OPT_BUDGET="1"), dict(WITCHY_NATIVE_CHECKED="1")):
        functions = inspected_functions(source, output, **options)
        assert "load.i64" in functions["classify"], functions["classify"]

    # Two pending callers can agree, even with a field in the second.
    # An indexed address in just one caller keeps the address ABI for both.
    prefix = source.read_text()
    source.write_text(prefix + """    let x = Sample(17, 182)
    out.print_int(classify(41, &x.value, 4))

type Sample:
    tag: U64
    value: U64
""")
    expected = output + f"{classify(182, 4)}\n".encode()
    functions = inspected_functions(source, expected)
    assert "load.i64" not in functions["classify"], functions["classify"]
    source.write_text(prefix + """    let x: [U64; 2] = [182; 2]
    out.print_int(classify(41, &x[1], 4))
""")
    functions = inspected_functions(source, expected)
    assert "load.i64" in functions["classify"], functions["classify"]


def check_active_arms():
    # A tail wrapper returns the same large sum. Both arms execute and
    # mutate the counter. The large arm has subword fields and padding.
    source = Path(tmp) / "packet.wy"
    text = """import console

type Packed:
    x: U8
    y: U16
    z: U64
    items: [U64; 8]

fn fetch(n: U64, count: &mut U64) -> Result<Packed, U64>:
    *count += 1
    if n % 2 == 1:
        return Ok(Packed(42, 700, n, [n; 8]))
    return Err(n + 100)

fn relay(n: U64, count: &mut U64) -> Result<Packed, U64>:
    return fetch(n, count)

fn main(out: Console<Write>):
    let mut count: U64 = 0
    for i in 0..10:
        match relay(i, &mut count):
            Ok(p):
                out.print_int(U8.to_u64(p.x) + U16.to_u64(p.y) + p.z + p.items[7])
            Err(code):
                out.print_int(code)
    out.print_int(count)
"""
    source.write_text(text)
    expected = b"100\n744\n102\n748\n104\n752\n106\n756\n108\n760\n10\n"
    source.with_suffix(".expected").write_bytes(expected)
    rows = reported_functions(source, ["fetch", "relay"], "calls", "signature")
    for _, decision in rows.values():
        assert "return=active-arm" in decision, decision
    fast = rows["fetch"][0]
    full = inspected_functions(source, expected, WITCHY_NATIVE_OPT_DISABLE="armresults")["fetch"]
    assert fast.count("store") < full.count("store"), (fast, full)
    # A single escaping result forces the full representation through
    # the entire call chain, including the producer behind the wrapper.
    source.write_text(text.replace("    out.print_int(count)", """    let saved = relay(10, &mut count)
    match saved:
        Ok(item):
            out.print_int(item.z)
        Err(code):
            out.print_int(code)
    out.print_int(count)"""))
    source.with_suffix(".expected").write_bytes(expected[:-3] + b"110\n11\n")
    rows = reported_functions(source, ["fetch", "relay"], "calls", "signature")
    for _, decision in rows.values():
        assert "active-arm" not in decision, decision


def check_tag_demand():
    source = Path(tmp) / "tag-demand.wy"
    text = """import console

type Response:
    a: U64
    b: U64
    c: U64

fn choose(n: U64, seen: &mut U64) -> Result<Response, Response>:
    *seen += 1
    if n < 4:
        return Ok(Response(n, n + 4, n + 8))
    return Err(Response(n + 9, n + 3, n + 7))

fn use(n: U64, seen: &mut U64) -> U64:
    match choose(n, seen):
        Ok(rec):
            return 11
        Err(miss):
            return 12

fn main(out: Console<Write>):
    let mut seen: U64 = 0
    for i in 0..8:
        out.print_int(use(i, &mut seen))
        match choose(i, &mut seen):
            Ok(item):
                out.print_int(21)
            Err(error):
                out.print_int(22)
    out.print_int(seen)
"""
    # Both branches run and update the counter. The unobserved words
    # can disappear only when both callers agree.
    for ok, err, words, expected in (
        ("21", "22", 1, lambda i: 21 if i < 4 else 22),
        ("item.c", "error.c", 2, lambda i: i + (8 if i < 4 else 7)),
        ("item.a", "error.c", 4, lambda i: i if i < 4 else i + 7),
    ):
        source.write_text(text.replace("print_int(21)", f"print_int({ok})").replace(
            "print_int(22)", f"print_int({err})"))
        output = ("".join(f"{11 if i < 4 else 12}\n{expected(i)}\n" for i in range(8)) + "16\n").encode()
        code = inspected_functions(source, output)["choose"]
        sig = code.splitlines()[0]
        assert (" -> " in sig) == (words <= 2), sig
        if words <= 2:
            assert sig.split(" -> ")[1].count("i64") == words, sig
    source.write_text(text)
    output = b"11\n21\n" * 4 + b"12\n22\n" * 4 + b"16\n"
    for opts in (dict(WITCHY_NATIVE_OPT_DISABLE="tagcalls"), dict(WITCHY_NATIVE_OPT_BUDGET="1"),
                 dict(WITCHY_NATIVE_CHECKED="1")):
        code = inspected_functions(source, output, **opts)["choose"]
        assert " -> " not in code.splitlines()[0], code


    # A wrapper returning an unchanged tagged result should relay the
    # mask to its callee. Keep the allocation path and its failure check.
    source.write_text("""import console
import vec

type Packet:
    timestamp: U64
    a: U64
    b: U64
    count: U64

fn record(queue: &mut Vec<Packet>, allocator: &Allocator, start: U64, stop: U64) -> U64:
    let mut count: U64 = 0
    for i in start..stop:
        if let Err(back) = queue.push_mut(allocator, Packet(i, 1, 2, i * 2)):
            return 0
        count += 1
    return count

fn main(out: Console<Write>, allocator: Allocator):
    let mut queue: Vec<Packet> = Vec.new()
    out.print_int(record(&mut queue, &allocator, 2, 19))
    out.print_int(queue.len())
    out.print_int(queue[13].count)
    queue.close()
""")
    output = b"17\n17\n30\n"
    functions = inspected_functions(source, output, "--allocator")
    for name in ("Vec.push_mut", "Vec.push_spare_mut"):
        assert " -> i64 " in functions[name].splitlines()[0], functions[name]
    fast = functions["record"]
    slow = inspected_functions(source, output, "--allocator", WITCHY_NATIVE_OPT_DISABLE="partial")["record"]
    assert "call " in fast and fast.count("store") > slow.count("store"), (fast, slow)

    # Two fields share one packed payload word. The third field starts
    # in another word. The selected field index is not the word index.
    source.write_text("""import console

type Packed:
    x: U32
    y: U32
    z: U64

fn fetch(flag: Bool) -> Result<Packed, U64>:
    if flag:
        return Ok(Packed(12, 34, 56))
    return Err(9)

fn main(out: Console<Write>):
    for i in 0..2:
        match fetch(i == 0):
            Ok(p):
                out.print_int(U32.to_u64(p.y))
            Err(code):
                out.print_int(code)
""")
    code = inspected_functions(source, b"34\n9\n")["fetch"]
    assert " -> i64, i64 " in code.splitlines()[0], code


def check_loan_reads():
    source = Path(tmp) / "observe.wy"
    source.write_text("""import console

fn sample(value: &U64, skip: Bool) -> U64:
    if skip:
        return 0
    return *value

fn relay(value: &U64, skip: Bool) -> U64:
    return sample(value, skip)

fn mutate(value: &mut U64):
    *value += 1

fn shared(seed: U64, size: U64) -> U64:
    let mut state = seed
    let mut result: U64 = 0
    for i in 0..size:
        state = state * 2 + i
        result += sample(&state, i == 1)
    return state + result

fn indirect(seed: U64, size: U64) -> U64:
    let mut state = seed
    let mut result: U64 = 0
    for i in 0..size:
        state = state * 2 + i
        result += relay(&state, i == 1)
    return state + result

fn changing(seed: U64, size: U64) -> U64:
    let mut state = seed
    for i in 0..size:
        state = state * 2 + i
        mutate(&mut state)
    return state

fn main(out: Console<Write>):
    for i in 0..10:
        out.print_int(shared(i, i))
        out.print_int(indirect(i, i))
        out.print_int(changing(i, i))
""")
    values = []
    for seed in range(10):
        state = changed = seed
        total = 0
        for i in range(seed):
            state = state * 2 + i
            changed = changed * 2 + i + 1
            if i != 1:
                total += state
        values.extend((state + total, state + total, changed))
    source.with_suffix(".expected").write_text("".join(f"{v}\n" for v in values))
    # With the call present, carry the word across iterations. Keep
    # both stores so the callee observes each updated value.
    results = reported_functions(source, ("shared", "indirect", "changing"), "captures", "post-inline", **isolated)
    code, decisions = results["shared"]
    assert "loan-read=2" in decisions and "load.i64" not in code, (code, decisions)
    assert code.count("store ") == 2 and "call " in code, code
    slow = body(source, "shared", WITCHY_NATIVE_OPT_DISABLE="loanreads", **isolated)
    assert slow.count("load.i64") == 2, slow
    # A forwarded loan and a writer must each retain the reloads.
    for name in ("indirect", "changing"):
        code, decisions = results[name]
        assert "loan-read=" not in decisions and code.count("load.i64") == 2, (code, decisions)
    body(source, "shared")


def check_table_contents():
    src = Path(tmp) / "order.wy"
    program = """import console
import int
import vec

fn change(cell: &mut U16, value: U64):
    *cell = U16.truncate(value)

fn safe(out: &[U64; 32], seed: U64) -> U64:
    let mut indexes: [U16; 12] = [31; 12]
    for i in 0..10:
        if i % 2 == 0:
            change(&mut indexes[i], (i + seed) & 31)
        else:
            indexes[i] = U16.truncate(i % 19)
    return (*out)[U16.to_u64(indexes[seed])]

fn seed_bad(out: &[U64; 32], seed: U64) -> U64:
    let mut indexes: [U16; 12] = [32; 12]
    for i in 0..10:
        indexes[i] = U16.truncate((i + seed) & 31)
    return (*out)[U16.to_u64(indexes[seed])]

fn late(out: &[U64; 32], seed: U64) -> U64:
    let mut indexes: [U16; 12] = [31; 12]
    for i in 0..10:
        indexes[i] = U16.truncate((i + seed) & 31)
    if seed > 8:
        change(&mut indexes[seed], seed * 5)
    return (*out)[U16.to_u64(indexes[seed])]

fn update(out: &[U64; 32], seed: U64) -> U64:
    let mut indexes: [U16; 12] = [31; 12]
    for i in 0..10:
        indexes[i] = U16.truncate(i & 31)
    indexes[seed] += 1
    return (*out)[U16.to_u64(indexes[seed])]

fn direct(out: &[U64; 32], seed: U64, heap: &Allocator) -> U64:
    let Ok(made): Vec<U16> = Vec.filled(heap, 24, 1) else Err(code):
        return 1
    let mut indexes = made
    for j in 0..24:
        let item = indexes.cell_mut(j)
        change(item, (j + seed) & 31)
    let x = (*out)[U16.to_u64(indexes[seed])]
    indexes.close()
    return x

fn prior(out: &[U64; 32], seed: U64, heap: &Allocator) -> U64:
    let Ok(made): Vec<U16> = Vec.filled(heap, 24, 1) else Err(code):
        return 1
    let mut indexes = made
    for j in 0..23:
        indexes[j] = U16.truncate((j + seed) & 31)
    let x = (*out)[U16.to_u64(indexes[seed])]
    indexes.close()
    return x

fn grow(allocator: &Allocator, out: &[U64; 32], seed: U64) -> U64:
    let mut data: Vec<U16> = Vec.new()
    for i in 0..40:
        if let Err(back) = data.push_mut(allocator, U16.truncate((i + seed) & 31)):
            data.close()
            return 0
    let mut total: U64 = 0
    for j in 0..40:
        total += (*out)[U16.to_u64(data[j])]
    data.close()
    return total

fn select(values: &[U64], salt: U64, size: U64) -> U64:
    let mut order: [U8; 19] = [7; 19]
    for i in 0..size:
        order[i] = U8.truncate((i + salt) & 15)
    if values.len() < 16:
        return 77
    return values[U8.to_u64(order[salt])]

fn short(values: &[U64], salt: U64, size: U64) -> U64:
    let mut order: [U8; 19] = [7; 19]
    for i in 0..size:
        order[i] = U8.truncate((i + salt) & 15)
    if values.len() < 15:
        return 77
    return values[U8.to_u64(order[salt])]

fn sample(values: &[U64; 4], seed: U64, value: U64) -> U64:
    let mut order: [U64; 12] = [2; 12]
    let s = order.slice_mut()
    match s.at(seed):
        Ok(cell):
            *cell = value
        Err(code):
            return 71
    return (*values)[order[seed]]

fn main(out: Console<Write>, heap: Allocator):
    let mut row: [U64; 32] = [0; 32]
    for i in 0..32:
        row[i] = i * i
    for j in 4..6:
        out.print_int(safe(&row, j))
        out.print_int(seed_bad(&row, j))
        out.print_int(late(&row, j))
        out.print_int(update(&row, j))
        out.print_int(direct(&row, j, &heap))
        out.print_int(prior(&row, j, &heap))
    out.print_int(grow(&heap, &row, 15))
    out.print_int(grow(&heap, &row, 329))
    let Ok(made): Vec<U64> = Vec.filled(&heap, 21, 27) else Err(code):
        return
    out.print_int(select(made.as_slice(), 5, 8))
    out.print_int(short(made.as_slice(), 5, 8))
    let tiny: [U64; 14] = [55; 14]
    out.print_int(select(tiny.slice(), 1, 3))
    out.print_int(short(tiny.slice(), 1, 3))
    made.close()
    let small: [U64; 4] = [3, 5, 8, 13]
    for i in 0..4:
        out.print_int(sample(&small, i, i))
    out.print_int(sample(&small, 13, 19))
"""
    src.write_text(program)
    expected = b"64\n64\n64\n25\n64\n64\n25\n100\n100\n36\n100\n100\n"
    expected += b"13196\n11708\n27\n27\n77\n77\n"
    expected += b"3\n5\n8\n13\n71\n"
    fast = inspected_functions(src, expected, "--allocator")
    slow = inspected_functions(src, expected, "--allocator", WITCHY_NATIVE_OPT_DISABLE="contents")
    for name in ("safe", "direct", "prior", "grow", "select"):
        assert fast[name].count("trapnz") + 1 == slow[name].count("trapnz"), (name, fast[name], slow[name])
    # The original initializer, a helper, a read-modify-write or a
    # destination just one cell too short each defeat the proof. The
    # successful arm of a fallible slice borrow still aliases the table.
    for name in ("seed_bad", "late", "update", "short", "sample"):
        assert fast[name].count("trapnz") and fast[name] == slow[name], (name, fast[name], slow[name])
    for options in (dict(WITCHY_NATIVE_OPT="off"), dict(WITCHY_NATIVE_CHECKED="1"),
                    dict(WITCHY_NATIVE_OPT_BUDGET="1")):
        inspected_functions(src, expected, "--allocator", **options)

    # A later write through an exclusive loan invalidates the earlier fill.
    src.write_text(program.replace("change(item, (j + seed) & 31)", "change(item, (j + seed) + 32)"))
    outcomes = []
    for disabled in ("", "contents"):
        run(compiler, "build", src, "-o", exe, "--target=native", "--profile=release",
            WITCHY_NATIVE_OPT_DISABLE=disabled)
        stopped = subprocess.run([exe, "--output", "--allocator"], capture_output=True, timeout=10)
        assert stopped.returncode, stopped
        outcomes.append((stopped.returncode, stopped.stdout))
    assert outcomes[0] == outcomes[1]


def routing_program():
    src = Path(tmp) / "routing.wy"
    program = """import console
import int
import vec

type Routing:
    inputs: Vec<[U16; 3]>
    outputs: Vec<[U16; 2]>

fn origin(heap: &Allocator) -> Routing:
    let Ok(a): Vec<[U16; 3]> = Vec.filled(heap, 5, [0; 3]) else Err(code):
        unreachable
    let Ok(b): Vec<[U16; 2]> = Vec.filled(heap, 5, [2; 2]) else Err(code):
        unreachable
    let mut inputs = a
    let mut outputs = b
    for row in 0..5:
        let x = inputs.cell_mut(row)
        for col in 0..3:
            (*x)[col] = U16.truncate(row * 3 + col)
        let y = outputs.cell_mut(row)
        (*y)[0] = U16.truncate(row / 2 + 3)
        (*y)[1] = U16.truncate(row)
    return Routing(inputs, outputs)

fn process(r: &Routing, src: &[U64], dst: &mut [U64], row: U64) -> U64:
    let x = r.inputs.cell(row)
    let y = r.outputs.cell(row)
    let a = U16.to_u64((*x)[row % 3])
    let b = U16.to_u64((*y)[row % 2])
    dst[b] = src[a] + row
    return dst[b]

fn fill(heap: &Allocator, r: &Routing, stop: U64) -> U64:
    let Ok(source): Vec<U64> = Vec.filled(heap, 15, 5) else Err(code):
        unreachable
    let Ok(sink): Vec<U64> = Vec.filled(heap, 6, 1) else Err(code):
        unreachable
    let mut work = sink
    let src = source.as_slice()
    let dst = work.as_mut_slice()
    let mut total: U64 = 0
    for i in 0..stop:
        total += process(r, src, dst, i)
    let value = total + dst[3]
    source.close()
    work.close()
    return value

fn main(out: Console<Write>, heap: Allocator):
    let routes = origin(&heap)
    for n in 0..6:
        out.print_int(fill(&heap, &routes, n))
    let Routing(a,b) = routes
    a.close()
    b.close()
"""
    expected = b"1\n10\n16\n23\n34\n43\n"
    return src, program, expected


def check_shared_table_inputs():
    src, program, expected = routing_program()

    def checks(text, **options):
        src.write_text(text)
        code = inspected_functions(src, expected, "--allocator", **options)["process"]
        return code.count("trapnz")

    # A read and a store use different fields, each initialized through
    # a row loan. Both sources cross another private function boundary.
    ref = checks(program, WITCHY_NATIVE_OPT_DISABLE="sharedtables")
    assert checks(program) == ref - 2 == 1  # Keep the checked addition.
    before = "    let mut total: U64 = 0"
    # A second caller with fewer elements defeats only the source proof.
    short = """    let tiny: [U64; 14] = [5; 14]
    let _ = process(r, tiny.slice(), dst, 1)
"""
    assert checks(program.replace(before, short + before)) == ref - 1
    # A second producer whose table has changed defeats both proofs,
    # even though this particular invocation uses a different row.
    altered = """    let mut other = origin(heap)
    let part = other.inputs.cell_mut(0)
    (*part)[0] = 27
    let _ = process(&other, src, dst, 1)
    let Routing(u, v) = other
    u.close()
    v.close()
"""
    assert checks(program.replace(before, altered + before)) == ref
    # Neither a later copy of the counter nor an already used descriptor
    # qualifies as an unchanged input to the proof.
    late = program.replace("""        for col in 0..3:
            (*x)[col] = U16.truncate(row * 3 + col)""", """        let mut index: U64 = 0
        while index < 3:
            index += 1
            let col = index
            (*x)[col - 1] = U16.truncate(row * 3 + col)""")
    assert checks(late) == ref - 1
    use = "    let dst = work.as_mut_slice()"
    assert checks(program.replace(use, "    if work.len() == 0:\n        unreachable\n" + use)) == ref - 1


def check_linked_table_inputs():
    src, program, expected = routing_program()
    # Reading a runtime-built row supplies an index for another owner.
    # The original row argument still needs its own check.
    linked = program.replace("Vec.filled(heap, 5, [2;", "Vec.filled(heap, 15, [2;")
    linked = linked.replace("    dst[b] =", "    let _ = r.outputs.cell(a)\n    dst[b] =")

    def traps(text, **opts):
        src.write_text(text)
        code = inspected_functions(src, expected, "--allocator", **opts)["process"]
        return code.count("trap user1")

    assert traps(linked, WITCHY_NATIVE_OPT_DISABLE="linkedtables") == 3
    assert traps(linked) == 1
    # Mutation of the length leaves the element bound intact. It still
    # invalidates both checks that relied on the original length.
    ret = "    return Routing(inputs, outputs)"
    assert traps(linked.replace(ret, "    let _ = outputs.take_last_mut()\n" + ret)) == 3

    # Use the shortest guaranteed extent. Index 14 needs a check
    # when either producer supplies only fourteen cells.
    def another(n):
        factory = linked[linked.index("fn origin"):linked.index("fn process")]
        alternate = factory.replace("fn origin", "fn alternate").replace("heap, 15,", f"heap, {n},")
        extra = """    let other = alternate(&heap)
    let _ = fill(&heap, &other, 5)
    let Routing(x, y) = other
    x.close()
    y.close()
"""
        return linked.replace("fn process", alternate + "fn process").replace(
            "    let Routing(a,b) = routes", extra + "    let Routing(a,b) = routes")

    assert traps(another(17)) == 1
    assert traps(another(14)) == 2  # Both row reads share the first bounds check.
    src.write_text(another(14).replace("(*x)[row % 3]", "(*x)[2]"))
    failures = []
    for disabled in ("", "linkedtables"):
        run(compiler, "build", src, "-o", exe, "--target=native", "--profile=release",
            WITCHY_NATIVE_OPT_DISABLE=disabled)
        stopped = subprocess.run([exe, "--output", "--allocator"], capture_output=True, timeout=10)
        assert stopped.returncode, stopped
        failures.append((stopped.returncode, stopped.stdout))
    assert failures[0] == failures[1]


def check_bound_inputs():
    src = Path(tmp) / "stride.wy"
    src.write_text("""import console
import vec

type Pair:
    a: U64
    b: U64

fn change(xs: &mut Vec<Pair>, start: U64) -> U64:
    let n = xs.len()
    let mut total: U64 = 0
    let mut i = start
    while i < n:
        let x = xs[i].a
        xs[i].b = x
        total += xs[i].b
        i += 2
    return total

fn main(out: Console<Write>, heap: Allocator):
    let Ok(list): Vec<Pair> = Vec.filled(&heap, 17, Pair(10, 0)) else Err(code):
        return
    let mut data = list
    out.print_int(change(&mut data, 0))
    out.print_int(change(&mut data, 1))
    out.print_int(change(&mut data, 17))
    data.close()
""")
    expected = b"90\n80\n0\n"
    fast = inspected_functions(src, expected, "--allocator")["change"]
    # Isolate the independent routes through the bound input and the
    # stable descriptor in the loop preheader.
    for switch in ("boundinputs", "fieldmotion", "boundinputs,descriptors"):
        alternative = inspected_functions(src, expected, "--allocator", WITCHY_NATIVE_OPT_DISABLE=switch)["change"]
        if switch == "boundinputs,descriptors":
            assert " uge " in alternative and alternative.count("trapnz") == 3, alternative
        else:
            assert " uge " not in alternative and alternative.count("trapnz") == 2, alternative
    slow = inspected_functions(src, expected, "--allocator", WITCHY_NATIVE_OPT_DISABLE="boundinputs,fieldmotion")["change"]
    # A write to an element cannot change the vector's length. Keep
    # both overflow checks, including the one on the final increment.
    assert fast.count("trapnz") == slow.count("trapnz") - 1 == 2, (fast, slow)
    assert " uge " in slow and " uge " not in fast, fast
    inspected_functions(src, expected, "--allocator", WITCHY_NATIVE_CHECKED="1")


def check_distinct_slots():
    source = Path(tmp) / "two-slots.wy"
    source.write_text("""import console
import slots

type SlotId:
    index: U64

impl !Copy for SlotId

type Weight:
    value: F64

type Small:
    value: U8

fn change(item: &mut Small):
    (*item).value = 13

fn weighted(rows: &mut Slots<U64>, first: SlotId, next: SlotId, weight: Weight) -> U64:
    if first.index == next.index:
        return 800
    let Ok(a) = rows.shared(first.index) else Err(_):
        return 801
    let x = *a
    let Ok(y) = rows.take(next.index) else Err(_):
        return 802
    let Ok(z) = rows.take(first.index) else Err(_):
        return 803
    if weight.value * F64.from_u64(x) == 18.0:
        return y + z
    return 804

fn split(rows: &mut Slots<U64>, left: U64, right: U64) -> U64:
    if left == right:
        return 900
    let Ok(a) = rows.shared(left) else Err(_):
        return 901
    let x = *a
    let Ok(y) = rows.take(right) else Err(_):
        return 902
    let Ok(z) = rows.take(left) else Err(_):
        return 903
    return x + y + z

fn same(rows: &mut Slots<U64>, left: U64, right: U64) -> U64:
    let Ok(a) = rows.shared(left) else Err(_):
        return 901
    let x = *a
    let Ok(y) = rows.take(right) else Err(_):
        return 902
    let Ok(z) = rows.take(left) else Err(_):
        return 903
    return x + y + z

fn main(out: Console<Write>, allocator: Allocator):
    let Ok(mut rows): Slots<U64> = Slots.with_capacity(&allocator, 7) else Err(code):
        return
    let _ = rows.insert(3, 51)
    let _ = rows.insert(4, 2)
    out.print_int(split(&mut rows, 3, 3))
    out.print_int(split(&mut rows, 4, 5))
    out.print_int(split(&mut rows, 3, 4))
    out.print_int(split(&mut rows, 3, 4))
    let _ = rows.insert(4, 3)
    let _ = rows.insert(3, 8)
    out.print_int(same(&mut rows, 3, 3))
    out.print_int(same(&mut rows, 4, 3))
    let mut small = Small(1)
    change(&mut small)
    let _ = rows.insert(3, 9)
    let _ = rows.insert(5, U8.to_u64(small.value))
    out.print_int(weighted(&mut rows, SlotId(3), SlotId(3), Weight(2.0)))
    out.print_int(weighted(&mut rows, SlotId(3), SlotId(5), Weight(2.0)))
    out.print_int(weighted(&mut rows, SlotId(3), SlotId(5), Weight(2.0)))
    rows.discard()
""")
    expected = b"900\n902\n104\n901\n903\n902\n800\n22\n801\n"
    fast = inspected_functions(source, expected, "--allocator")
    # Both takes clear their bytes. An unequal index preserves the
    # original byte, even when another key is absent.
    assert fast["split"].count("load.i8 ") == 2, fast["split"]
    assert fast["same"].count("load.i8 ") == 3, fast["same"]
    assert "iconst.i64 903" not in fast["split"] and "iconst.i64 902" in fast["split"]
    assert "iconst.i64 903" in fast["same"]
    # A one-field record carries the same index across the first take.
    # Disabling the scalar wrapper path makes it a stack load again.
    assert fast["weighted"].count("load.i8 ") == 2, fast["weighted"]
    assert "iconst.i64 803" not in fast["weighted"] and "iconst.i64 802" in fast["weighted"]
    # Reusing an earlier load and proving the second test are separate.
    short = inspected_functions(source, expected, "--allocator", WITCHY_NATIVE_OPT_DISABLE="boundinputs")
    assert short["weighted"].count("load.i8 ") == 2 and "iconst.i64 803" in short["weighted"], short["weighted"]
    stacked = inspected_functions(source, expected, "--allocator", WITCHY_NATIVE_OPT_DISABLE="recordcopies")
    assert stacked["weighted"].count("load.i8 ") == 3, stacked["weighted"]
    slow = inspected_functions(source, expected, "--allocator", WITCHY_NATIVE_ALIAS="0")
    assert slow["split"].count("load.i8 ") == 3 and "iconst.i64 903" in slow["split"], slow["split"]
    inspected_functions(source, expected, "--allocator", WITCHY_NATIVE_CHECKED="1")

    # A branded, move-only ticket may still name a vacant cell.
    # After a successful check, a payload update or a take from a
    # different index leaves that cell occupied.
    tickets = fixtures / "slots" / "tickets.wy"
    pool = inspected_functions(tickets, tickets.with_suffix(".expected").read_bytes(), "--allocator")
    for name, reads, present, redundant in [("adjust", 1, 500, 501), ("pair", 2, 504, 505)]:
        code = pool[name]
        assert code.count("load.i8 ") == reads, code
        assert f"iconst.i64 {present}" in code and f"iconst.i64 {redundant}" not in code, code


def check_large_cell():
    # Padding on both sides of the array. The occupied branch must
    # hand back the new input without changing the original row.
    source = Path(tmp) / "padded.wy"
    source.write_text("""import slots
import console

type Image:
    mark: U8
    data: [U64; 10]
    last: U8

fn main(out: Console<Write>, allocator: Allocator):
    let Ok(mut rows): Slots<Image> = Slots.with_capacity(&allocator, 3) else Err(code):
        return
    let mut data: [U64; 10] = [42; 10]
    data[9] = 71
    let Ok(_) = rows.insert_tagged(1, 5, Image(81, data, 29)) else Err(back):
        unreachable
    let Err(back) = rows.insert_tagged(1, 6, Image(83, data, 31)) else Ok(_):
        unreachable
    out.print_int(U8.to_u64(back.mark))
    out.print_int(back.data[9])
    let Ok(row) = rows.take(1) else Err(_):
        unreachable
    out.print_int(U8.to_u64(row.mark))
    out.print_int(row.data[0])
    out.print_int(row.data[9])
    out.print_int(U8.to_u64(row.last))
    let Ok(_) = rows.try_release() else Err(table):
        unreachable
""")
    expected = b"83\n71\n81\n42\n71\n29\n"
    code = inspected_functions(source, expected, "--allocator")["Slots.insert_tagged"]
    assert "load.i8x16" in code and code.count("load.i64 ") < 10, code
    # The occupied test still needs a read. The previous control
    # returned by replacement is dead on the successful path.
    loads = inspected_functions(source, expected, "--allocator", WITCHY_NATIVE_OPT_DISABLE="payloads")
    assert code.count("load.i8 ") + 1 == loads["Slots.insert_tagged"].count("load.i8 "), code
    slow = inspected_functions(source, expected, "--allocator", WITCHY_NATIVE_OPT_DISABLE="recordcopies")
    assert "load.i8x16" not in slow["Slots.insert_tagged"], slow["Slots.insert_tagged"]
    inspected_functions(source, expected, "--allocator", WITCHY_NATIVE_CHECKED="1")


def check_returned_guards():
    source = Path(tmp) / "rows.wy"
    source.write_text("""import console
import slots

fn probe(rows: &Slots<U64>, i: U64, value: U64) -> Result<U64, U64>:
    let mut at = i
    while at < i + 3:
        match rows.shared(at):
            Ok(actual):
                if *actual == value:
                    return Ok(at)
            Err(code):
                if code != 1:
                    return Err(code)
        at += 1
    return Err(i)

fn lookup(rows: &Slots<U64>, i: U64, value: U64) -> U64:
    let Ok(index) = probe(rows, i, value) else Err(_):
        return 999
    let Ok(item) = rows.shared(index) else Err(_):
        return 777
    return *item

fn edit(rows: &mut Slots<U64>, i: U64, value: U64) -> U64:
    let Ok(index) = probe(&*rows, i, value) else Err(_):
        return 999
    let Ok(item) = rows.borrow_mut(index) else Err(_):
        return 777
    *item += 7
    let Ok(previous) = rows.take(index) else Err(_):
        return 888
    return previous

fn update(rows: &mut Slots<U64>, i: U64, value: U64) -> U64:
    let Ok(item) = rows.borrow_mut(i) else Err(_):
        return 111
    *item += value
    let Ok(previous) = rows.take(i) else Err(_):
        return 222
    return previous

fn remove(rows: &mut Slots<U64>, i: U64, value: U64) -> U64:
    let Ok(index) = probe(&*rows, i, value) else Err(_):
        return 888
    let Ok(old) = rows.take(index) else Err(_):
        return 777
    if let Ok(actual) = rows.shared(index):
        return *actual
    return old + 1

fn main(out: Console<Write>, allocator: Allocator):
    let Ok(mut rows): Slots<U64> = Slots.with_capacity(&allocator, 7) else Err(code):
        return
    let _ = rows.insert(3, 51)
    out.print_int(lookup(&rows, 3, 51))
    out.print_int(lookup(&rows, 4, 51))
    out.print_int(lookup(&rows, 3, 52))
    out.print_int(lookup(&rows, 7, 0))
    out.print_int(remove(&mut rows, 1, 51))
    out.print_int(lookup(&rows, 3, 51))
    let _ = rows.insert(3, 68)
    out.print_int(lookup(&rows, 1, 68))
    out.print_int(edit(&mut rows, 4, 68))
    out.print_int(edit(&mut rows, 2, 68))
    out.print_int(edit(&mut rows, 2, 68))
    let _ = rows.insert(3, 100)
    out.print_int(update(&mut rows, 3, 9))
    out.print_int(update(&mut rows, 3, 90))
    rows.discard()
""")
    expected = b"51\n999\n999\n999\n52\n999\n68\n999\n75\n999\n109\n111\n"
    report = source.with_suffix(".tsv")
    fast = inspected_functions(source, expected, "--allocator", WITCHY_NATIVE_OPT_REPORT=str(report))
    with report.open() as stream:
        rows = {r["instance_key"].split("@")[0]: r for r in csv.DictReader(stream, delimiter="\t")
                if r["pass"] == "retguards"}
    assert rows["probe"]["status"] == "published", rows
    assert "word=1,byte=1,loads=3" in rows["lookup"]["decisions"], rows
    assert "load.i8" not in fast["lookup"] and "call " in fast["lookup"], fast["lookup"]
    # A value update preserves the control byte. A take still clears
    # it, including when a private lookup supplied the index.
    assert fast["update"].count("load.i8 ") == 1, fast["update"]
    assert "load.i8 " not in fast["edit"] and "call " in fast["edit"], fast["edit"]
    together = inspected_functions(source, expected, "--allocator", WITCHY_NATIVE_OPT_DISABLE="ownerfields")
    assert together["update"].count("load.i8 ") == 2, together["update"]
    assert "load.i8 " in together["edit"], together["edit"]
    slow = inspected_functions(source, expected, "--allocator", WITCHY_NATIVE_OPT_DISABLE="retguards")
    assert "load.i8" in slow["lookup"], slow["lookup"]
    inspected_functions(source, expected, "--allocator", WITCHY_NATIVE_CHECKED="1")


def check_length_guards():
    source = Path(tmp) / "lengths.wy"
    source.write_text("""import console
import vec

fn checksum(out: &Console<Write>, data: &Vec<U8>, first: U64) -> U64:
    let mut i = first
    let mut sum: U64 = 0
    while i < data.len():
        let value = U8.to_u64(data[i])
        if value > 3:
            out.print_int(i)
        sum += value
        i += 1
    return sum

fn main(out: Console<Write>, allocator: Allocator):
    let Ok(list): Vec<U8> = Vec.with_capacity(&allocator, 4) else Err(code):
        return
    let mut data = list
    for i in 0..4:
        let _ = data.push_mut(&allocator, U8.truncate(i + 1))
    out.print_int(checksum(&out, &data, 0))
    out.print_int(checksum(&out, &data, 2))
    out.print_int(checksum(&out, &data, 4))
    data.close()
""")
    source.with_suffix(".expected").write_bytes(b"3\n10\n3\n7\n0\n")
    report = source.with_suffix(".tsv")
    fast = body(source, "checksum", "--allocator", WITCHY_NATIVE_OPT_REPORT=str(report))
    with report.open() as stream:
        rows = [r for r in csv.DictReader(stream, delimiter="\t")
                if r["pass"] == "guards" and r["instance_key"].startswith("checksum@")]
    assert any(r["folded"] == "1" and "=proved-check" in r["decisions"] for r in rows), rows
    # Keep the checked sum. Only the repeated index comparison goes away.
    assert fast.count("trapnz") == 1 and "uadd_overflow" in fast, fast
    for switch in ("guardchecks", "guards", "dominators"):
        slow = body(source, "checksum", "--allocator", WITCHY_NATIVE_OPT_DISABLE=switch)
        assert slow.count("trapnz") == 2 and "uge" in slow, slow


def check_read_schedule():
    import struct
    source = Path(tmp) / "rotate.wy"
    # All input values must be captured before rotation. In particular
    # read[1] cannot cross the first write even though its use is later.
    n = 26
    source.write_text(f"""import console
import float

fn rotate(data: &mut [F64; {n}], change: F64):
""" + "".join(f"    let value{i} = data[{i}]\n" for i in range(n))
        + "".join(f"    data[{(i + 1) % n}] = value{i} + change\n" for i in range(n))
        + f"""
fn main(out: Console<Write>):
    let mut data: [F64; {n}] = [0.0; {n}]
    for i in 0..{n}:
        data[i] = F64.from_u64(i)
    rotate(&mut data, 1.5)
    rotate(&mut data, 2.5)
    for i in 0..{n}:
        out.print_int(F64.bits(data[i]))
""")
    bits = lambda x: struct.unpack("<Q", struct.pack("<d", x))[0]
    source.with_suffix(".expected").write_text("".join(f"{bits((i - 2) % n + 4.0)}\n" for i in range(n)))
    code, decision = reported_body(source, "rotate", "pressure", stage="placement",
                                   WITCHY_NATIVE_OPT_DISABLE="fieldpairs")
    assert "=before(" in decision, decision
    assert code.count("load.f64") == n and code.split("store", 1)[0].count("load.f64") == 2, code
    for opts in ({"WITCHY_NATIVE_OPT_DISABLE": "pressure"}, {"WITCHY_NATIVE_OPT_BUDGET": "1"},
                 {"WITCHY_NATIVE_OPT_DISABLE": "fields"}, {"WITCHY_NATIVE_OPT": "off"}):
        slow = body(source, "rotate", **opts)
        assert slow.split("store", 1)[0].count("load.f64") == n, slow
    if platform.machine() in ("arm64", "aarch64", "x86_64", "AMD64"):
        packed, decision = reported_body(source, "rotate", "pressure", stage="placement")
        assert "paired=" in decision and "load.f64x2" in packed, (decision, packed)
        assert "load.f64x2" not in body(source, "rotate", WITCHY_NATIVE_OPT_DISABLE="pairs")

        # Preserve lane order and a scalar reduction, including results
        # with signed zero, infinities and a NaN.
        source.write_text(f"""import console
import float

fn update(data: &mut [F64; {n}], gain: F64, bias: F64, divisor: F64) -> F64:
""" + "".join(f"    let v{i} = (data[{i}] * gain + bias) / divisor\n" for i in range(n))
            + "".join(f"    data[{i}] = v{i}\n" for i in range(n)) + f"""
    return v0 + v1 + v3 + v4

fn main(out: Console<Write>):
    let mut data: [F64; {n}] = [0.0; {n}]
    for i in 0..{n}:
        data[i] = F64.from_u64(i)
    out.print_int(F64.bits(update(&mut data, -1.0, -0.0, 1.0)))
    for i in 0..{n}:
        out.print_int(F64.bits(data[i]))
    out.print_int(F64.bits(update(&mut data, 1.0, -0.0, 0.0)))
    for i in 0..{n}:
        out.print_int(F64.bits(data[i]))
""")
        expected = ([bits(-8.0)] + [bits(-float(i)) for i in range(n)]
                    + [0x7ff8000000000000] * 2 + [0xfff0000000000000] * (n - 1))
        source.with_suffix(".expected").write_text("".join(f"{x}\n" for x in expected))
        code, decision = reported_body(source, "update", "pressure", stage="placement")
        assert "paired=13" in decision and "load.f64x2" in code, (decision, code)
        assert "load.f64x2" not in body(source, "update", WITCHY_NATIVE_OPT_DISABLE="fieldpairs")


def check_stack_overwrites():
    source = Path(tmp) / "paint.wy"
    source.write_text("""import console

fn at(input: &[U64; 8], i: U64) -> U64:
    return input[i]

fn paint(seed: U64, index: U64) -> U64:
    let mut a: [U64; 8] = [seed; 8]
    a[0] = 1
    a[1] = 3
    a[2] = 4
    a[3] = 5
    a[4] = 6
    return at(&a, index)

fn main(out: Console<Write>):
    for i in 0..8:
        out.print_int(paint(i, i))
""")
    source.with_suffix(".expected").write_text("1\n3\n4\n5\n6\n5\n6\n7\n")
    fast, decision = reported_body(source, "paint", "frames", **isolated)
    assert decision.count("=overwritten") == 5, (decision, fast)
    for feature in ("initializers", "frames", "overwrites"):
        slow = body(source, "paint", WITCHY_NATIVE_OPT_DISABLE=feature, **isolated)
        assert fast.count("store") + 5 == slow.count("store"), (fast, slow)


def check_fixed_and_wide():
    import struct

    source = Path(tmp) / "numeric.wy"
    source.write_text("""import console
import float

type Item:
    x: F64
    change: F64

fn update(items: &mut [Item; 6]):
    for i in 0..6:
        let mut j = i + 1
        while j < 6:
            let amount = items[i].x + items[j].x
            items[i].change += amount
            items[j].change -= amount
            j += 1
    for i in 0..6:
        items[i].x += items[i].change

fn visit(values: &mut [U64; 6]) -> U64:
    let mut cursor: U64 = 2
    while cursor < 6:
        values[cursor] += cursor
        cursor += 1
    return cursor

fn shorten(values: &mut [U64; 6]):
    let mut stop: U64 = 5
    let mut i: U64 = 0
    while i < stop:
        values[i] += 10
        stop -= 1
        i += 1

fn jump(values: &mut [U64; 6]):
    let mut i: U64 = 1
    while i < 6:
        values[i] += 100
        i += 2

fn increase(out: &Console<Write>, a: U64, b: U64, top: U64):
    let low = U64.wrapping_add(a, b)
    let flag: U64 = if b > low: 1 else: 0
    let high = U64.wrapping_add(flag, top)
    out.print_int(low)
    out.print_int(high)

fn decrease(out: &Console<Write>, a: U64, b: U64, top: U64):
    let low = U64.wrapping_sub(a, b)
    let flag: U64 = if a < b: 1 else: 0
    let high = U64.wrapping_sub(top, flag)
    out.print_int(low)
    out.print_int(high)

fn unrelated(out: &Console<Write>, a: U64, b: U64, c: U64):
    let low = U64.wrapping_add(a, b)
    let flag: U64 = if low < c: 1 else: 0
    out.print_int(U64.wrapping_add(a, flag))
    let other: U64 = if low < a: 1 else: 0
    out.print_int(U64.wrapping_add(low, other))

fn borrow(out: &Console<Write>, x: U64, y: U64, old: U64):
    let diff = U64.wrapping_sub(x, y)
    let needed: U64 = if x < y: 1 else: 0
    out.print_int(diff)
    out.print_int(if x == y: old else: needed)

fn mix(data: &mut [U64], seed: U64):
    let mut carry = seed
    for i in 0..data.len():
        let x = data[i]
        let sum = U64.wrapping_add(x, carry)
        let overflow: U64 = if sum < x: 1 else: 0
        carry = U64.wrapping_add(x, overflow)
        data[i] = sum

fn different(data: &mut [U64], seed: U64):
    let mut i: U64 = 1
    while i < data.len():
        data[i] = if data[i] > seed: i else: seed
        i += 1

fn orbit(out: &Console<Write>, n: U64, end: F64):
    for x in 0..n:
        let speed = F64.from_u64(x) / 4.0
        let mut value = 0.0
        let mut total = 0.0
        let mut i: U64 = 0
        while i < 23 && value < end:
            value = value + speed
            total = total + value
            i += 1
        out.print_int(x)
        out.print_int(i)
        out.print_int(F64.bits(total))
        out.print_int(F64.bits(speed))

fn sampled(out: &Console<Write>, a: &[F64], b: &[F64], stop: U64):
    for x in 0..a.len():
        let rate = a[x] * 0.5 + b[x]
        let mut value = 0.0
        let mut total = 1.0
        let mut i: U64 = 0
        while i < 21 && value < 4.0:
            value = value + rate
            total = total + value
            i += 1
        out.print_int(i)
        out.print_int(F64.bits(total))
        out.print_int(F64.bits(rate))
        if x == stop:
            break

fn changing(out: &Console<Write>, a: &mut [F64]):
    for x in 0..a.len():
        let rate = a[x]
        let mut value = 0.0
        let mut i: U64 = 0
        while i < 17 && value < 2.0:
            value = value + rate
            value = value * 2.0
            i += 1
        if x == 0:
            a[1] = 4.0
        out.print_int(i)

fn classify(out: &Console<Write>, starts: &[F64], stop: U64):
    for x in 0..starts.len():
        let mut value = starts[x]
        let mut step = 1.0
        let mut i: U64 = 0
        while i < 18 && value < 1.0:
            value = value + step
            step = 0.0 - step
            i += 1
        out.print_int(x)
        if value < 1.0:
            out.print_int(1)
        else:
            out.print_int(0)
        if x == stop:
            break

fn disclose(out: &Console<Write>, n: U64):
    for x in 0..n:
        let mut value = F64.from_u64(x)
        let mut step = 1.0
        let mut i: U64 = 0
        while i < 18 && value < 3.0:
            value = value + step
            step = 0.0 - step
            i += 1
        if value < 3.0:
            out.print_int(i)
        else:
            out.print_int(99)

fn stride(out: &Console<Write>, n: U64):
    let mut index: U64 = 0
    while index < n:
        let x = index
        index += 1
        let speed = F64.from_u64(x) / 8.0
        let mut a = speed
        let mut b = 1.0
        let mut i: U64 = 0
        while i < 19 && a < 2.0:
            a = a + b
            b = b + speed
            i += 1
        out.print_int(F64.bits(b))
        if x == 0:
            index += 1

fn change(out: &Console<Write>, n: U64, sign: F64):
    let mut factor = sign
    for x in 0..n:
        let mut count = 0.0
        let seed = factor
        let mut product = 1.0
        let mut i: U64 = 0
        while i < 17 && 19.0 >= count:
            count = count + 1.0
            product = product * factor
            i += 1
        if x == 5:
            break
        out.print_int(F64.bits(product))
        out.print_int(F64.bits(seed))
        factor = -factor

fn noisy(out: &Console<Write>, n: U64):
    for x in 0..n:
        let mut a = F64.from_u64(x)
        let mut b = 1.0
        let mut i: U64 = 0
        while i < 16 && a <= 2.0:
            a = a + b
            b = b * 2.0
            out.print_int(i)
            i += 1

fn twice(out: &Console<Write>, x: F64):
    out.print_int(F64.bits(x * 2.0))
    out.print_int(F64.bits(2.0 * x))

fn main(out: Console<Write>):
    let mut data: [Item; 6] = [Item(1.0, 0.0); 6]
    update(&mut data)
    for i in 0..6:
        out.print_f64(data[i].x, 1)
    let mut words: [U64; 6] = [0; 6]
    out.print_int(visit(&mut words))
    shorten(&mut words)
    jump(&mut words)
    for i in 0..6:
        out.print_int(words[i])
    increase(&out, 18446744073709551615, 2, 18446744073709551615)
    increase(&out, 5, 2, 9)
    decrease(&out, 0, 1, 0)
    decrease(&out, 5, 5, 9)
    unrelated(&out, 1, 2, 4)

    borrow(&out, 10, 3, 1)
    borrow(&out, 4, 4, 1)
    borrow(&out, 2, 5, 0)
    let mut values: [U64; 11] = [18446744073709551615; 11]
    for n in 0..12:
        let part = values.slice_mut().part(0, n)
        mix(part, n)
        for i in 0..part.len():
            out.print_int(part[i])
    different(values.slice_mut(), 4)
    out.print_int(values[7])
    orbit(&out, 0, 7.0)
    orbit(&out, 9, 3.0)
    orbit(&out, 3, 0.0 / 0.0)
    let mut rates: [F64; 9] = [0.25, 0.0, 1.0, 7.0, 0.5, 0.25, 4.0, 2.0, 5.0]
    let extra: [F64; 9] = [0.0; 9]
    for n in 0..10:
        sampled(&out, rates.slice().part(0, n), extra.slice(), n)
        if n > 0:
            sampled(&out, rates.slice(), extra.slice().part(0, n), n - 1)
    changing(&out, rates.slice_mut().part(0, 2))
    let starts: [F64; 11] = [0.0, -1.0, -0.0, 2.0, 0.0 / 0.0, -2.0, -1.0, 0.5, 3.0, -1.0, 0.0]
    for n in 0..12:
        classify(&out, starts.slice().part(0, n), n)
    classify(&out, starts.slice(), 2)
    disclose(&out, 5)
    stride(&out, 8)
    change(&out, 10, 0.0)
    change(&out, 4, 2.0)
    noisy(&out, 4)
    twice(&out, -0.0)
    twice(&out, F64.from_bits(1))
    twice(&out, F64.from_bits(9218868437227405311))
    twice(&out, F64.from_bits(9218868437227405312))
    twice(&out, F64.from_bits(9218868437227405313))
""")
    expected = (b"11.0\n7.0\n3.0\n-1.0\n-5.0\n-9.0\n6\n10\n110\n12\n103\n4\n105\n"
                b"1\n0\n7\n9\n18446744073709551615\n18446744073709551615\n0\n9\n2\n3\n"
                b"7\n0\n0\n1\n18446744073709551613\n1\n")
    mask = (1 << 64) - 1
    words = [mask] * 11
    for n in range(12):
        carry = n
        for i in range(n):
            value = words[i] + carry
            carry = (words[i] + (value >> 64)) & mask
            words[i] = value & mask
            expected += f"{words[i]}\n".encode()
    expected += f"{7 if words[7] > 4 else 4}\n".encode()
    # The first lane can hit the iteration limit before another starts.
    # In change, the outer suffix flips the sign of a captured operand.
    def bits(value):
        return struct.unpack("Q", struct.pack("d", value))[0]

    lanes = []
    for end, n in ((3.0, 9), (float("nan"), 3)):
        for x in range(n):
            value = total = 0.0
            i = 0
            while i < 23 and value < end:
                value += x / 4.0
                total += value
                i += 1
            lanes.extend((x, i, bits(total), bits(x / 4.0)))
    rates = (0.25, 0.0, 1.0, 7.0, 0.5, 0.25, 4.0, 2.0, 5.0)
    for n in range(1, 10):
        # Shorter second view must never be read past the early break.
        for speed in rates[:n] * 2:
            value, total, i = 0.0, 1.0, 0
            while i < 21 and value < 4.0:
                value += speed * 0.5
                total += value
                i += 1
            lanes.extend((i, bits(total), bits(speed * 0.5)))
    lanes.extend((3, 1))
    # A zero first fails after one step. Another step would make it
    # pass again if the vector loop did not remember earlier failures.
    results = (0, 1, 0, 0, 0, 1, 1, 0, 0, 1, 0)
    for n in (*range(12), 3):
        for x, flag in enumerate(results[:n]):
            lanes.extend((x, flag))
    lanes.extend((18, 18, 99, 99, 99))
    for x in (0, 2, 3, 4, 5, 6, 7):
        speed = a = x / 8.0
        b = 1.0
        for _ in range(19):
            if a >= 2.0:
                break
            a += b
            b += speed
        lanes.append(bits(b))
    for factor, n in ((0.0, 5), (2.0, 4)):
        for _ in range(n):
            lanes.extend((bits(factor ** 17), bits(factor)))
            factor = -factor
    lanes.extend((0, 1, 0, 1, 0))
    for word in (1 << 63, 2, 9218868437227405312, 9218868437227405312, 9221120237041090560):
        lanes.extend((word, word))
    expected += "".join(f"{v}\n" for v in lanes).encode()
    for mode in ("default", "disabled", "budget"):
        report = source.with_suffix("." + mode + ".tsv")
        opts = dict(WITCHY_NATIVE_INLINING="off", WITCHY_NATIVE_ARGUMENTS="off",
                    WITCHY_NATIVE_CLIF="", WITCHY_NATIVE_OPT_REPORT=str(report))
        if mode == "disabled":
            opts["WITCHY_NATIVE_OPT_DISABLE"] = "fixedloops,carries,wordloops,recurrences,double"
        if mode == "budget":
            opts["WITCHY_NATIVE_OPT_BUDGET"] = "1"
        result = run(compiler, "build", source, "-o", exe, "--target=native",
                     "--profile=release", **opts)
        actual = run(exe, "--output").stdout
        assert actual == expected, (mode, actual)
        with report.open() as stream:
            rows = {(r["pass"], r["instance_key"].split("@")[0]): r
                    for r in csv.DictReader(stream, delimiter="\t") if r["stage"] != "motion"}
        active = mode == "default"
        for name, count in (("update", 2), ("visit", 1), ("shorten", 0), ("jump", 0)):
            row = rows["unroll", name]
            assert row["decisions"].count("fixed-array") == count * active, row
        assert ("grouped-stores=" in rows["regions", "update"]["decisions"]) == active
        for name in ("mix", "different"):
            row = rows["wordloops", name]
            assert int(row["partial"]) == int(active and name == "mix"), row
            assert ("+offsets=6" in row["decisions"]) == (active and name == "mix"), row
        for name in ("increase", "decrease", "borrow", "mix", "unrelated"):
            row = rows["carries", name]
            assert int(row["forwarded"]) == int(active and name in ("increase", "decrease", "mix")), row
        code = result.stderr.decode()
        for name in ("orbit", "change", "stride", "noisy"):
            row = rows["pairs", name]
            assert ("f64x2:recurrence" in row["decisions"]) == (active and name != "noisy"), row
            assert ("+saved-seeds" in row["decisions"]) == (active and name == "orbit"), row
        row = rows["pairs", "sampled"]
        assert ("+saved-seeds+indexed" in row["decisions"]) == active, row
        assert "recurrence" not in rows["pairs", "changing"]["decisions"]
        assert ("+mask(" in rows["pairs", "classify"]["decisions"]) == active, rows["pairs", "classify"]
        assert "+mask(" not in rows["pairs", "disclose"]["decisions"]
        classify = code.split("; classify after Cranelift's mid-end\n")[1].split("}")[0]
        assert classify.count("vhigh_bits") == int(active), classify
        assert ("shuffle " in classify) == active, classify
        sampled = code.split("; sampled after Cranelift's mid-end\n")[1].split("}")[0]
        assert ("f64x2" in sampled) == active, sampled
        twice = code.split("; : twice as lowered\n")[1].split("}")[0]
        assert ("fmul" in twice) == (mode == "disabled"), twice
        assert ("fadd" in twice) == (mode != "disabled"), twice
        update = code.split("; update after Cranelift's mid-end\n")[1].split("}")[0]
        assert ("brif" not in update) == active, update
        if active:
            for name, op in (("increase", "iadd"), ("decrease", "isub")):
                body = code.split(f"; {name} after Cranelift's mid-end\n")[1].split("}")[0]
                assert "isplit" in body and op in body, body


def check_literal():
    literal = Path(tmp) / "literal.wy"
    sample = fixtures.parents[1] / "benchmarks/witchy/parts/literal-read.wy"
    literal.write_text(sample.read_text().replace("1000000", "3"))
    literal.with_suffix(".expected").write_bytes(b"2727\n")
    report = Path(tmp) / "literal.tsv"
    fast = body(literal, "main", WITCHY_NATIVE_OPT_REPORT=str(report))
    image = exe.read_bytes()
    with report.open() as stream:
        active = list(csv.DictReader(stream, delimiter="\t"))
    remap, = [r for r in active if r["instance"] == "0" and r["pass"] == "literals"]
    assert remap["status"] == "applied", remap
    sites = remap["decisions"]
    prepared = re.findall(r"(fn\d+)=prepare", sites)
    calls = re.findall(r"inst\d+/(fn\d+)=inline", sites)
    assert len(prepared) == int(remap["prepared"]) and set(calls) <= set(prepared), remap
    assert len(calls) == int(remap["inlined"]) > 0, remap
    assert sites.count("=forward") == int(remap["forwarded"]), remap
    for row in active:
        if row["pass"] in ("scalar", "revisit"):
            edits = sum(int(row[key]) for key in ("forwarded", "removed", "folded", "branches"))
            assert len(re.findall(r"inst\d+=", row["decisions"])) == edits, row
    disabled = Path(tmp) / "off.tsv"
    slow = body(literal, "main", WITCHY_NATIVE_OPT="off", WITCHY_NATIVE_OPT_REPORT=str(disabled))
    with disabled.open() as stream:
        rows = list(csv.DictReader(stream, delimiter="\t"))
    assert {row["status"] for row in rows} == {"disabled"}
    # Candidate summaries report their untouched allowance under global off.
    summaries = [r for r in rows if r["pass"] == "arithmetic"]
    assert summaries and all(r["stage"] == "summary" and r["visits"] == "0"
                             and r["decisions"] == "remaining=65536" for r in summaries)
    streams, = [r for r in rows if r["pass"] == "stdio"]
    assert streams["stage"] == "plan" and streams["visits"] == "0"
    assert streams["decisions"] == "input=absent,output=shared"
    rows = [r for r in rows if r["pass"] not in ("arithmetic", "stdio")]
    assert all(not row["decisions"] for row in rows)
    # These checks only report candidate instances.
    for name, stage in (("writers", "schedule"), ("frames", "post-simplify"), ("latecounts", "post-simplify")):
        candidates = [r for r in rows if r["pass"] == name]
        assert candidates and all(r["stage"] == stage and r["visits"] == "0" for r in candidates)
        rows = [r for r in rows if r["pass"] != name]
    passes = {"calls", "aggregates", "pairs", "scan", "unroll", "literals",
              "specialize", "captures", "edges", "scalar", "guards", "regions", "divisors", "shifts", "effects", "induction", "unswitch", "reductions", "fold", "placement", "quotient", "carries", "wordloops", "selects", "columns", "linear"}
    for instance in {row["instance"] for row in rows}:
        assert {row["pass"] for row in rows if row["instance"] == instance} == passes
    assert fast.count("call fn") < slow.count("call fn"), (fast, slow)
    # Tag threading also simplifies this caller independently of literal folding.
    without_literals = body(literal, "main", WITCHY_NATIVE_OPT_DISABLE="literals")
    assert without_literals.count("call fn") == slow.count("call fn")
    # The text ID can now stay in a register without literal inlining.
    # Isolate the independent stack promotion by disabling that path too.
    no_inline = "literals,edges,linear"
    wrapper = body(literal, "main", WITCHY_NATIVE_OPT_DISABLE=no_inline)
    assert wrapper.count("load.i64 ") < slow.count("load.i64 ")
    assert wrapper.count("call fn") == slow.count("call fn")
    stack = no_inline + ",recordcopies"
    assert slow == body(literal, "main", WITCHY_NATIVE_OPT_DISABLE=stack)
    slots = body(literal, "main", WITCHY_NATIVE_OPT_DISABLE=stack,
                 WITCHY_NATIVE_PROMOTION="broad")
    assert slots.count("load.i64 ") < slow.count("load.i64 ")
    assert slots.count("call fn") == slow.count("call fn")
    assert slow == body(literal, "main", WITCHY_NATIVE_OPT_DISABLE=stack + ",fragments",
                        WITCHY_NATIVE_PROMOTION="broad")
    assert fast == body(literal, "main") and exe.read_bytes() == image
    for options, reason in [
        (dict(WITCHY_NATIVE_OPT="typo"), b"expected WITCHY_NATIVE_OPT"),
        (dict(WITCHY_NATIVE_OPT_DISABLE="typo"), b"unknown native optimization"),
    ]:
        run(compiler, "build", literal, "-o", exe, "--target=native",
            reject=reason, **options)
    print("Optimization checks passed")


def check_lane_values():
    # The same inputs cross a read loan, an indirect call result, a small
    # private record ABI and an effectful temporary with a dynamic index.
    src = Path(tmp) / "lanes.wy"
    src.write_text("""import console
import float

type Point:
    x: F64
    y: F64
    z: F64
    w: F64

fn scale(p: Point, k: F64) -> Point:
    return Point(p.x * k, p.y * k, p.z * k, p.w * k)

fn coordinates(a: [F64; 4], b: &[F64; 4]) -> [F64; 4]:
    let mut out: [F64; 4] = [0.0; 4]
    for j in 0..4:
        out[j] = a[j] * (*b)[j] + 1.0
    return out

fn where(a: [F64; 4], b: [F64; 4], flags: U64) -> U64:
    let data = coordinates(a, &b)
    let mut result = flags
    for j in 0..4:
        if data[j] > 9.0:
            result = result | (8 >> j)
    return result

fn choose(a: Point, factor: F64, apply: Bool) -> Point:
    if apply:
        return scale(a, factor)
    return a

fn updated(x: [U64; 4], y: U64) -> [U64; 4]:
    let mut out: [U64; 4] = [0; 4]
    for k in 0..4:
        out[k] = U64.wrapping_add(x[k], y) ^ 1
    return out

fn add(x: &mut U64, y: U64) -> U64:
    *x = *x + 1
    return y

fn values(x: &mut U64, n: U64) -> [U64; 4]:
    return [add(x, n), add(x, n + 10), add(x, n + 20), add(x, n + 30)]

fn pick(x: &mut U64, n: U64, i: U64) -> U64:
    return values(&mut *x, n)[add(&mut *x, i)]

fn main(console: Console<Write>):
    let a: [F64; 4] = [1.0, 4.0, 0.0, 3.0]
    let b: [F64; 4] = [8.0, 3.0, 16.0, 5.0]
    console.print_int(where(a, b, 128))
    console.print_int(where(a, a, 64))
    let p = Point(1.25, -2.0, 3.0, 4.5)
    let q = choose(p, 4.0, true)
    let mut r = choose(q, 3.0, false)
    r.z = r.z + 1.0
    console.print_f64(r.x + r.y + r.z + r.w, 1)
    let z: [U64; 4] = [18446744073709551615, 0, 5, 7]
    let v = updated(z, 1)
    console.print_int(v[0] + v[1] + v[2] + v[3])
    let mut calls: U64 = 0
    for i in 0..4:
        console.print_int(pick(&mut calls, i, i))
    console.print_int(calls)
""")
    src.with_suffix(".expected").write_text("133\n69\n28.0\n17\n0\n11\n22\n33\n20\n")

    def inspect(**options):
        result = run(compiler, "build", src, "-o", exe, "--target=native",
                     "--profile=release", WITCHY_NATIVE_CLIF="", **options)
        assert run(exe, "--output").stdout == src.with_suffix(".expected").read_bytes()
        return {name: text for name, text in re.findall(
            r"; (\w+) after Cranelift's mid-end\n([^}]+)", result.stderr.decode())}

    code = inspect()
    assert "call " not in code["where"] and "stack_addr" not in code["where"], code["where"]
    assert code["where"].count("fcmp gt") == 2 and code["where"].count("fmul") == 2, code["where"]
    assert "-> f64x2, f64x2" in code["choose"] and "call " not in code["choose"], code["choose"]
    assert "-> i64x2, i64x2" in code["updated"] and "stack_addr" not in code["updated"], code["updated"]
    assert "select " in code["pick"] and "stack_addr" not in code["pick"], code["pick"]
    assert "trapnz" in code["pick"], code["pick"]
    # Force real calls at both ends of the new convention.
    separate = inspect(**isolated)
    assert "call " in separate["choose"] and "-> f64x2, f64x2" in separate["choose"]
    old = inspect(WITCHY_NATIVE_OPT_DISABLE="arrays,temporaries")
    assert "f64x2" not in old["choose"] and "stack_addr" in old["pick"]
    inspect(WITCHY_NATIVE_CHECKED="1")


def check_call_ranges():
    src = Path(tmp) / "relay.wy"
    src.write_text("""import console

fn inspect(values: &[U64], i: U64, scale: U64) -> U64:
    return values[i] ^ (scale * 17 + i)

fn relay(values: &[U64], i: U64, scale: U64) -> U64:
    return inspect(values, i, scale)

fn adjust(n: U64) -> U64:
    return n * 11

fn measured(values: &[U64]) -> U64:
    return adjust(values.len() + 3)

fn maybe(values: &[U64], i: U64) -> U64:
    if i == 4:
        return 19
    return values[i]

fn overflow(a: U64, b: U64) -> U64:
    return a * b

fn decode(value: Option<U64>) -> U64:
    match value:
        Some(n):
            return n
        None:
            return 88

fn tunnel(value: Option<U64>) -> U64:
    return decode(value)

fn produce(n: U64) -> Option<U64>:
    return Some(n)

fn different(n: U64) -> Option<U64>:
    if n == 0:
        return None
    return Some(n)

fn mixed(value: Option<U64>) -> U64:
    match value:
        Some(n):
            return n
        None:
            return 46

fn reduce(values: &[U64], n: U64) -> U64:
    if n == 0:
        return values.len()
    return reduce(values, n - 1)

fn safe_shift(n: U64) -> U64:
    return 1 << n

fn lookup(table: &[U64], data: &[U8]) -> U64:
    let mut result: U64 = 0
    for byte in data:
        result = result | table[U8.to_u64(*byte)]
    return result

fn smaller(table: &[U64], data: &[U8]) -> U64:
    let mut result: U64 = 0
    for byte in data:
        result = result | table[U8.to_u64(*byte)]
    return result

fn main(console: Console<Write>):
    let mut table: [U64; 256] = [2; 256]
    table[255] = 1
    let input: [U8; 2] = [0, 255]
    console.print_int(lookup(table.slice(), input.slice()))
    console.print_int(smaller(table.slice().part(0, 255), input.slice().part(0, 1)))
    let a: [U64; 4] = [10, 11, 12, 13]
    let b: [U64; 6] = [0, 1, 2, 3, 4, 5]
    console.print_int(relay(a.slice(), 1, 7))
    console.print_int(relay(b.slice(), 2, 5))
    console.print_int(measured(b.slice()))
    console.print_int(maybe(a.slice(), 0))
    console.print_int(maybe(a.slice(), 4))
    console.print_int(overflow(18446744073709551615, 1))
    console.print_int(overflow(2, 17))
    let present: Option<U64> = Some(31)
    console.print_int(tunnel(present))
    let other: Option<U64> = Some(74)
    console.print_int(tunnel(other))
    console.print_int(tunnel(produce(22)))
    console.print_int(safe_shift(2))
    console.print_int(safe_shift(63))
    console.print_int(mixed(different(0)))
    console.print_int(mixed(different(9)))
    console.print_int(reduce(b.slice(), 3))
""")
    src.with_suffix(".expected").write_text("3\n2\n115\n85\n99\n10\n19\n18446744073709551615\n34\n31\n74\n22\n4\n9223372036854775808\n46\n9\n6\n")

    def inspect(**options):
        return inspected_functions(src, src.with_suffix('.expected').read_bytes(), **isolated, **options)

    # One helper sees lengths four and six. Both cover the entire index
    # interval. Multiplication and addition fit for all combinations.
    code = inspect()
    assert "trap" not in code["inspect"] and "overflow" not in code["inspect"], code["inspect"]
    assert "call " in code["relay"], code["relay"]
    assert "function u0:0()" in code["adjust"], code["adjust"]
    assert "brif" not in code["decode"] and "stack_addr" not in code["decode"], code["decode"]
    assert "brif" in code["mixed"] and "iconst.i64 6" in code["reduce"]
    assert "trapnz" not in code["safe_shift"], code["safe_shift"]
    # Different parameters must be independent. The minimum length and
    # maximum factor cannot justify stronger claims for these two callees.
    assert "trapnz" in code["maybe"] and "umul_overflow" in code["overflow"]
    old = inspect(WITCHY_NATIVE_OPT_DISABLE="callranges")
    assert old["inspect"].count("trapnz") == 3 and "brif" in old["decode"]
    assert "trapnz" in old["safe_shift"]
    assert "trapnz" in old["lookup"] and "trapnz" not in code["lookup"], code["lookup"]
    assert "trapnz" in code["smaller"], code["smaller"]
    inspect(WITCHY_NATIVE_CHECKED="1")


def check_field_motion():
    src = Path(tmp) / "motion.wy"
    src.write_text("""import console

type State:
    total: U64
    factor: U64
    tag: U64

type Window<'a>:
    data: &'a [U64]
    scale: U64

fn touch(s: &mut State, x: U64):
    s.total = U64.wrapping_add(s.total, x)

fn tally(view: &Window, s: &mut State, n: U64) -> U64:
    let mut out: U64 = 0
    for i in 0..n:
        touch(&mut *s, i)
        out = U64.wrapping_add(out, view.data.len() ^ view.scale ^ i)
    return out

fn bump(s: &mut State, x: U64):
    s.factor = U64.wrapping_add(s.factor, x)

fn blend(s: &mut State, n: U64) -> U64:
    let mut i: U64 = 0
    let mut result: U64 = 0
    while i < n:
        touch(&mut *s, i)
        result = U64.wrapping_add(result, s.factor ^ i)
        i += 1
    return result

fn shifting(s: &mut State, n: U64) -> U64:
    let mut i: U64 = 0
    let mut result: U64 = 0
    while i < n:
        bump(&mut *s, i)
        result = U64.wrapping_add(result, s.factor ^ i)
        i += 1
    return result

fn choose(s: &mut State, b: Bool, x: U64) -> U64:
    let mut t: U64 = 8
    if b:
        t = s.factor ^ x
    else:
        touch(&mut *s, x)
    return U64.wrapping_add(t, s.factor)

fn change(s: &mut State, b: Bool, x: U64) -> U64:
    let mut t: U64 = 8
    if b:
        t = s.factor ^ x
        bump(&mut *s, x)
    else:
        touch(&mut *s, x)
    return U64.wrapping_add(t, s.factor)

fn expr(b: Bool, x: U64, y: U64) -> U64:
    let mut t: U64 = 8
    if b:
        t = U64.wrapping_mul(x, y) ^ 42
    else:
        t = y
    return U64.wrapping_add(t, U64.wrapping_mul(x, y))

fn main(console: Console<Write>):
    let mut s = State(0, 13, 2)
    console.print_int(blend(&mut s, 8))
    console.print_int(blend(&mut s, 0))
    console.print_int(shifting(&mut s, 4))
    console.print_int(shifting(&mut s, 7))
    console.print_int(choose(&mut s, true, 4))
    console.print_int(choose(&mut s, false, 5))
    console.print_int(expr(true, 3, 4))
    console.print_int(expr(false, 7, 6))
    console.print_int(s.total)
    console.print_int(change(&mut s, true, 9))
    console.print_int(change(&mut s, false, 3))
    console.print_int(s.total)
    let data: [U64; 3] = [4, 9, 7]
    let view = Window(data.slice(), 11)
    console.print_int(tally(&view, &mut s, 0))
    console.print_int(tally(&view, &mut s, 4))
    console.print_int(s.total)
""")
    expected = b'92\n0\n62\n196\n84\n48\n50\n48\n33\n82\n57\n36\n0\n38\n42\n'
    def inspect(**options):
        return inspected_functions(src, expected, **options)

    # Both loops call a writer. Only the first has a stable multiplier.
    code = inspect(**isolated)
    assert code["blend"].index("load.i64") < code["blend"].index("jump ")
    assert code["shifting"].index("call ") < code["shifting"].index("load.i64")
    assert code["tally"].split("jump ", 1)[0].count("load.i64") == 2, code["tally"]
    # Supply the computation on its missing edge. A write between the
    # earlier read and the join prevents reuse on the other edge.
    for name, op in (("choose", "load.i64"), ("expr", "imul")):
        assert code[name].count(op) == 2 and op not in code[name].rsplit("\nblock", 1)[-1], code[name]
    assert "load.i64" in code["change"].rsplit("\nblock", 1)[-1]
    old = inspect(**isolated, WITCHY_NATIVE_OPT_DISABLE="pre,fieldmotion")
    assert old["blend"].index("call ") < old["blend"].index("load.i64")
    assert "load.i64" in old["tally"].split("call ", 1)[1], old["tally"]
    assert "load.i64" in old["choose"].rsplit("\nblock", 1)[-1]
    assert "imul" in old["expr"].rsplit("\nblock", 1)[-1]
    inspect()
    inspect(WITCHY_NATIVE_OPT="off")


def check_strength():
    src = Path(tmp) / "strength.wy"
    src.write_text("""import console

fn pairs(first: U64, end: U64, scale: U64) -> U64:
    let mut i = first
    let mut out: U64 = 0
    while i < end:
        out = out ^ U64.wrapping_mul(i, scale)
        i += 1
    return out

fn down(start: U64, scale: U64) -> U64:
    let mut i = start
    let mut out: U64 = 0
    while i != 0:
        out = out ^ U64.wrapping_mul(i, scale)
        i -= 1
    return out

fn changing(first: U64, end: U64) -> U64:
    let mut i = first
    let mut out: U64 = 17
    while i < end:
        out = U64.wrapping_mul(i, out) ^ i
        i += 1
    return out

fn jumps(start: U64, stop: U64) -> U64:
    let mut i = start
    let mut out: U64 = 0
    while i < stop:
        out = out ^ U64.wrapping_mul(37, i)
        i += 3
    return out

fn checked(first: U64, end: U64, scale: U64) -> U64:
    let mut i = first
    let mut out: U64 = 0
    while i < end:
        out = out ^ (i * scale)
        i += 1
    return out

fn main(console: Console<Write>):
    console.print_int(pairs(2, 80, 31))
    console.print_int(pairs(0, 0, 18446744073709551615))
    console.print_int(pairs(18446744073709551608, 18446744073709551615, 7))
    console.print_int(down(50, 83))
    console.print_int(down(5, 18446744073709551615))
    console.print_int(changing(2, 15))
    console.print_int(changing(3, 3))
    console.print_int(checked(23, 58, 31))
    console.print_int(checked(18446744073709551615, 0, 18446744073709551615))
    console.print_int(jumps(0, 50))
    console.print_int(jumps(111, 113))
""")
    expected = b'3503\n0\n18446744073709551601\n7061\n18446744073709551611\n1426923762952\n17\n966\n0\n1280\n4107\n'
    for mode in ("", "strength"):
        code = inspected_functions(src, expected, **isolated, WITCHY_NATIVE_OPT_DISABLE=mode)
        for name in ("pairs", "down", "jumps"):
            loop = code[name].split("jump ", 1)[1]
            assert ("imul" in loop) == bool(mode), code[name]
        assert "imul" in code["changing"].split("jump ", 1)[1]
        assert "umul_overflow" in code["checked"] and "trapnz" in code["checked"]


def check_numeric():
    import functools
    import operator
    import struct

    src = Path(tmp) / "numeric.wy"
    src.write_text("""import console
import float

fn product(a: F64, b: F64) -> F64:
    return a * b

fn offset(x: F64, scale: F64, y: F64) -> F64:
    return product(x, scale) + y

fn apply(dst: &mut [F64], src: &[F64], more: &[F64], scale: F64):
    for i in 0..src.len():
        dst[i] = offset(src[i], scale, more[i])

fn mix(a: U64, b: U64) -> U64:
    return U64.wrapping_add(a ^ 7, b)

fn labels(dst: &mut [U64], src: &[U64], k: U64):
    for i in 0..dst.len():
        dst[i] = mix(src[i], k)

fn digest(src: &[U64], start: U64, n: U64, seed: U64) -> U64:
    let mut total = seed
    let mut i = start
    while i < n:
        total = U64.wrapping_add(total, src[i] ^ 9)
        i += 1
    return total

fn fused(dst: &mut [U64], src: &[U64], k: U64) -> U64:
    for i in 0..dst.len():
        dst[i] = mix(src[i], k)
    let mut total: U64 = 17
    for i in 0..dst.len():
        total = U64.wrapping_add(total, dst[i])
    return total

fn others(src: &[U64], n: U64, key: U64) -> U64:
    let mut word: U64 = 127
    for i in 0..n:
        let v = mix(src[i], key)
        word = v & word
    return word

fn partial(dst: &mut [U64], src: &[U64], n: U64) -> U64:
    for i in 0..dst.len():
        dst[i] = src[i] ^ 7
    let mut total: U64 = 55
    for i in 0..n:
        total = total ^ dst[i]
    return total

fn intervening(dst: &mut [U64], src: &[U64]) -> U64:
    for i in 0..dst.len():
        dst[i] = src[i] ^ 7
    dst[0] = 19
    let mut total: U64 = 77
    for i in 0..dst.len():
        total = total | dst[i]
    return total

fn checked(dst: &mut [U64]):
    for i in 0..dst.len():
        dst[i] = dst[i] * 7

fn ordered(src: &[F64]) -> F64:
    let mut sum = 0.0
    for i in 0..src.len():
        sum = sum + src[i]
    return sum

fn weighted(a: &[F64], b: &[F64], seed: F64) -> F64:
    let mut sum = seed
    if b.len() != a.len():
        return sum
    for i in 0..a.len():
        sum += product(a[i], b[i])
    return sum

fn shifted(data: &[F64], start: U64, end: U64, scale: F64) -> F64:
    let mut i = start
    let mut sum = 1.0
    while i < end:
        let term = data[i] * scale
        sum -= term
        i += 1
    return sum

fn dependent(data: &[F64]) -> F64:
    let mut total = 0.5
    for i in 0..data.len():
        total += data[i] * total
    return total

fn main(console: Console<Write>):
    let a: [F64; 7] = [1.0, 3.0, 5.0, -6.0, -4.0, 9.0, 2.0]
    let b: [F64; 7] = [2.0; 7]
    let mut c: [F64; 7] = [0.0; 7]
    apply(c.slice_mut(), a.slice(), b.slice(), 3.0)
    for i in 0..7:
        console.print_int(F64.bits(c[i]))
    let d: [U64; 9] = [1, 3, 6, 2, 1444, 18446744073709551615, 57, 123, 0]
    let mut e: [U64; 9] = [0; 9]
    labels(e.slice_mut(), d.slice(), 72)
    console.print_int(digest(e.slice(), 2, 9, 17))
    console.print_int(fused(e.slice_mut(), d.slice(), 19))
    console.print_int(digest(e.slice(), 0, 9, 10))
    for n in 0..10:
        console.print_int(fused(e.slice_mut().part(0, n), d.slice(), 72))
        console.print_int(others(d.slice(), n, 14))
        console.print_int(digest(d.slice(), 1, n, 18446744073709551612))
    console.print_int(partial(e.slice_mut(), d.slice(), 5))
    console.print_int(intervening(e.slice_mut(), d.slice()))
    console.print_int(F64.bits(ordered(a.slice())))
    let wide: [F64; 17] = [9007199254740992.0, 1.0, -9007199254740992.0, 3.0, 2.0, 1.0, 4.0, 5.0, 1.0, 9.0, -1.0, 0.0, 6.0, 2.0, 1.0, 0.0, 7.0]
    let weights: [F64; 17] = [1.0; 17]
    for n in 0..18:
        console.print_int(F64.bits(weighted(wide.slice().part(0, n), weights.slice().part(0, n), -0.0)))
        console.print_int(F64.bits(shifted(wide.slice(), 1, n, 0.5)))
    console.print_int(F64.bits(weighted(wide.slice(), b.slice(), 3.0)))
    console.print_int(F64.bits(dependent(weights.slice())))
    let mut more: [U64; 5] = [3; 5]
    checked(more.slice_mut())
    console.print_int(more[3])
""")
    def bits(value):
        return int.from_bytes(struct.pack("<d", value), "little")

    mask = (1 << 64) - 1
    numbers = [1, 3, 6, 2, 1444, mask, 57, 123, 0]
    def mix(key):
        return [((x ^ 7) + key) & mask for x in numbers]

    floats = [1., 3., 5., -6., -4., 9., 2.]
    expected = [bits(x * 3 + 2) for x in floats]
    expected.extend([(sum(x ^ 9 for x in mix(72)[2:]) + 17) & mask,
                     (sum(mix(19)) + 17) & mask, (sum(x ^ 9 for x in mix(19)) + 10) & mask])
    for n in range(10):
        expected.extend([(17 + sum(mix(72)[:n])) & mask,
                         functools.reduce(operator.and_, mix(14)[:n], 127),
                         (sum(x ^ 9 for x in numbers[1:n]) - 4) & mask])
    expected.extend([functools.reduce(operator.xor, mix(0)[:5], 55),
                     functools.reduce(operator.or_, [19] + mix(0)[1:], 77), bits(sum(floats))])
    wide = [float(2**53), 1., -float(2**53), 3., 2., 1., 4., 5., 1., 9., -1., 0., 6., 2., 1., 0., 7.]
    for n in range(18):
        # Use an explicit left fold even on Python versions with compensated sum.
        expected.extend([bits(functools.reduce(operator.add, wide[:n], -0.0)),
                         bits(functools.reduce(operator.sub, (x * 0.5 for x in wide[1:n]), 1.0))])
    expected.extend([bits(3.), bits(65536.), 21])
    expected = "".join(f"{n}\n" for n in expected).encode()
    code = inspected_functions(src, expected, **isolated)
    assert code["apply"].count("load.f64x2") == 2 and "fmul" in code["apply"]
    assert "i64x2" in code["others"] and "i64x2" in code["digest"]
    assert "i64x2" not in code["checked"] and "f64x2" not in code["ordered"]
    for name, op in (("weighted", "fadd"), ("shifted", "fsub")):
        assert "load.f64x2" in code[name] and "fmul" in code[name], code[name]
        assert code[name].count("extractlane") >= 2 and code[name].count(op) >= 2, code[name]
    assert "f64x2" not in code["dependent"]
    assert code["fused"].count("load.i64x2") == 1 and "store" in code["fused"]
    for name in ("partial", "intervening"):
        assert code[name].count("load.i64x2") == 2, code[name]
    split = inspected_functions(src, expected, **isolated, WITCHY_NATIVE_OPT_DISABLE="fusion")
    assert split["fused"].count("load.i64x2") == 2
    scalar = inspected_functions(src, expected, **isolated, WITCHY_NATIVE_OPT_DISABLE="numeric")
    assert "f64x2" not in scalar["apply"] and "i64x2" not in scalar["digest"]
    assert "f64x2" not in scalar["weighted"] and "trapnz" not in scalar["weighted"], scalar["weighted"]
    assert "trapnz" in scalar["shifted"], scalar["shifted"]
    inspected_functions(src, expected)

    # The output extent exceeds the input. The fourth read must
    # still fail, even with an earlier complete pair available.
    src.write_text(src.read_text().split("fn main(")[0] + """fn main(console: Console<Write>):
    let data: [U64; 3] = [1, 2, 3]
    let mut dst: [U64; 4] = [0; 4]
    console.print_int(fused(dst.slice_mut(), data.slice(), 4))
""")
    failures = []
    for disabled in ("", "numeric"):
        run(compiler, "build", src, "-o", exe, "--target=native", "--profile=release",
            WITCHY_NATIVE_OPT_DISABLE=disabled)
        proc = subprocess.run([exe, "--output"], capture_output=True, timeout=10)
        assert proc.returncode and not proc.stdout
        failures.append(proc.returncode)
    assert failures[0] == failures[1]


def check_heap_elision():
    src = Path(tmp) / "heap.wy"
    src.write_text("""import console
import vec

fn replace(dst: &mut [U64], src: &[U64], k: U64):
    for i in 0..dst.len():
        dst[i] = 0
    for i in 0..dst.len():
        dst[i] = src[i] ^ k

fn compose(dst: &mut [U64], src: &[U64], k: U64):
    for i in 0..dst.len():
        dst[i] = src[i] ^ k
    for i in 0..dst.len():
        let previous = dst[i]
        dst[i] = U64.wrapping_add(previous, k)

fn main(console: Console<Write>, allocator: Allocator):
    let Ok(made): Vec<U64> = Vec.filled(&allocator, 9, 177) else Err(code):
        return
    let mut values = made
    let a: [U64; 9] = [1, 3, 6, 4, 5, 7, 6, 11, 99]
    replace(values.as_mut_slice(), a.slice(), 7)
    console.print_int(values[0])
    console.print_int(values[8])
    compose(values.as_mut_slice(), a.slice(), 13)
    console.print_int(values[0])
    console.print_int(values[8])
    values.close()
    let Ok(empty): Vec<U8> = Vec.with_capacity(&allocator, 0) else Err(_):
        return
    console.print_int(empty.len())
    empty.close()
""")
    # The diagnostic allocator observes the original request and
    # cleanup. The nine-element odd tail still writes the last lane.
    counters = dict(WITCHY_COUNT_ALLOCATIONS="1", WITCHY_REPORT_PEAK="1", WITCHY_REPORT_LIVE="1")
    for mode, options in (
        ("fast", {}),
        ("retained", {"WITCHY_NATIVE_OPT_DISABLE": "emptyalloc,mapoverwrites"}),
        ("dynamic", {"WITCHY_NATIVE_ARGUMENTS": "off"}),
        ("observed", {"WITCHY_NATIVE_OBSERVED": "1"}),
        ("checked", {"WITCHY_NATIVE_CHECKED": "1"}),
    ):
        code = inspected_functions(src, b"6\n100\n25\n123\n0\n", "--allocator", **isolated, **options)
        assert ("call " in code["Vec.with_capacity"]) == (mode != "fast")
        assert "call " in code["Vec.filled"]
        if mode == "fast":
            assert code["compose"].count("load.i64x2") == 1
            assert code["replace"].index("load.i64x2") < code["replace"].index("store ")
            run(exe, "--output", reject=b"--allocator")
        if mode == "retained":
            assert code["compose"].count("load.i64x2") == 2
            assert code["replace"].index("load.i64x2") > code["replace"].index("store ")
        result = run(exe, "--output", "--allocator", **counters)
        assert result.stdout.endswith(b"allocations: 1\npeak bytes:  72\nlive bytes:  0\n"), result


def check_shared_pressure():
    # The two inputs may be the same loan. Only the destination is exclusive.
    n = 36
    source = Path(tmp) / "combine.wy"
    source.write_text(f"""import console

fn mix(dst: &mut [U64; {n}], a: &[U64; {n}], b: &[U64; {n}], seed: U64) -> U64:
""" + "".join(f"    let v{i} = U64.wrapping_add(a[{i}], b[{i}]) ^ seed\n" for i in range(n))
        + "".join(f"    dst[{i}] = v{i}\n" for i in range(n))
        + f"""    return v0 ^ v{n-1}

fn main(out: Console<Write>):
    let mut a: [U64; {n}] = [0; {n}]
    let mut b: [U64; {n}] = [0; {n}]
    let mut dst: [U64; {n}] = [0; {n}]
    for i in 0..{n}:
        a[i] = U64.wrapping_sub(i * 23, 12)
        b[i] = i * 13
    out.print_int(mix(&mut dst, &a, &b, 47))
    for i in 0..{n}:
        out.print_int(dst[i])
    out.print_int(mix(&mut dst, &b, &b, 77))
    for i in 0..{n}:
        out.print_int(dst[i])
""")
    x = [(i * 36 - 12) % (1 << 64) ^ 47 for i in range(n)]
    y = [i * 26 ^ 77 for i in range(n)]
    expected = [x[0] ^ x[-1], *x, y[0] ^ y[-1], *y]
    source.with_suffix(".expected").write_text("".join(f"{v}\n" for v in expected))
    disabled = body(source, "mix", WITCHY_NATIVE_OPT_DISABLE="pressure")
    scheduled = body(source, "mix", WITCHY_NATIVE_OPT_DISABLE="fieldpairs")
    assert disabled.split("store", 1)[0].count("load.i64") == 2 * n, disabled
    assert scheduled.split("store", 1)[0].count("load.i64") == 2, scheduled
    if platform.machine() in ("arm64", "aarch64", "x86_64", "AMD64"):
        code, detail = reported_body(source, "mix", "pressure", stage="placement")
        assert "live-int=70" in detail and "paired=18" in detail, detail
        assert code.count("load.i64x2") == n and code.count("store") == n // 2, code

    # Introduce an early exit and a second invocation that takes it.
    # The normal arm must keep its own schedule without touching the
    # source or destination on the empty path.
    guarded = source.read_text().replace(
        "    let v0 =", "    if seed == 0:\n        return 17\n    let v0 ="
    ).replace("    out.print_int(mix(&mut dst, &a, &b, 47))",
              "    out.print_int(mix(&mut dst, &a, &b, 0))\n"
              "    out.print_int(dst[0])\n    out.print_int(mix(&mut dst, &a, &b, 47))")
    source.write_text(guarded)
    source.with_suffix(".expected").write_bytes(b"17\n0\n" + source.with_suffix(".expected").read_bytes())
    scheduled = body(source, "mix", **isolated)
    disabled = body(source, "mix", WITCHY_NATIVE_OPT_DISABLE="pressure", **isolated)
    assert "brif" in scheduled and scheduled.split("store", 1)[0].count("load.i64") == 2, scheduled
    assert disabled.split("store", 1)[0].count("load.i64") == 2 * n, disabled
    if platform.machine() in ("arm64", "aarch64", "x86_64", "AMD64"):
        assert scheduled.count("load.i64x2") == n and scheduled.count("store") == n // 2, scheduled
        scalar = body(source, "mix", WITCHY_NATIVE_OPT_DISABLE="fieldpairs", **isolated)
        assert "load.i64x2" not in scalar and scalar.count("store") == n, scalar


def check_recursive_folds():
    source = Path(tmp) / "folds.wy"
    source.write_text("""import console

fn hash(a: &[U64], i: U64, salt: U64) -> U64:
    if i == a.len():
        return salt
    return a[i] ^ hash(a, i + 1, salt)

fn product(n: U64) -> U64:
    if n == 0:
        return 1
    return U64.wrapping_mul(n, product(n - 1))

fn size(n: U64) -> U64:
    if n == 0:
        return 18446744073709551610
    return U64.wrapping_add(size(n - 1), 1)

fn bits(n: U64, x: U64) -> U64:
    if n == 0:
        return x
    if n == 1:
        return x ^ 13
    if n & 1 == 1:
        return n & bits(n - 1, x)
    return bits(n - 1, x) & x

fn union(n: U64) -> U64:
    if n == 0:
        return 32
    return n | union(n - 1)

fn ordered(n: U64) -> U64:
    if n == 0:
        return 0
    return U64.wrapping_sub(n, ordered(n - 1))

fn different(n: U64, x: U64) -> U64:
    if n == 0:
        return 0
    if n & 1 == 1:
        return n ^ different(n - 1, x)
    return x | different(n - 1, x)

fn series(n: U64, factor: U64) -> U64:
    if n == 0:
        return 7
    return U64.wrapping_add(n, U64.wrapping_mul(series(n - 1, factor), factor))

fn nonlinear(n: U64) -> U64:
    if n == 0:
        return 2
    let p = nonlinear(n - 1)
    return U64.wrapping_add(U64.wrapping_mul(n, p), p)

fn main(out: Console<Write>):
    let a: [U64; 5] = [12, 7, 0, 9, 18446744073709551615]
    for i in 0..6:
        out.print_int(hash(a.slice(), i, i))
    for k in 0..32:
        out.print_int(product(k))
        out.print_int(size(k))
        out.print_int(bits(k, 7))
        out.print_int(union(k))
        out.print_int(ordered(k))
        out.print_int(different(k, 5))
        out.print_int(series(k, 17))
        out.print_int(series(k, 0))
        out.print_int(nonlinear(k))
""")
    import functools
    import operator
    import math

    words = [12, 7, 0, 9, (1 << 64) - 1]
    values = [functools.reduce(operator.xor, words[i:], i) for i in range(6)]
    ordered = different = 0
    series = 7
    bits = 7
    for k in range(32):
        if k:
            ordered = k - ordered
            different = (k ^ different) if k & 1 else (5 | different)
            bits = 7 ^ 13 if k == 1 else bits & (k if k & 1 else 7)
            series = (k + series * 17) % (1 << 64)
        values.extend([math.factorial(k) % (1 << 64), (k - 6) % (1 << 64), bits,
                       functools.reduce(operator.or_, range(k + 1), 32), ordered, different,
                       series, k or 7, 2 * math.factorial(k + 1) % (1 << 64)])
    expected = "".join(f"{v}\n" for v in values).encode()
    fast = inspected_functions(source, expected)
    original = inspected_functions(source, expected, WITCHY_NATIVE_OPT_DISABLE="tailcalls")
    for name in ("hash", "product", "size", "bits", "union", "series"):
        assert "call fn" not in fast[name] and "call fn" in original[name], fast[name]
    # A reversed subtraction or different operations on different edges
    # would change the result when accumulated in descent order.
    for name in ("ordered", "different", "nonlinear"):
        assert "call fn" in fast[name], fast[name]


def check_word_products():
    source = Path(tmp) / "products.wy"
    mask = (1 << 64) - 1
    inputs = [mask] * 9 + [0, 1, 2, mask - 1, 1 << 63, 5, 7, 0, mask, 3]
    factors = [0, 1, 17, (1 << 63) + 1, mask]
    source.write_text("""import console
import word

fn roll(v: &mut [U64], factor: U64, seed: U64, n: U64) -> U64:
    let words = v.part(0, n)
    let mut prev = seed
    for i in 0..words.len():
        let wide = U64.widening_mul(words[i], factor)
        let result = U64.wrapping_add(wide.low, prev)
        let overflow: U64 = if result < wide.low: 1 else: 0
        prev = U64.wrapping_add(wide.high, overflow)
        words[i] = result
    return prev

""" + f"""fn main(out: Console<Write>):
    let x: [U64; {len(inputs)}] = {inputs}
    let factors: [U64; {len(factors)}] = {factors}
    for i in 0..{len(factors)}:
        for n in 0..{len(inputs) + 1}:
            let mut data = x
            out.print_int(roll(data.slice_mut(), factors[i], {mask}, n))
            for j in 0..{len(inputs)}:
                out.print_int(data[j])
""")
    expected = []
    for factor in factors:
        for n in range(len(inputs) + 1):
            words = inputs[:]
            carry = mask
            for j in range(n):
                carry, words[j] = divmod(words[j] * factor + carry, 1 << 64)
            expected.extend([carry, *words])
    output = "".join(f"{v}\n" for v in expected).encode()
    for disabled in ("", "wordchains"):
        report = source.with_suffix("." + disabled + ".tsv")
        inspected_functions(source, output, WITCHY_NATIVE_ARGUMENTS="off",
                            WITCHY_NATIVE_OPT_DISABLE=disabled, WITCHY_NATIVE_OPT_REPORT=str(report))
        with report.open() as stream:
            row, = [r for r in csv.DictReader(stream, delimiter="\t")
                    if r["pass"] == "wordloops" and r["instance_key"].startswith("roll@")]
        width = 8 if arm_counts and not disabled else 4
        assert f"x{width}+offsets={2 * (width - 1)}" in row["decisions"], row

    # Discover the shared wrapper before its second caller. It returns a
    # two-lane value and calls a scalar leaf. Inlining both must leave the
    # same carry chain as the direct loop, including every short tail.
    direct = source.read_text()
    wrapper = """fn step(word: U64, factor: U64, prev: U64) -> WideProduct:
    let wide = U64.widening_mul(word, factor)
    let result = U64.wrapping_add(wide.low, prev)
    let overflow: U64 = if result < wide.low: 1 else: 0
    return WideProduct(result, U64.wrapping_add(wide.high, overflow))

"""
    abstract = (direct[:direct.index("fn roll")] + wrapper
                + direct[direct.index("fn roll"):direct.index("        let wide")]
                + """        let pair = step(words[i], factor, prev)
        prev = pair.high
        words[i] = pair.low
""" + direct[direct.index("    return prev"):])
    source.write_text(abstract.replace("    let x:", """    let first = step(7, 9, 5)
    out.print_int(first.low)
    let x:"""))
    for opts in ({}, {"WITCHY_NATIVE_INLINING": "baseline"},
                 {"WITCHY_NATIVE_OPT_BUDGET": "0"}, {"WITCHY_NATIVE_OPT": "off"}):
        code = inspected_functions(source, b"68\n" + output, **opts)["roll"]
        if opts:
            assert "call " in code, code
        else:
            assert "call " not in code and code.count("umulhi") >= 4, code


def check_word_chains():
    source = Path(tmp) / "limbs.wy"
    # Carry, propagate through a whole group, then clear. Check every
    # tail length against unbounded arithmetic and keep the suffix live.
    mask = (1 << 64) - 1
    x = [0, mask, 0, 0, 0, mask - 1, 9, 0, mask, 0, mask] + [0] * 9 + [1, 2]
    y = [mask, mask, 0, 0, 0, 1, 7, 1, 3, 0, 1] + [mask] * 9 + [2, 1]
    words = """import console

fn plus(dst: &mut [U64], src: &[U64], n: U64) -> U64:
    let a = dst.part(0, n)
    let b = src.part(0, n)
    let mut carry: U64 = 1
    for i in 0..a.len():
        let x = a[i]
        let y = b[i]
        let lo = U64.wrapping_add(x, y)
        let z = U64.wrapping_add(carry, lo)
        a[i] = z
        let c: U64 = if lo < y: 1 else: 0
        carry = if lo == 18446744073709551615: carry else: c
    return carry

fn minus(dst: &mut [U64], src: &[U64], n: U64) -> U64:
    let a = dst.part(0, n)
    let b = src.part(0, n)
    let mut borrow: U64 = 0
    for i in 0..a.len():
        let x = a[i]
        let y = b[i]
        let lo = U64.wrapping_sub(x, y)
        let z = U64.wrapping_sub(lo, borrow)
        a[i] = z
        let c: U64 = if x < y: 1 else: 0
        borrow = if x == y: borrow else: c
    return borrow

"""
    # A multi-bit seed can outlive one element. An unrelated equality
    # or less-than cannot be used to justify an arithmetic carry.
    sub = words[words.index("fn minus"):]
    words += sub.replace("fn minus", "fn larger").replace("borrow: U64 = 0", "borrow: U64 = 2")
    words += sub.replace("fn minus", "fn different").replace("x == y", "x == 0")
    count = len(x)
    source.write_text(words + f"""fn main(out: Console<Write>):
    let x: [U64; {count}] = {x}
    let y: [U64; {count}] = {y}
    for n in 0..{count + 1}:
        let mut a = x
        let mut b = x
        let mut c = x
        let mut d = x
        out.print_int(plus(a.slice_mut(), y.slice(), n))
        out.print_int(minus(b.slice_mut(), y.slice(), n))
        out.print_int(larger(c.slice_mut(), y.slice(), n))
        out.print_int(different(d.slice_mut(), y.slice(), n))
        for i in 0..{count}:
            out.print_int(a[i])
            out.print_int(b[i])
            out.print_int(c[i])
            out.print_int(d[i])
""")
    values = []
    for n in range(count + 1):
        a, b, c, d = [x[:] for _ in range(4)]
        carry, borrow, larger, different = 1, 0, 2, 0
        for i in range(n):
            carry, a[i] = divmod(x[i] + y[i] + carry, 1 << 64)
            diff = x[i] - y[i] - borrow
            b[i], borrow = diff & mask, int(diff < 0)
            c[i] = (x[i] - y[i] - larger) & mask
            d[i] = (x[i] - y[i] - different) & mask
            larger = larger if x[i] == y[i] else int(x[i] < y[i])
            different = different if x[i] == 0 else int(x[i] < y[i])
        values.extend([carry, borrow, larger, different])
        for row in zip(a, b, c, d):
            values.extend(row)
    expected = "".join(f"{v}\n" for v in values).encode()
    fast = inspected_functions(source, expected, **isolated)
    old = inspected_functions(source, expected, **isolated, WITCHY_NATIVE_OPT_DISABLE="wordchains")
    for name, op in (("plus", "uadd_overflow"), ("minus", "usub_overflow")):
        assert (fast[name].count(op) >= 4) == arm_counts, fast[name]
        assert "iconcat" not in old[name], old[name]
    for name in ("larger", "different"):
        assert "iconcat" not in fast[name], fast[name]


def check_destinations():
    src = Path(tmp) / "destinations.wy"
    src.write_text("""import vec
import console

fn generate(x: &mut U64) -> [U64; 11]:
    *x += 1
    return [*x; 11]

fn choose(x: &mut U64, k: U64) -> U64:
    let mut a = generate(&mut *x)
    let old = a[k]
    a = generate(&mut *x)
    return old + a[k]

fn update(x: &[U64; 11]) -> [U64; 11]:
    return [(*x)[9] + 4; 11]

fn retained(x: U64, k: U64) -> U64:
    let mut a = [x; 11]
    a = update(&a)
    return a[k]

fn create(allocator: &Allocator, n: U64) -> Result<Vec<U64>, U64>:
    return Vec.filled(allocator, n, 65)

fn take(mark: &mut U64, words: Vec<U64>) -> Vec<U64>:
    *mark += 1
    return words

fn length(words: Vec<U64>) -> U64:
    let k = words.len()
    words.close()
    return k

fn owner(allocator: &Allocator, n: U64) -> U64:
    let Ok(words): Vec<U64> = create(allocator, n) else Err(code):
        return 0
    let mut x: U64 = 2
    let moved = take(&mut x, words)
    return length(moved) + x

fn main(console: Console<Write>, allocator: Allocator):
    let mut x: U64 = 1
    console.print_int(choose(&mut x, 0))
    console.print_int(choose(&mut x, 10))
    console.print_int(x)
    console.print_int(retained(x, 8))
    console.print_int(owner(&allocator, 17))
""")
    expected = b"5\n9\n5\n9\n20\n"
    direct = inspected_functions(src, expected, "--allocator", **isolated)
    copied = inspected_functions(src, expected, "--allocator", **isolated,
                                WITCHY_NATIVE_OPT_DISABLE="destinations")
    # Both calls can reuse a single private return area. A loan of the
    # destination as an input still needs distinct input and output slots.
    assert direct["choose"].count("call ") == 2 and "store " not in direct["choose"]
    assert direct["choose"].count("explicit_slot") == 1
    assert copied["choose"].count("explicit_slot") == 3
    assert direct["retained"] == copied["retained"]
    assert direct["retained"].count("explicit_slot") == 2
    assert direct["owner"].count("explicit_slot") < copied["owner"].count("explicit_slot")
    for options in ({}, {"WITCHY_NATIVE_OPT": "off"}, {"WITCHY_NATIVE_CHECKED": "1"}):
        inspected_functions(src, expected, "--allocator", **options)
        report = run(exe, "--output", "--allocator", WITCHY_REPORT_LIVE="1",
                     WITCHY_COUNT_ALLOCATIONS="1")
        assert report.stdout.endswith(b"allocations: 1\nlive bytes:  0\n"), report


def check_sparse_fields():
    src = Path(tmp) / "unread.wy"
    src.write_text("""import console

fn record(x: U64, flag: Bool) -> U64:
    let mut a: [U64; 13] = [x; 13]
    if flag:
        a[3] = x + 7
    else:
        a[6] = x / 2
    return a[3] + a[6]

fn finish(x: &mut U64, k: U64) -> U64:
    *x += 1
    return k

fn mixed(seed: U64, flag: Bool) -> U64:
    let mut array: [U64; 17] = [seed; 17]
    let mut count: U64 = 1
    array[7] = finish(&mut count, seed + 1)
    if flag:
        array[7] = seed + 6
    return count + array[7]

fn effects(x: &mut U64, seed: U64, flag: Bool) -> U64:
    let mut a: [U64; 17] = [seed; 17]
    a[9] = finish(&mut *x, seed)
    if flag:
        return a[0]
    return a[1]

fn used(x: U64, i: U64) -> U64:
    let mut a: [U64; 13] = [x; 13]
    a[1] = 10
    return a[i]

fn main(out: Console<Write>):
    let mut count: U64 = 1
    for i in 0..4:
        out.print_int(record(i, i < 2))
        out.print_int(effects(&mut count, i, i == 1))
        out.print_int(used(i, i))
        out.print_int(mixed(i, i == 1))
    out.print_int(count)
""")
    expected = b"7\n0\n0\n3\n9\n1\n10\n9\n3\n2\n2\n5\n4\n3\n3\n6\n5\n"
    full = inspected_functions(src, expected, **isolated,
                               WITCHY_NATIVE_OPT_DISABLE="sparsefields,unread")
    partial = inspected_functions(src, expected, **isolated, WITCHY_NATIVE_OPT_DISABLE="sparsefields")
    fast = inspected_functions(src, expected, **isolated)
    # Eleven never-read words disappear before the complete private
    # slot can be replaced by values passed across the two branch edges.
    assert full["record"].count("store ") == 15
    assert partial["record"].count("store ") == 4
    assert "explicit_slot" not in fast["record"] and "store " not in fast["record"]
    assert "call " in fast["effects"]
    assert "call " in fast["mixed"] and "explicit_slot 136" not in fast["mixed"], fast["mixed"]
    assert "explicit_slot 136" in partial["mixed"], partial["mixed"]
    for code in (full, partial, fast):
        assert code["used"].count("store ") == 13
    for options in ({}, {"WITCHY_NATIVE_OPT": "off"}, {"WITCHY_NATIVE_CHECKED": "1"}):
        inspected_functions(src, expected, **options)


def check_guarded_base():
    # Calls to a writing leaf helper hide the base case until after
    # inlining. Every recursive call must still see the preceding writes.
    src = Path(tmp) / "scatter.wy"
    program = """import console

fn append(state: &mut [U64], seed: U64) -> U64:
    let i = state[0]
    state[i] = seed
    state[0] = i + 1
    return i

fn scatter(state: &mut [U64], depth: U64, seed: U64) -> U64:
    if depth == 0:
        return append(state, seed)
    let a = scatter(state, depth - 1, seed + 2)
    let b = scatter(state, depth - 1, seed * 3)
    return append(state, a + b)

fn main(out: Console<Write>):
    let mut data: [U64; 8] = [1; 8]
    out.print_int(scatter(data.slice_mut(), 2, 3))
    for i in 0..8:
        out.print_int(data[i])
"""
    src.write_text(program)
    expected = b"7\n8\n7\n15\n3\n11\n27\n9\n9\n"
    src.with_suffix(".expected").write_bytes(expected)
    code, _ = reported_body(src, "scatter", "splitrecursion", "pre-codegen", decision="guarded-base")
    assert code.count("call fn") == 2 and code.count("store") >= 6, code
    for opts in ({"WITCHY_NATIVE_OPT_DISABLE": "splitrecursion"}, {"WITCHY_NATIVE_OPT": "off"},
                 {"WITCHY_NATIVE_CHECKED": "1"}, {"WITCHY_NATIVE_OPT_BUDGET": "1"}):
        body(src, "scatter", **opts)
    # Both calls see the same SSA arguments but return different offsets.
    # Share only the entry test. Keep the effects and both result values.
    same = program.replace("seed + 2", "seed").replace("seed * 3", "seed")
    src.write_text(same)
    src.with_suffix(".expected").write_bytes(b"7\n8\n3\n3\n3\n3\n3\n9\n9\n")
    code, _ = reported_body(src, "scatter", "splitrecursion", "pre-codegen",
                            decision="guarded-base+shared-test")
    assert code.count("call fn") == 2 and code.count("store") >= 6, code
    for opts in ({"WITCHY_NATIVE_OPT_DISABLE": "splitrecursion"}, {"WITCHY_NATIVE_OPT": "off"}):
        body(src, "scatter", **opts)
    # The second invocation may choose a different arm even though
    # both operate on the same buffer.
    src.write_text(same.replace("let b = scatter(state, depth - 1", "let b = scatter(state, 0"))
    src.with_suffix(".expected").write_bytes(b"5\n6\n3\n3\n3\n3\n7\n1\n1\n")
    code, decision = reported_body(src, "scatter", "splitrecursion", "pre-codegen")
    assert "shared-test" not in decision, (code, decision)
    src.with_suffix(".expected").write_bytes(expected)
    # A store before the test cannot be duplicated on the recursive edge.
    src.write_text(program.replace("    if depth", "    state[7] = seed\n    if depth"))
    code, decision = reported_body(src, "scatter", "splitrecursion", "pre-codegen")
    assert not decision, (decision, code)
    # A late store outside the buffer fails with the original trap.
    src.write_text(program.replace("scatter(data.slice_mut(), 2", "scatter(data.slice_mut(), 3"))
    outcomes = []
    for switch in ("", "splitrecursion"):
        run(compiler, "build", src, "-o", exe, "--target=native", "--profile=release",
            WITCHY_NATIVE_OPT_DISABLE=switch)
        result = subprocess.run([exe, "--output"], capture_output=True, timeout=10)
        assert result.returncode and not result.stdout, result
        outcomes.append(result.returncode)
    assert outcomes[0] == outcomes[1]


def check_recursive_entry():
    src = Path(tmp) / "branches.wy"
    program = """import console

type Node:
    left: U64
    right: U64
    value: U64

fn digest(nodes: &[Node], i: U64) -> U64:
    let node = nodes[i]
    if node.left == 0:
        return node.value
    return digest(nodes, node.left) ^ digest(nodes, node.right)

fn leaves(keys: &[U64], at: U64) -> U64:
    let left = keys[at]
    if left > 0:
        return leaves(keys, left) + leaves(keys, left + 1)
    return 1

fn logged(log: &mut [U64], keys: &[U64], at: U64) -> U64:
    log[0] += 1
    let left = keys[at]
    if left == 0:
        return 1
    return logged(log, keys, left) + logged(log, keys, left + 1)

type Link<'a>:
    first: Option<&'a Link<'a>>
    next: Option<&'a Link<'a>>

fn length(node: &Link) -> U64:
    if let Some(first) = node.first:
        let Some(next) = node.next else None:
            unreachable
        return 1 + length(first) + length(next)
    return 1

fn main(out: Console<Write>):
    let nodes: [Node; 5] = [Node(1, 2, 0), Node(3, 4, 0), Node(0, 0, 29), Node(0, 0, 36), Node(0, 0, 9)]
    let data: [U64; 5] = [1, 3, 0, 0, 0]
    let mut log: [U64; 1] = [0; 1]
    for i in 0..5:
        out.print_int(digest(nodes.slice(), i))
        out.print_int(leaves(data.slice(), i))
    out.print_int(logged(log.slice_mut(), data.slice(), 0))
    out.print_int(log[0])
    let tip = Link(None, None)
    let branch = Link(Some(&tip), Some(&tip))
    out.print_int(length(&branch))
"""
    src.write_text(program)
    expected = b"48\n3\n45\n2\n29\n1\n36\n1\n9\n1\n3\n5\n3\n"
    code = inspected_functions(src, expected)
    for name in ("digest", "leaves", "length"):
        assert code[name].count("call fn") == 1
        work = code[name + ".nonleaf"]
        assert work.count("call fn") == 1 and work.count("brif") == 2
    assert "uadd_overflow" not in code["leaves"] and "uadd_overflow" in code["leaves.nonleaf"]
    assert "logged.nonleaf" not in code
    assert "trapz" in code["length.nonleaf"], code["length.nonleaf"]
    for opts in ({"WITCHY_NATIVE_OPT_DISABLE": "splitrecursion"}, {"WITCHY_NATIVE_OPT": "off"},
                 {"WITCHY_NATIVE_CHECKED": "1"}, {"WITCHY_NATIVE_OPT_BUDGET": "1"}):
        original = inspected_functions(src, expected, **opts)
        assert all(not name.endswith(".nonleaf") for name in original)
    # Preserve an invalid child access and the first overflow while
    # returning from the descendant. Exercise both sides of the branch.
    for text in (program.replace("Link(Some(&tip), Some(&tip))", "Link(Some(&tip), None)"),
                 program.replace("[1, 3, 0, 0, 0]", "[1, 3, 0, 0, 5]"),
                 program.replace("    return 1\n", "    return 9223372036854775808\n")):
        src.write_text(text)
        observations = []
        for disabled in ("", "splitrecursion"):
            result = run(compiler, "build", src, "-o", exe, "--target=native", "--profile=release",
                         WITCHY_NATIVE_OPT_DISABLE=disabled, WITCHY_NATIVE_CLIF="leaves")
            assert (b"leaves.nonleaf" in result.stderr) == (disabled == "")
            failure = subprocess.run([exe, "--output"], capture_output=True, timeout=10)
            assert failure.returncode
            observations.append((failure.returncode, failure.stdout, failure.stderr))
        assert observations[0] == observations[1], observations


def check_checked_sums():
    src = Path(tmp) / "sum.wy"
    src.write_text("""import console

fn add(values: &[U64], seed: U64, n: U64) -> U64:
    let mut total = seed
    for i in 0..n:
        total += values[i]
    return total

fn clean(v: U64) -> U64:
    return v & 65535

fn filtered_sum(values: &[U64], from: U64, seed: U64) -> U64:
    let mut i = from
    let mut total = seed
    while i < values.len():
        let item = clean(values[i])
        total = total + item
        i += 1
    return total

fn lower(values: &[U32], seed: U64) -> U64:
    let mut total = seed
    for i in 0..values.len():
        total += U32.to_u64(values[i])
    return total

fn main(out: Console<Write>, input: Console<Read>):
    let data: [U64; 11] = [1, 17, 4, 0, 2, 12, 7, 5, 8, 66666, 3]
    let narrow: [U32; 7] = [1, 2, 3, 2147483650, 0, 50, 4294967295]
    let plenty: [U64; 6] = [18446744073709551615, 0, 0, 0, 0, 0]
    let bad: [U64; 6] = [18446744073709551615, 0, 2, 0, 1, 1]
    let other: [U64; 4] = [0, 18446744073709551615, 0, 9]
    let both: [U64; 4] = [18446744073709551615, 1, 0, 0]
    match input.read_byte():
        Ok(byte):
            if byte == 1:
                out.print_int(add(bad.slice(), 0, 6))
            else if byte == 2:
                out.print_int(add(other.slice(), 0, 4))
            else if byte == 3:
                out.print_int(add(both.slice(), 0, 4))
            else if byte == 4:
                out.print_int(add(plenty.slice(), 1, 6))
            else if byte == 5:
                out.print_int(add(data.slice(), 0, 12))
            else if byte == 6:
                out.print_int(filtered_sum(data.slice(), 4, 18446744073709551615))
            else:
                for n in 0..12:
                    out.print_int(add(data.slice(), 5, n))
                    out.print_int(filtered_sum(data.slice(), n, 9))
                out.print_int(lower(narrow.slice(), 13))
                out.print_int(add(plenty.slice(), 0, 6))
                out.print_int(filtered_sum(plenty.slice(), 1, 18446744073709551615))
        Err(_):
            return
""")
    values = [1, 17, 4, 0, 2, 12, 7, 5, 8, 66666, 3]
    expected = []
    for n in range(12):
        expected.extend([5 + sum(values[:n]), 9 + sum(v & 65535 for v in values[n:])])
    expected.extend([6442451014, 2**64 - 1, 2**64 - 1])
    data = src.with_suffix(".bin").resolve()
    reference = None
    for disabled in ("checkedsums", ""):
        ir = run(compiler, "build", src, "-o", exe, "--target=native", "--profile=release",
                 WITCHY_NATIVE_OPT_DISABLE=disabled, WITCHY_NATIVE_CLIF="", **isolated).stderr.decode()
        code = {name: text for name, text in re.findall(
            r"; ([\w.]+) after Cranelift's mid-end\n([^}]+)", ir)}
        for name, instruction in (("add", "vany_true"), ("lower", "uload32x2"),
                                  ("filtered_sum", "load.i64x2")):
            assert (instruction in code[name]) == (not disabled), code[name]
        assert "vany_true" not in code["filtered_sum"] and "vany_true" not in code["lower"]
        results = []
        for case in range(7):
            data.write_bytes(bytes([case]))
            proc = subprocess.run([exe, "--output", "--input=" + str(data)],
                                  capture_output=True, timeout=10)
            if case:
                assert proc.returncode and not proc.stdout, (case, proc)
            else:
                assert proc.returncode == 0 and list(map(int, proc.stdout.split())) == expected, proc
            results.append(proc.returncode)
        if reference is not None:
            assert results == reference
        reference = results


def check_residual():
    src = Path(tmp) / "residual.wy"
    src.write_text("""import console

fn emit(x: U64, mode: U64, n: U64) -> U64:
    if mode == 0:
        return 47
    if n > 7:
        if ((mode + 1) & 3) == 3:
            return x ^ 85
        return (x * 19 + 23) % 997 + (x * 15 + 17) / 13 + (x * 7 + 9) % 113
    return (x * 3 + 1) % 257 + (x * 11 + 6) % 251 + (x * 9 + 7) / 17

fn forward(x: U64, mode: U64, bytes: &[U8]) -> U64:
    return emit(x, mode, bytes.len())

fn hot(x: U64) -> U64:
    let bytes: [U8; 11] = [3; 11]
    return forward(x, 6, bytes.slice())

fn computed(x: U64) -> U64:
    let flags: U64 = 14
    return emit(x, flags & 7, U64.wrapping_add(flags, 1))

fn dynamic(x: U64, mode: U64, n: U64) -> U64:
    return emit(x, mode, n)

fn main(out: Console<Write>):
    let other: [U8; 6] = [17; 6]
    for i in 0..5:
        out.print_int(hot(i))
        out.print_int(dynamic(i, i, 10))
        out.print_int(forward(i, 5, other.slice()))
        out.print_int(computed(i))
""")
    expected = []
    for x in range(5):
        fast = x ^ 85
        large = (x * 19 + 23) % 997 + (x * 15 + 17) // 13 + (x * 7 + 9) % 113
        small = (x * 3 + 1) % 257 + (x * 11 + 6) % 251 + (x * 9 + 7) // 17
        expected.extend([fast, 47 if x == 0 else fast if x == 2 else large, small, fast])
    output = "".join(f"{n}\n" for n in expected).encode()
    for options in ({}, {"WITCHY_NATIVE_OPT_DISABLE": "residual"}, {"WITCHY_NATIVE_OPT_BUDGET": "64"}):
        code = inspected_functions(src, output, **options)
        assert ("call fn" in code["hot"]) == bool(options), code["hot"]
        assert "call fn" in code["dynamic"]
        if not options:
            assert "bxor" in code["hot"] and "brif" not in code["hot"]
            assert "bxor" in code["computed"] and "call fn" not in code["computed"], code["computed"]

    # Selecting a path from the wrapped result cannot remove the
    # preceding checked increment, even when the argument is constant.
    src.write_text(src.read_text().replace("forward(x, 6,", "forward(x, 18446744073709551615,"))
    exits = []
    for switch in ("", "residual"):
        run(compiler, "build", src, "-o", exe, "--target=native", "--profile=release",
            WITCHY_NATIVE_OPT_DISABLE=switch)
        p = subprocess.run([exe, "--output"], capture_output=True, timeout=10)
        assert p.returncode and not p.stdout, p
        exits.append(p.returncode)
    assert exits[0] == exits[1]


def check_composed_lanes():
    src = Path(tmp) / "composed.wy"
    src.write_text("""import console
import float

fn transform(x: [U64; 8], v: U64) -> [U64; 8]:
    let mut y: [U64; 8] = [0; 8]
    for i in 0..8:
        y[i] = U64.wrapping_add(x[i], v) ^ 21
    return y

fn nested(x: [U64; 8], v: U64, z: U64) -> [U64; 8]:
    return transform(transform(x, v), z)

type Coords:
    x: F64
    y: F64
    z: F64
    w: F64

fn scale(p: Coords, k: F64) -> Coords:
    return Coords(p.x * k, p.y * k, p.z * k, p.w * k)

fn offset(p: Coords, k: F64) -> Coords:
    return Coords(p.z + k, p.w + k, p.x + k, p.y + k)

fn vec(p: Coords, v: F64, z: F64) -> Coords:
    return offset(scale(p, v), z)

fn duplicate(p: Coords, k: F64) -> Coords:
    return Coords(p.x + k, p.x + k, p.w + k, p.z + k)

fn repeated(p: Coords, k: F64) -> Coords:
    return duplicate(scale(p, k), k)

fn touch(c: &mut U64, p: Coords) -> Coords:
    *c = *c + 1
    return p

fn counted(c: &mut U64, p: Coords, k: F64) -> Coords:
    return offset(touch(&mut *c, p), k)

fn partial(p: Coords) -> F64:
    return p.z

fn main(out: Console<Write>):
    let data: [U64; 8] = [1, 3, 5, 7, 9, 11, 13, 18446744073709551615]
    let p = Coords(0.5, 1.0, 2.5, -4.5)
    let mut n: U64 = 0
    for k in 0..3:
        let b = nested(data, k, 7)
        out.print_int(b[0])
        out.print_int(b[3])
        out.print_int(b[7])
        let q = vec(p, F64.from_u64(k), 1.5)
        out.print_f64(q.x + q.y + q.z + q.w, 1)
        let r = repeated(p, F64.from_u64(k))
        let a = counted(&mut n, p, F64.from_u64(k))
        out.print_f64(r.x + r.y + r.z + r.w, 1)
        out.print_f64(a.x + a.y + a.z + a.w, 1)
        out.print_f64(partial(q), 1)
    out.print_int(n)
""")
    expected = b'14\n12\n18446744073709551588\n6.0\n0.0\n-0.5\n1.5\n11\n49\n9\n5.5\n3.0\n3.5\n2.0\n8\n54\n14\n5.0\n6.0\n7.5\n2.5\n3\n'
    report = src.with_suffix(".tsv")
    code = inspected_functions(src, expected, WITCHY_NATIVE_OPT_REPORT=str(report))
    with report.open() as stream:
        expanded = {r["instance_key"].split("@")[0] for r in csv.DictReader(stream, delimiter="\t")
                    if r["stage"] == "typed" and "lane-calls=2" in r["decisions"]}
    # A repeated lane would duplicate the producer. A mutation would
    # make reordering observable. Neither can join the typed expansion.
    assert {"vec", "nested"} <= expanded and not {"repeated", "counted"} & expanded, expanded
    for name in ("vec", "nested"):
        assert not re.search(r"call |extractlane |insertlane |stack_addr", code[name]), code[name]
    assert code["nested"].count("store ") == 4, code["nested"]
    assert code["vec"].count("fmul ") == 2 and code["vec"].count("fadd ") == 2
    assert "(i64) -> i64" in code["partial"], code["partial"]
    inspected_functions(src, expected, WITCHY_NATIVE_OPT_DISABLE="arrayinline")
    inspected_functions(src, expected, WITCHY_NATIVE_OPT_DISABLE="arrayabi")
    inspected_functions(src, expected, WITCHY_NATIVE_CHECKED="1")


# Queue the multi-build dispatch fixture early so shorter checks can finish alongside it.
CHECKS = [check_divide_folds, check_indexed_updates, check_bit_runs, check_cell_pairs, check_shift_counts, check_increments, check_pointer_locals, check_register_results, check_token_reads, check_loan_values, check_field_words, check_short_returns, check_guarded_results, check_word_products, check_table_search, check_thresholds, check_composed_lanes, check_residual, check_checked_sums, check_recursive_entry, check_guarded_base, check_sparse_fields, check_destinations, check_word_chains, check_recursive_folds, check_shared_pressure, check_heap_elision, check_numeric, check_strength, check_field_motion, check_call_ranges, check_lane_values, check_loan_reads, check_tail_calls, check_recursive_calls, check_permutations, check_packed_tables, check_input_runs, check_filtered, check_byte_paths, check_dispatch_index, check_initializers, check_length_guards, check_returned_guards, check_large_cell, check_distinct_slots, check_read_schedule, check_stack_overwrites, check_fixed_and_wide, check_stream_sharing, check_byte_input, check_byte_output, check_byte_tables, check_stream_folds, check_map_select, check_map_formals, check_record_flow, check_projected_cycles, check_dead_recurrences, check_closure_conditions, check_captured_authority, check_window_effects, check_mixed_invariants, check_computed_fill, check_linear, check_map_expressions, check_map_extents, check_exact_tails, check_branch_overwrites, check_field_repeats, check_slice_effects, check_argument_ranges, check_known_arguments, check_returns, check_carried, check_cascade, check_masks, check_biased_field, check_columns, check_dispatch_state, check_divisions, check_continuation, check_grid, check_bins, check_assigned, check_stable_loop, check_cursor, check_arithmetic, check_maps, check_arithmetic_maps, check_stream_trips, check_streams, check_private_fields, check_tagged, check_widened, check_modified, check_invariant, check_ordered_filter, check_folds, check_reductions, check_versions, check_exchange, check_induction_channels, check_checked_values, check_field_cycle, check_ledger_fields, check_repeated, check_shifts, check_table_bounds, check_local_tables, check_choice_bounds, check_tag_wrappers, check_single_bit_divisors, check_divisor, check_vector_windows, check_slice_proofs, check_promises_and_arguments, check_argument_modes, check_effect_reports, check_poll, check_counted, check_computed, check_local_call, check_local_array, check_local_slots, check_array_loan, check_late_counts, check_scan, check_text, check_fold, check_early, check_pairs, check_choice, check_repeated_guards, check_ledger_calls, check_account, check_route, check_literal]

CHECKS.extend([check_loop_bounds, check_extent_guards, check_ordered_extrema, check_narrow_remainder, check_remainder_bounds, check_forwarded_words, check_callee_order, check_field_loads, check_vector_helpers, check_array_moves, check_word_stores, check_tag_demand, check_active_arms, check_frame_inputs, check_bound_inputs, check_table_contents, check_shared_table_inputs, check_choices])


CHECKS.extend([check_linked_table_inputs, check_resumed_guards, check_owned_cleanup, check_resolved_wrappers])


def run_checks(checks, jobs):
    """Run each check in a forked process with its own directory and executable,
    at most `jobs` at once. Report each failure in source order."""
    global tmp, exe
    pending, running, failed = list(enumerate(checks)), {}, {}
    while pending or running:
        while pending and len(running) < jobs:
            index, check = pending.pop(0)
            output = tempfile.TemporaryFile()
            sys.stdout.flush()
            sys.stderr.flush()
            pid = os.fork()
            if pid == 0:
                status = 1
                try:
                    os.dup2(output.fileno(), 1)
                    os.dup2(output.fileno(), 2)
                    with tempfile.TemporaryDirectory() as tmp:
                        exe = Path(tmp) / "program"
                        check()
                    status = 0
                except BaseException:
                    traceback.print_exc()
                finally:
                    sys.stdout.flush()
                    sys.stderr.flush()
                    os._exit(status)
            running[pid] = index, check, output
        pid, wait = os.wait()
        index, check, output = running.pop(pid)
        if os.waitstatus_to_exitcode(wait):
            output.seek(0)
            failed[index] = check.__name__, output.read().decode(errors="replace")
        output.close()
    for name, text in (failed[index] for index in sorted(failed)):
        print(f"FAIL {name}\n{text}", file=sys.stderr)
    return len(failed)


failures = run_checks(CHECKS, os.cpu_count() or 1)
print(f"{len(CHECKS) - failures} of {len(CHECKS)} optimization checks passed")
sys.exit(1 if failures else 0)
