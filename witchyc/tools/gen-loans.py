#!/usr/bin/env python3
"""Generate small Witchy programs about loans, and compare the compiler with the reference model
on them (OWNERSHIP-DESIGN §9: "CI runs both checkers on every fixture and on generated programs").

Each seed gives one program, the same one on every machine and every run. It stays inside the
part of the language `witchyc emit-core` writes in the core: numbers, records and sums of
numbers and references, `&`/`&mut` borrows and reborrows, field reads and writes, assignment,
`if`, `match`, `while` with `break` and `continue`, calls through signatures with lifetime
parameters (shared and invariant positions, outlives bounds), references returned, a `Vec<U64>`
read by `cell` and closed. The generator follows the loans it makes and writes a program it
expects both checkers to accept; then, for most seeds, it makes one change near the line between
accepted and refused: a use after a conflicting access, a conflicting access before a use, a
lifetime swapped or a bound dropped in a signature, a write through a shared reference, a
borrow of a block's local kept past the block, a `Vec` closed before a read of its element.

  gen-loans.py print SEED                       the program of one seed
  gen-loans.py run [--seeds A:B] [--save DIR] [--allow FILE] [--jobs N] [--minimise] [--execute]

`run` writes each program, compares it as `core-compare.py` does, and counts the categories.
A disagreement the allowlist does not cover fails the run. With `--minimise` each one is cut
down (lines removed while the category stays) and saved under `--save`; with `--execute` a
program the compiler accepts and the model refuses is also built and run on Wasm and native,
and its output compared with the output it would have if every reference read what it was
taken from (a use-after-free or a lost write shows as a difference or a trap).

The allowlist (`borrowck/compare-gen-allowlist.txt`) names classes, not programs:
`CATEGORY  /REGEX/  # why`, the regex matched against the model's reason (compiler accepts) or
the compiler's message (compiler refuses). See borrowck/README.md, "Generated programs".
"""
import argparse
import collections
import concurrent.futures
import itertools
import importlib.util
import os
import random
import re
import shutil
import subprocess
import sys
import tempfile

HERE = os.path.dirname(os.path.abspath(__file__))
WITCHYC_DIR = os.path.dirname(HERE)

_spec = importlib.util.spec_from_file_location("core_compare", os.path.join(HERE, "core-compare.py"))
core_compare = importlib.util.module_from_spec(_spec)
_spec.loader.exec_module(core_compare)

HEADER = """import console
import vec

type Pair:
    a: U64
    b: U64

type Ref1<'a>:
    r: &'a U64
    n: U64

type Two<'a, 'b>:
    x: &'a U64
    y: &'b U64

type Opt<'a>:
    Has(&'a U64)
    Nothing

type Res<'a>:
    Good(&'a U64)
    Bad(U64)
"""

REF = "&U64"
MREF = "&mut U64"
# What a type holds: owners are places a borrow is taken from.
NUMBERISH = ("U64", "Pair")
VIEWS = ("Ref1", "Two", "Opt", "Res")
MUTATIONS = ("use-dead", "kill-live", "signature", "write-under-reborrow", "escape", "close-early", "swap")


class Value:
    """A local of the program being written, with the loans the generator thinks it holds."""

    def __init__(self, name, ty, mutable, loans=(), depth=0):
        self.name = name
        self.ty = ty
        self.mutable = mutable
        self.loans = set(loans)  # (root, unique)
        self.dead = False        # a conflicting access was made since: a use now is refused
        self.gone = False        # its block ended (or it was moved, closed)
        self.depth = depth

    def is_ref(self):
        return self.ty.startswith("&")


class Helper:
    """A function main may call: its source, and what a call does to loans."""

    def __init__(self, name, params, result, borrows, writes=None, source=""):
        self.name = name
        self.params = params      # [type tag]
        self.result = result      # type tag or None
        self.borrows = borrows    # indices of arguments the result borrows from
        self.writes = writes      # (place index, value index): what is written through `&mut`
        self.source = source


class Gen:
    def __init__(self, seed):
        self.rng = random.Random(seed)
        self.seed = seed
        self.lines = []
        self.counter = collections.Counter()
        self.values = []
        self.indent = 1
        self.depth = 0
        self.loops = []
        self.helpers = []
        r = self.rng.random()
        self.mutation = None if r < 0.25 else self.rng.choice(MUTATIONS)
        self.mutated = False
        self.vecs = []
        self.console = True
        self.early = []

    # ---------------------------------------------------------------- names and lines
    def fresh(self, prefix):
        self.counter[prefix] += 1
        return f"{prefix}{self.counter[prefix] - 1}"

    def emit(self, text):
        self.lines.append("    " * self.indent + text)

    def chance(self, p):
        return self.rng.random() < p

    def live(self, pred=lambda v: True, dead_ok=False):
        return [v for v in self.values if not v.gone and (dead_ok or not v.dead) and pred(v)]

    def pick(self, pred=lambda v: True, dead_ok=False):
        c = self.live(pred, dead_ok)
        return self.rng.choice(c) if c else None

    # ---------------------------------------------------------------- loans
    def access(self, root, write):
        """An access to `root`: every other value holding a conflicting loan on it is dead."""
        for v in self.values:
            if v.name == root or v.gone:
                continue
            for (r, unique) in v.loans:
                if r == root and (write or unique):
                    v.dead = True

    def use(self, v):
        """`v` itself is read (a reference used, a record read)."""
        self.access(v.name, False)

    # ---------------------------------------------------------------- helpers
    def make_helpers(self):
        kinds = ["pick", "put", "field", "bump", "first", "wrap", "inner", "mid", "fieldmut", "add", "body"]
        self.rng.shuffle(kinds)
        count = self.rng.randint(2, 5)
        target = self.rng.randrange(count) if self.mutation == "signature" else -1
        for i, kind in enumerate(kinds[:count]):
            self.helpers.append(getattr(self, "helper_" + kind)(f"h{i}", i == target))
        self.mutated = self.mutated or target >= 0

    def helper_pick(self, name, bad):
        bound = self.chance(0.5)
        ret_b = bound and self.chance(0.5)
        if bad:
            choice = self.rng.randrange(3)
            if choice == 0 and bound:
                bound = False          # the body still returns `y` sometimes
                ret_b = True
            elif choice == 1:
                ret_b = True           # returns `y` with no bound
                bound = False
            else:
                bound, ret_b = False, True
        b = "'b: 'a" if bound else "'b"
        body = f"    if *x > *y:\n        return {'y' if ret_b else 'x'}\n    return x\n" if self.chance(0.6) else f"    return {'y' if ret_b else 'x'}\n"
        src = f"fn {name}<'a, {b}>(x: &'a U64, y: &'b U64) -> &'a U64:\n{body}"
        return Helper(name, [REF, REF], REF, [0, 1] if bound else [0], source=src)

    def helper_put(self, name, bad):
        lt = "'b" if bad else "'a"
        bounds = ", 'b" if bad else ""
        src = f"fn {name}<'a{bounds}>(s: &mut Ref1<'a>, y: &{lt} U64):\n    (*s).r = y\n"
        return Helper(name, ["&mut Ref1", REF], None, [], writes=(0, 1), source=src)

    def helper_field(self, name, bad):
        f = self.rng.choice("ab")
        if bad:
            src = f"fn {name}<'a>(p: &'a Pair) -> &'a U64:\n    let z: U64 = (*p).{f}\n    return &z\n"
        else:
            src = f"fn {name}<'a>(p: &'a Pair) -> &'a U64:\n    return &(*p).{f}\n"
        return Helper(name, ["&Pair"], REF, [0], source=src)

    def helper_bump(self, name, bad):
        src = f"fn {name}(x: &mut U64, y: &U64):\n    *x = *x + *y\n"
        if bad:
            src = f"fn {name}(x: &mut U64, y: &U64):\n    let w = &mut *x\n    *x = *y\n    *w = 1\n"
        return Helper(name, [MREF, REF], None, [], source=src)

    def helper_first(self, name, bad):
        which = "x" if bad else "y"
        src = f"fn {name}<'p, 'a, 'b>(t: &'p Two<'a, 'b>) -> &'b U64:\n    let q = (*t).{which}\n    return q\n"
        return Helper(name, ["&Two"], REF, [0], source=src)

    def helper_wrap(self, name, bad):
        if bad:
            src = f"fn {name}<'a, 'b>(x: &'a U64, y: &'b U64) -> Opt<'a>:\n    if *x > 3:\n        return Has(y)\n    return Nothing\n"
        else:
            src = f"fn {name}<'a, 'b>(x: &'a U64, y: &'b U64) -> Opt<'a>:\n    if *y > 3:\n        return Has(x)\n    return Nothing\n"
        return Helper(name, [REF, REF], "Opt", [0], source=src)

    def helper_inner(self, name, bad):
        if bad:
            src = f"fn {name}<'s, 'a>(s: &'s Ref1<'a>) -> &'a U64:\n    return &(*s).n\n"
        else:
            src = f"fn {name}<'s, 'a>(s: &'s Ref1<'a>) -> &'a U64:\n    let q = (*s).r\n    return q\n"
        return Helper(name, ["&Ref1"], REF, [0], source=src)

    def helper_mid(self, name, bad):
        if bad:
            src = f"fn {name}<'a, 'b>(m: &'a mut U64, k: &'b mut U64) -> &'a mut U64:\n    *m = *m + 1\n    return k\n"
        else:
            src = f"fn {name}<'a, 'b>(m: &'a mut U64, k: &'b mut U64) -> &'a mut U64:\n    *k = *m + 1\n    return m\n"
        return Helper(name, [MREF, MREF], MREF, [0], source=src)

    def helper_fieldmut(self, name, bad):
        f = self.rng.choice("ab")
        if bad:
            src = f"fn {name}<'a>(p: &'a mut Pair) -> &'a mut U64:\n    let r = &mut (*p).{f}\n    (*p).{f} = 2\n    return r\n"
        else:
            src = f"fn {name}<'a>(p: &'a mut Pair) -> &'a mut U64:\n    (*p).a = (*p).b\n    return &mut (*p).{f}\n"
        return Helper(name, ["&mut Pair"], MREF, [0], source=src)

    def helper_add(self, name, bad):
        if bad:
            src = f"fn {name}<'r, 'a, 'b: 'a>(s: &'r mut Ref1<'a>) -> &'r mut Ref1<'b>:\n    return s\n"
            return Helper(name, ["&mut Ref1"], None, [], source=src)
        src = f"fn {name}<'r, 'a>(s: &'r mut Ref1<'a>, y: &'a U64) -> &'r mut Ref1<'a>:\n    (*s).n = (*s).n + *y\n    return s\n"
        return Helper(name, ["&mut Ref1", REF], None, [], writes=(0, 1), source=src)

    def helper_body(self, name, bad):
        """A body written by the statement generator, returning a reference by the signature."""
        sub = Gen(self.rng.randrange(1 << 30))
        sub.mutation = None
        sub.console = False
        sub.indent = 1
        bound = self.chance(0.4)
        params = [Value("x", "&mut Pair", False, {("'a", True)}), Value("y", REF, False, {("'b", False)}),
                  Value("s", "&mut Ref1", False, {("'a", True), ("'b", False)})]
        sub.values = params
        for _ in range(self.rng.randint(1, 5)):
            sub.statement(0)
            if self.chance(0.15):
                early = sub.pick(lambda v: v.ty == REF)
                if early is not None:
                    sub.emit(f"if {sub.number()} > {self.rng.randint(0, 9)}:")
                    sub.emit(f"    return {early.name}")
                    sub.use(early)
                    sub.early.append(early)
        allowed = {"'a", "x", "s"} | ({"'b"} if bound else set())
        ok = [v for v in sub.live(lambda v: v.ty == REF) if all(r in allowed for r, _ in v.loans)]
        bad_pick = [v for v in sub.live(lambda v: v.ty == REF, dead_ok=True) if v not in ok]
        if any(not all(r in allowed for r, _ in v.loans) or v.dead for v in sub.early):
            bad = False  # an early return is refused already
        if bad and bad_pick:
            r = self.rng.choice(bad_pick)
        elif ok:
            r = self.rng.choice(ok)
        else:
            sub.emit("let q = &(*x).a")
            r = Value("q", REF, False)
        sub.emit(f"return {r.name}")
        b = "'b: 'a" if bound else "'b"
        src = f"fn {name}<'a, {b}>(x: &'a mut Pair, y: &'b U64, s: &'a mut Ref1<'b>) -> &'a U64:\n" + "\n".join(sub.lines) + "\n"
        return Helper(name, ["&mut Pair", REF, "&mut Ref1"], REF, [0, 2, 1] if bound else [0, 2], source=src)

    # ---------------------------------------------------------------- expressions
    def number(self, depth=0):
        """A number expression; reads what it names."""
        choices = ["lit"]
        nums = self.live(lambda v: v.ty == "U64")
        refs = self.live(lambda v: v.ty in (REF, MREF))
        pairs = self.live(lambda v: v.ty == "Pair")
        prefs = self.live(lambda v: v.ty in ("&Pair", "&mut Pair"))
        recs = self.live(lambda v: v.ty == "Ref1")
        if nums: choices += ["num"] * 3
        if refs: choices += ["deref"] * 3
        if pairs: choices += ["field"]
        if prefs: choices += ["pfield"]
        if recs: choices += ["recn"]
        vecs = self.live(lambda v: v.ty == "Vec")
        if vecs: choices += ["len"]
        if depth == 0: choices += ["sum"]
        c = self.rng.choice(choices)
        if c == "lit":
            return str(self.rng.randint(0, 9))
        if c == "num":
            v = self.rng.choice(nums); self.access(v.name, False); return v.name
        if c == "deref":
            v = self.rng.choice(refs); self.use(v); return f"*{v.name}"
        if c == "field":
            v = self.rng.choice(pairs); self.access(v.name, False); return f"{v.name}.{self.rng.choice('ab')}"
        if c == "pfield":
            v = self.rng.choice(prefs); self.use(v)
            return f"(*{v.name}).{self.rng.choice('ab')}" if self.chance(0.5) else f"{v.name}.{self.rng.choice('ab')}"
        if c == "len":
            v = self.rng.choice(vecs); self.access(v.name, False); return f"{v.name}.len()"
        if c == "recn":
            v = self.rng.choice(recs); self.access(v.name, False); return f"{v.name}.n"
        return f"{self.number(1)} + {self.number(1)}"

    def shared_ref(self):
        """An expression of type `&U64` and the loans it carries."""
        opts = []
        owners = self.live(lambda v: v.ty in NUMBERISH)
        refs = self.live(lambda v: v.ty in (REF, MREF))
        prefs = self.live(lambda v: v.ty in ("&Pair", "&mut Pair"))
        recs = self.live(lambda v: v.ty == "Ref1")
        vecs = self.live(lambda v: v.ty == "Vec")
        if owners: opts += ["borrow"] * 4
        if refs: opts += ["reref"] * 2
        if prefs: opts += ["pfield"]
        if recs: opts += ["recfield"]
        if vecs: opts += ["cell"]
        if not opts:
            return None, set()
        c = self.rng.choice(opts)
        if c == "borrow":
            v = self.rng.choice(owners)
            self.access(v.name, False)
            if v.ty == "Pair":
                f = self.rng.choice("ab")
                return f"&{v.name}.{f}", {(v.name, False)}
            return f"&{v.name}", {(v.name, False)}
        if c == "reref":
            v = self.rng.choice(refs)
            self.use(v)
            if v.ty == REF:
                return v.name, set(v.loans)
            return f"&*{v.name}", set(v.loans) | {(v.name, False)}
        if c == "pfield":
            v = self.rng.choice(prefs)
            self.use(v)
            return f"&(*{v.name}).{self.rng.choice('ab')}", set(v.loans) | {(v.name, False)}
        if c == "recfield":
            v = self.rng.choice(recs)
            self.access(v.name, False)
            return f"{v.name}.r", set(v.loans)
        v = self.rng.choice(vecs)
        self.access(v.name, False)
        return f"{v.name}.cell({self.rng.randint(0, 1)})", {(v.name, False)}

    def unique_ref(self):
        """An expression of type `&mut U64`, and its loans."""
        opts = []
        owners = self.live(lambda v: v.ty in NUMBERISH and v.mutable)
        mrefs = self.live(lambda v: v.ty == MREF)
        prefs = self.live(lambda v: v.ty == "&mut Pair")
        vecs = self.live(lambda v: v.ty == "Vec")
        if owners: opts += ["borrow"] * 3
        if mrefs: opts += ["reborrow"]
        if prefs: opts += ["pfield"]
        if vecs: opts += ["cell"]
        if not opts:
            return None, set()
        c = self.rng.choice(opts)
        if c == "cell":
            v = self.rng.choice(vecs)
            self.access(v.name, True)
            return f"{v.name}.cell_mut({self.rng.randint(0, 1)})", {(v.name, True)}
        if c == "borrow":
            v = self.rng.choice(owners)
            self.access(v.name, True)
            if v.ty == "Pair":
                return f"&mut {v.name}.{self.rng.choice('ab')}", {(v.name, True)}
            return f"&mut {v.name}", {(v.name, True)}
        if c == "reborrow":
            v = self.rng.choice(mrefs)
            self.access(v.name, True)
            return f"&mut *{v.name}", set(v.loans) | {(v.name, True)}
        v = self.rng.choice(prefs)
        self.access(v.name, True)
        return f"&mut (*{v.name}).{self.rng.choice('ab')}", set(v.loans) | {(v.name, True)}

    def argument(self, tag):
        """An argument of a helper's parameter type, and its loans (None when there is none)."""
        if tag == REF:
            return self.shared_ref()
        if tag == MREF:
            return self.unique_ref()
        if tag in ("&Pair", "&mut Pair", "&Ref1", "&mut Ref1", "&Two"):
            unique = tag.startswith("&mut")
            ty = tag.split()[-1].lstrip("&")
            refs = self.live(lambda v: v.ty == tag) if not unique else []
            owners = self.live(lambda v: v.ty == ty and (v.mutable or not unique))
            if refs and self.chance(0.3):
                v = self.rng.choice(refs); self.use(v); return v.name, set(v.loans)
            if not owners:
                return None, set()
            v = self.rng.choice(owners)
            self.access(v.name, unique)
            return f"&{'mut ' if unique else ''}{v.name}", set(v.loans) | {(v.name, unique)}
        return None, set()

    # ---------------------------------------------------------------- statements
    def bind(self, ty, expr, loans, mutable=False, annotate=None):
        name = self.fresh({"U64": "n", "Pair": "p", REF: "r", MREF: "m", "Ref1": "s", "Two": "t", "Opt": "o",
                           "Res": "e", "&Pair": "q", "&mut Pair": "q", "&Ref1": "w", "&mut Ref1": "w"}.get(ty, "x"))
        ann = f": {annotate}" if annotate else ""
        self.emit(f"let {'mut ' if mutable else ''}{name}{ann} = {expr}")
        v = Value(name, ty, mutable, loans, self.depth)
        self.values.append(v)
        return v

    def statement(self, nest):
        kinds = ["let-num", "let-ref", "let-mref", "let-pair", "assign", "write-through", "print", "print",
                 "let-rec", "rec-write", "call", "call", "let-two", "let-sum", "reassign", "pref", "push"]
        if nest < 2:
            kinds += ["if", "while", "match"]
        if self.loops:
            kinds += ["exit"]
        k = self.rng.choice(kinds)
        getattr(self, "st_" + k.replace("-", "_"))(nest)

    def st_let_num(self, nest):
        self.bind("U64", self.number(), set(), mutable=self.chance(0.7), annotate="U64")

    def st_let_pair(self, nest):
        self.bind("Pair", f"Pair({self.number()}, {self.number()})", set(), mutable=self.chance(0.7))

    def st_let_ref(self, nest):
        e, loans = self.shared_ref()
        if e is not None:
            self.bind(REF, e, loans, mutable=self.chance(0.3))

    def st_let_mref(self, nest):
        e, loans = self.unique_ref()
        if e is not None:
            self.bind(MREF, e, loans)

    def st_pref(self, nest):
        e, loans = self.argument(self.rng.choice(["&Pair", "&mut Pair", "&Ref1", "&mut Ref1"]))
        if e is not None:
            ty = "&mut " if e.startswith("&mut") else "&"
            base = self.values[[v.name for v in self.values].index(e.split()[-1].lstrip("&"))].ty if e.split()[-1].lstrip("&") in [v.name for v in self.values] else None
            if base in ("Pair", "Ref1"):
                self.bind(ty + base, e, loans)

    def st_assign(self, nest):
        v = self.pick(lambda v: v.ty in ("U64", "Pair") and v.mutable)
        if not v:
            return self.st_let_num(nest)
        e = self.number()
        self.access(v.name, True)
        if v.ty == "Pair":
            self.emit(f"{v.name}.{self.rng.choice('ab')} = {e}")
        else:
            self.emit(f"{v.name} = {e}")

    def st_write_through(self, nest):
        v = self.pick(lambda v: v.ty in (MREF, "&mut Pair", "&mut Ref1"))
        if not v:
            return self.st_assign(nest)
        e = self.number()
        self.access(v.name, True)
        if v.ty in (MREF, REF):
            self.emit(f"*{v.name} = {e}")
        elif v.ty == "&mut Ref1":
            self.emit(f"(*{v.name}).n = {e}")
        else:
            f = self.rng.choice("ab")
            self.emit(f"(*{v.name}).{f} = {e}" if self.chance(0.5) else f"{v.name}.{f} = {e}")

    def st_push(self, nest):
        v = self.pick(lambda v: v.ty == "Vec")
        if not v:
            return self.st_let_num(nest)
        e = self.number()
        self.access(v.name, True)
        self.emit(f"let _ = {v.name}.push_mut(&allocator, {e})")

    def st_print(self, nest):
        if not self.console:
            return self.st_let_num(nest)
        self.emit(f"console.print_int({self.number()})")

    def st_let_rec(self, nest):
        e, loans = self.shared_ref()
        if e is None:
            return
        self.bind("Ref1", f"Ref1({e}, {self.number()})", loans, mutable=self.chance(0.6))

    def st_rec_write(self, nest):
        v = self.pick(lambda v: v.ty == "Ref1" and v.mutable)
        if not v:
            return self.st_let_rec(nest)
        if self.chance(0.5):
            e, loans = self.shared_ref()
            if e is None:
                return
            self.access(v.name, True)
            v.loans |= loans
            self.emit(f"{v.name}.r = {e}")
        else:
            e = self.number()
            self.access(v.name, True)
            self.emit(f"{v.name}.n = {e}")

    def st_let_two(self, nest):
        a, la = self.shared_ref()
        b, lb = self.shared_ref()
        if a is None or b is None:
            return
        t = self.bind("Two", f"Two({a}, {b})", la | lb)
        if self.chance(0.5):
            self.access(t.name, False)
            self.bind(REF, f"{t.name}.{self.rng.choice('xy')}", set(t.loans))

    def st_let_sum(self, nest):
        if self.chance(0.5):
            e, loans = self.shared_ref()
            if e is None:
                return
            if self.chance(0.5):
                self.bind("Opt", f"Has({e})", loans, annotate="Opt")
            else:
                self.bind("Res", f"Good({e})", loans, annotate="Res")
        elif self.chance(0.5):
            self.bind("Opt", "Nothing", set(), annotate="Opt")
        else:
            self.bind("Res", f"Bad({self.number()})", set(), annotate="Res")

    def st_reassign(self, nest):
        v = self.pick(lambda v: v.ty == REF and v.mutable)
        if self.mutation == "escape" and not self.mutated and v is not None and nest == 0 and not self.loops:
            # A borrow of a block's own local kept past the block.
            self.mutated = True
            self.emit(f"if {self.number()} > {self.rng.randint(0, 5)}:")
            self.indent += 1
            k = self.fresh("k")
            self.emit(f"let {k}: U64 = {self.number()}")
            self.access(v.name, True)
            self.emit(f"{v.name} = &{k}")
            self.indent -= 1
            v.loans.add((k, False))
            v.dead = False
            self.emit(f"console.print_int(*{v.name})")
            return
        if not v:
            return self.st_let_ref(nest)
        e, loans = self.shared_ref()
        if e is None or e == v.name:
            return
        self.access(v.name, True)
        v.loans = loans if v.depth == self.depth else v.loans | loans
        v.dead = False
        self.emit(f"{v.name} = {e}")

    def st_call(self, nest):
        if not self.helpers:
            return
        h = self.rng.choice(self.helpers)
        args, loans = [], []
        for tag in h.params:
            e, l = self.argument(tag)
            if e is None:
                return
            args.append(e)
            loans.append(l)
        if h.name in [a.split("(")[0] for a in args]:
            return
        call = f"{h.name}({', '.join(args)})"
        if h.writes is not None:
            place = args[h.writes[0]].split()[-1]
            for v in self.values:
                if v.name == place:
                    v.loans |= loans[h.writes[1]]
        if h.result is None:
            self.emit(call)
            return
        got = set()
        for i in h.borrows:
            if i < len(loans):
                got |= loans[i]
        self.bind(h.result, call, got, annotate="Opt" if h.result == "Opt" else None)

    def block(self, nest, count):
        self.indent += 1
        self.depth += 1
        before = len(self.values)
        for _ in range(count):
            self.statement(nest + 1)
        if len(self.lines) and self.lines[-1].endswith(":"):
            self.emit(f"let {self.fresh('z')}: U64 = 0")
        # The block's own locals end here: what borrows them is dead.
        mine = self.values[before:]
        for v in mine:
            v.gone = True
        names = {v.name for v in mine}
        for v in self.values:
            if any(r in names for r, _ in v.loans):
                v.dead = True
        self.depth -= 1
        self.indent -= 1

    def st_if(self, nest):
        self.emit(f"if {self.number()} > {self.rng.randint(0, 9)}:")
        self.block(nest, self.rng.randint(1, 3))
        if self.chance(0.6):
            self.emit("else:")
            self.block(nest, self.rng.randint(1, 3))

    def st_while(self, nest):
        i = self.fresh("i")
        self.emit(f"let mut {i}: U64 = 0")
        self.emit(f"while {i} < {self.rng.randint(1, 4)}:")
        self.indent += 1
        self.emit(f"{i} = {i} + 1")
        self.indent -= 1
        self.loops.append(i)
        self.block(nest, self.rng.randint(1, 4))
        self.loops.pop()

    def st_exit(self, nest):
        self.emit(f"if {self.number()} > {self.rng.randint(0, 9)}:")
        self.indent += 1
        self.emit(self.rng.choice(["break", "continue"]))
        self.indent -= 1

    def st_match(self, nest):
        v = self.pick(lambda v: v.ty in ("Opt", "Res"))
        if not v:
            return self.st_let_sum(nest)
        self.access(v.name, False)
        self.emit(f"match {v.name}:")
        self.indent += 1
        q = self.fresh("b")
        arms = [(f"Has({q})", True), ("Nothing", False)] if v.ty == "Opt" else [(f"Good({q})", True), (f"Bad({q}k)", False)]
        for pattern, binds in arms:
            self.emit(pattern + ":")
            self.depth += 1
            if binds:
                self.values.append(Value(q, REF, False, set(v.loans), self.depth))
            if v.ty == "Res" and not binds:
                self.values.append(Value(q + "k", "U64", False, set(), self.depth))
            self.block(nest, self.rng.randint(1, 2))
            self.depth -= 1
            for w in self.values:
                if w.name in (q, q + "k"):
                    w.gone = True
        self.indent -= 1

    # ---------------------------------------------------------------- the program
    def program(self):
        self.make_helpers()
        self.indent = 1
        n = self.rng.randint(2, 4)
        for _ in range(n):
            self.bind("U64", str(self.rng.randint(0, 9)), set(), mutable=True, annotate="U64")
        if self.chance(0.6):
            self.bind("Pair", f"Pair({self.rng.randint(0, 9)}, {self.rng.randint(0, 9)})", set(), mutable=True)
        if self.chance(0.35):
            v = self.bind("Vec", "Vec.new()", set(), mutable=True, annotate="Vec<U64>")
            self.emit(f"let _ = {v.name}.push_mut(&allocator, {self.rng.randint(0, 9)})")
            self.emit(f"let _ = {v.name}.push_mut(&allocator, {self.rng.randint(0, 9)})")
            self.vecs.append(v)
        for _ in range(self.rng.randint(4, 14)):
            self.statement(0)
            if self.mutation == "kill-live" and not self.mutated and self.chance(0.15):
                self.kill_live()
            if self.mutation == "close-early" and not self.mutated and self.vecs and self.chance(0.2):
                self.close_early()
        if self.mutation == "kill-live" and not self.mutated:
            self.kill_live()
        if self.mutation == "close-early" and not self.mutated and self.vecs:
            self.close_early()
        # Uses at the end: the live references, and for `use-dead` one that is not.
        for v in self.live(lambda v: v.is_ref() or v.ty in VIEWS):
            if self.chance(0.4):
                self.final_use(v)
        if self.mutation == "use-dead" and not self.mutated:
            dead = [v for v in self.values if v.dead and not v.gone and (v.is_ref() or v.ty in VIEWS)]
            if dead:
                self.final_use(self.rng.choice(dead))
                self.mutated = True
            else:
                self.kill_live()
        if self.mutation == "write-under-reborrow" and not self.mutated:
            # A write through a `&mut` while a reference taken through it is still to be used.
            m = self.pick(lambda v: v.ty == MREF)
            if m is None:
                e, loans = self.unique_ref()
                m = self.bind(MREF, e, loans) if e is not None else None
            if m is not None:
                r = self.bind(REF, f"&*{m.name}", set(m.loans) | {(m.name, False)})
                self.emit(f"*{m.name} = {self.number()}")
                self.access(m.name, True)
                self.final_use(r)
                self.mutated = True
        if self.mutation == "escape" and not self.mutated:
            self.depth = 0
            self.bind(REF, f"&{self.pick(lambda v: v.ty == 'U64').name}", set(), mutable=True)
            self.st_reassign(0)
        for v in self.vecs:
            if not v.gone:
                self.emit(f"{v.name}.close()")
        if self.mutation == "close-early" and self.mutated:
            self.emit(f"console.print_int(*{self.closed_read})")
        main = "\n".join(self.lines)
        if self.mutation == "swap" and not self.mutated:
            main = self.swap(main)
        helpers = "\n".join(h.source for h in self.helpers)
        return f"// gen-loans seed {self.seed} mutation {self.mutation if self.mutated else 'none'}\n{HEADER}\n{helpers}\nfn main(console: Console<Write>, allocator: Allocator):\n{main}\n"

    def final_use(self, v):
        if v.ty in (REF, MREF):
            self.emit(f"console.print_int(*{v.name})")
        elif v.ty in ("&Pair", "&mut Pair"):
            self.emit(f"console.print_int((*{v.name}).a)")
        elif v.ty in ("&Ref1", "&mut Ref1"):
            self.emit(f"console.print_int((*{v.name}).n)")
        elif v.ty == "Ref1":
            q = self.fresh("u")
            self.emit(f"let {q} = {v.name}.r")
            self.emit(f"console.print_int(*{q})")
        elif v.ty == "Two":
            q = self.fresh("u")
            self.emit(f"let {q} = {v.name}.{self.rng.choice('xy')}")
            self.emit(f"console.print_int(*{q})")
        elif v.ty in ("Opt", "Res"):
            q = self.fresh("u")
            self.emit(f"match {v.name}:")
            if v.ty == "Opt":
                self.emit(f"    Has({q}):\n            console.print_int(*{q})\n        Nothing:\n            console.print_int(0)")
            else:
                self.emit(f"    Good({q}):\n            console.print_int(*{q})\n        Bad({q}c):\n            console.print_int({q}c)")
        self.use(v)

    def kill_live(self):
        """A conflicting access to what a live reference borrows, and a use of the reference after."""
        cands = [v for v in self.live(lambda v: v.is_ref() or v.ty in VIEWS) if v.loans]
        cands = [v for v in cands if any(not r.startswith("'") for r, _ in v.loans)]
        if not cands:
            return
        v = self.rng.choice(cands)
        root = self.rng.choice(sorted(r for r, _ in v.loans))
        owner = next((w for w in self.values if w.name == root and not w.gone), None)
        if owner is None:
            return
        if owner.ty == "U64" and owner.mutable:
            self.emit(f"{root} = {self.rng.randint(0, 9)}")
        elif owner.ty == "Pair" and owner.mutable:
            self.emit(f"{root}.{self.rng.choice('ab')} = {self.rng.randint(0, 9)}")
        elif owner.ty == MREF:
            self.emit(f"*{root} = {self.rng.randint(0, 9)}")
        elif owner.ty in ("U64", "Pair"):
            return
        else:
            self.emit(f"console.print_int({'*' if owner.ty == REF else ''}{root}{'.n' if owner.ty == 'Ref1' else ''})" if owner.ty in (REF, "Ref1") else f"let {self.fresh('z')} = &{root}")
        self.access(root, True)
        self.final_use(v)
        self.mutated = True

    def close_early(self):
        v = self.rng.choice(self.vecs)
        r = self.fresh("c")
        self.emit(f"let {r} = {v.name}.cell({self.rng.randint(0, 1)})")
        self.emit(f"{v.name}.close()")
        v.gone = True
        self.closed_read = r
        self.mutated = True

    def swap(self, main):
        lines = main.split("\n")
        simple = [i for i in range(len(lines) - 1)
                  if lines[i].startswith("    ") and not lines[i].startswith("     ") and not lines[i].endswith(":")
                  and lines[i + 1].startswith("    ") and not lines[i + 1].startswith("     ") and not lines[i + 1].endswith(":")]
        if not simple:
            return main
        i = self.rng.choice(simple)
        a, b = lines[i], lines[i + 1]
        # Never put a use before the `let` of what it uses.
        m = re.match(r"\s*let (?:mut )?(\w+)", a)
        if m and re.search(r"\b" + m.group(1) + r"\b", b):
            return main
        lines[i], lines[i + 1] = b, a
        self.mutated = True
        return "\n".join(lines)


def generate(seed):
    return Gen(seed).program()


# ------------------------------------------------------------------------- comparing
def read_allowlist(path):
    """Two kinds of line. `CATEGORY  /REGEX/  # why`: a class of disagreement, matched against the
    model's reason where the compiler accepts and the compiler's message where it refuses.
    `seed N FUNCTION CATEGORY  # why`: one generated function, for a disagreement no class covers
    (a compiler hole that is reported and not yet fixed)."""
    rules = []
    if not path:
        return rules
    with open(path) as f:
        for number, line in enumerate(f, 1):
            if not line.strip() or line.lstrip().startswith("#"):
                continue
            m = re.match(r"^(\S+)\s+/(.*)/\s+#\s*(\S.*)$", line.rstrip("\n"))
            if m and m.group(1) in core_compare.DISAGREE:
                rules.append((m.group(1), re.compile(m.group(2)), m.group(3)))
                continue
            m = re.match(r"^seed\s+(\d+)\s+(\S+)\s+(\S+)\s+#\s*(\S.*)$", line.rstrip("\n"))
            if m and m.group(3) in core_compare.DISAGREE:
                rules.append((m.group(3), (int(m.group(1)), m.group(2)), m.group(4)))
                continue
            sys.exit(f"{path}:{number}: expected `CATEGORY  /REGEX/  # why` or `seed N FUNCTION CATEGORY  # why`")
    return rules


def allowed_by(rules, category, detail, seed=None, function=None):
    for i, (c, pattern, _) in enumerate(rules):
        if c != category:
            continue
        if isinstance(pattern, tuple):
            if pattern == (seed, function):
                return i
        elif pattern.search(detail):
            return i
    return None


def shown_rule(rule):
    c, pattern, _ = rule
    return f"{c} seed {pattern[0]} {pattern[1]}" if isinstance(pattern, tuple) else f"{c} /{pattern.pattern}/"


def compare_text(text, witchyc, checker, directory):
    path = os.path.join(directory, "p.wy")
    with open(path, "w") as f:
        f.write(text)
    return core_compare.compare(path, witchyc, checker)


LOOP_STEP = re.compile(r"^\s*(i\d+) = \1 \+ 1$")


def normalised(detail):
    """A reason with the names and line numbers taken out: what the minimiser keeps."""
    return re.sub(r"line \d+", "line N", re.sub(r"`[^`]*`", "`X`", detail))


def minimise(text, function, category, detail, witchyc, checker, directory):
    """Delete lines (and blocks) while the function keeps its category and its reason."""
    reason = normalised(detail)
    # The program stays one both checkers read whole: every function inside the model, none
    # refused for a reason not about loans, and where the compiler accepts the function, every
    # other function accepted too (so the cut-down program still builds and runs).
    fine = {"agree-accept", "agree-refuse", "compiler-accepts-model-refuses", "compiler-refuses-model-accepts"}
    if category == "compiler-accepts-model-refuses":
        fine = {"agree-accept", "compiler-accepts-model-refuses"}

    def keeps(candidate):
        rows = compare_text(candidate, witchyc, checker, directory)
        return all(c in fine for _, c, _ in rows) and any(n == function and c == category and normalised(d) == reason for n, c, d in rows)

    lines = text.split("\n")
    header_end = next((i for i, l in enumerate(lines) if l.startswith("fn ")), 0)
    chunk = max(1, (len(lines) - header_end) // 2)
    while chunk >= 1:
        i = header_end
        changed = False
        while i < len(lines):
            candidate = lines[:i] + lines[i + chunk:]
            # A loop's counter is never cut: the program still ends when it runs.
            if any(LOOP_STEP.match(l) for l in lines[i:i + chunk]):
                i += chunk
                continue
            if keeps("\n".join(candidate)):
                lines = candidate
                changed = True
            else:
                i += chunk
        if not changed:
            chunk //= 2
    # Then whole compound statements: a line ending in `:` with the lines indented under it
    # (and a `while`'s counter before it), and an `if`'s `else:` part.
    def indent(line):
        return len(line) - len(line.lstrip(" "))

    progress = True
    while progress:
        progress = False
        i = header_end
        while i < len(lines):
            if lines[i].rstrip().endswith(":") and lines[i].strip():
                end = i + 1
                while end < len(lines) and lines[end].strip() and indent(lines[end]) > indent(lines[i]):
                    end += 1
                start = i
                m = re.match(r"\s*while (i\d+) <", lines[i])
                if m and i > 0 and re.match(r"\s*let mut " + m.group(1) + ":", lines[i - 1]):
                    start = i - 1
                for candidate in (lines[:start] + lines[end:], lines[:i] + ["    " * (indent(lines[i]) // 4) + "console.print_int(0)"] + lines[end:]):
                    if candidate != lines and keeps("\n".join(candidate)):
                        lines = candidate
                        progress = True
                        break
                else:
                    i += 1
                    continue
                continue
            i += 1
        # And single lines again, now that blocks are gone.
        i = header_end
        while i < len(lines):
            if not LOOP_STEP.match(lines[i]) and keeps("\n".join(lines[:i] + lines[i + 1:])):
                lines = lines[:i] + lines[i + 1:]
                progress = True
            else:
                i += 1
    # Then drop the type declarations nothing names.
    i = 0
    while i < header_end and i < len(lines):
        if lines[i].startswith("type "):
            end = i + 1
            while end < len(lines) and (lines[end].startswith("    ") or not lines[end].strip()):
                end += 1
            candidate = lines[:i] + lines[end:]
            if keeps("\n".join(candidate)):
                lines = candidate
                header_end -= end - i
                continue
        i += 1
    return "\n".join(lines)


def execute(text, witchyc, host, directory):
    """Build and run on Wasm and native; the outputs, or why there are none."""
    src = os.path.join(directory, "x.wy")
    with open(src, "w") as f:
        f.write(text)
    out = {}
    wasm = os.path.join(directory, "x.wasm")
    b = subprocess.run([witchyc, "build", src, "-o", wasm], capture_output=True, text=True, timeout=120)
    if b.returncode != 0:
        return {"build": (b.stdout + b.stderr).strip()[:300]}
    try:
        r = subprocess.run([host, wasm, "--output", "--allocator"], capture_output=True, text=True, timeout=30)
        out["wasm"] = (r.returncode, r.stdout, r.stderr.strip()[:300])
    except subprocess.TimeoutExpired:
        out["wasm"] = ("timeout", "", "")
    exe = os.path.join(directory, "x.bin")
    b = subprocess.run([witchyc, "build", src, "-o", exe, "--target=native"], capture_output=True, text=True, timeout=120)
    if b.returncode == 0:
        try:
            r = subprocess.run([exe, "--output", "--allocator"], capture_output=True, text=True, timeout=30)
            out["native"] = (r.returncode, r.stdout, r.stderr.strip()[:300])
        except subprocess.TimeoutExpired:
            out["native"] = ("timeout", "", "")
    else:
        out["native-build"] = (b.stdout + b.stderr).strip()[:300]
    return out


def run_seeds(seeds, args, rules):
    """`run_seed` for each of `seeds`, emitting their programs' core in one batch."""
    texts = [generate(seed) for seed in seeds]
    with tempfile.TemporaryDirectory(prefix="gen-loans-") as d:
        paths = []
        for seed, text in zip(seeds, texts):
            paths.append(os.path.join(d, f"{seed}.wy"))
            with open(paths[-1], "w") as f:
                f.write(text)
        emitted = core_compare.emit_batch(paths, args.witchyc)
        rows = [core_compare.compare(path, args.witchyc, args.checker, emitted[path]) for path in paths]
    return [run_seed(seed, args, rules, text, program) for seed, text, program in zip(seeds, texts, rows)]


def run_seed(seed, args, rules, text=None, rows=None):
    text = generate(seed) if text is None else text
    # Batched seeds already have a verdict. Only standalone comparisons
    # and individual minimisations need another workspace.
    if rows is None:
        with tempfile.TemporaryDirectory(prefix="gen-loans-") as d:
            rows = compare_text(text, args.witchyc, args.checker, d)
    found = []
    for name, category, detail in rows:
        if category in core_compare.DISAGREE:
            rule = allowed_by(rules, category, detail, seed, name)
            case = {"seed": seed, "function": name, "category": category, "detail": detail, "rule": rule}
            if args.minimise and (rule is None or args.minimise_all):
                with tempfile.TemporaryDirectory(prefix="gen-loans-") as d:
                    small = minimise(text, name, category, detail, args.witchyc, args.checker, d)
                    case["minimal"] = small
                    rows2 = compare_text(small, args.witchyc, args.checker, d)
                    case["minimal-detail"] = next((x for n, c, x in rows2 if n == name and c == category), detail)
                    if args.execute and category == "compiler-accepts-model-refuses":
                        case["run"] = execute(small, args.witchyc, args.host, d)
                        case["run-full"] = execute(text, args.witchyc, args.host, d)
            found.append(case)
    return seed, text, rows, found


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    sub = parser.add_subparsers(dest="command", required=True)
    p = sub.add_parser("print")
    p.add_argument("seed", type=int)
    r = sub.add_parser("run")
    r.add_argument("--seeds", default="0:500", help="A:B, the seeds A up to B")
    r.add_argument("--witchyc", default=os.path.join(WITCHYC_DIR, "target", "release", "witchyc"))
    r.add_argument("--checker", default=os.path.join(WITCHYC_DIR, "borrowck", ".lake", "build", "bin", "witchy-borrowck"))
    r.add_argument("--host", default=os.path.join(WITCHYC_DIR, "tools", "wasmtime-host", "target", "release", "witchy-wasmtime-host"))
    r.add_argument("--allow", help="allowlist of classes of justified disagreements")
    r.add_argument("--jobs", type=int, default=os.cpu_count() or 4)
    r.add_argument("--cache", help="keep the checker's results here, keyed by checker and core")
    r.add_argument("--save", help="directory for each disagreement found (program, and its minimised form)")
    r.add_argument("--minimise", action="store_true", help="cut each disagreement the allowlist does not cover down")
    r.add_argument("--minimise-all", action="store_true", help="cut every disagreement down, allowed or not")
    r.add_argument("--execute", action="store_true", help="build and run the minimised compiler-accepts cases")
    r.add_argument("--quiet", action="store_true")
    args = parser.parse_args()
    core_compare.CACHE = getattr(args, "cache", None)
    if args.command == "print":
        sys.stdout.write(generate(args.seed))
        return 0
    a, b = (int(x) for x in args.seeds.split(":"))
    rules = read_allowlist(args.allow)
    counts = collections.Counter()
    by_rule = collections.Counter()
    failures = []
    mutations = collections.Counter()
    verdicts = collections.Counter()
    if args.save:
        os.makedirs(args.save, exist_ok=True)
    with concurrent.futures.ThreadPoolExecutor(max_workers=args.jobs) as pool:
        chunks = [range(start, min(start + core_compare.BATCH, b)) for start in range(a, b, core_compare.BATCH)]
        for seed, text, rows, found in itertools.chain.from_iterable(pool.map(lambda c: run_seeds(c, args, rules), chunks)):
            mutations[text.split("\n", 1)[0].split("mutation ")[-1]] += 1
            for name, category, _ in rows:
                counts[category] += 1
                if name == "main":
                    verdicts[category] += 1
            for case in found:
                if case["rule"] is not None:
                    by_rule[case["rule"]] += 1
                else:
                    failures.append(case)
                if args.save and (case["rule"] is None or args.minimise_all):
                    stem = os.path.join(args.save, f"{case['category']}-{seed}-{case['function']}")
                    with open(stem + ".wy", "w") as f:
                        f.write(text)
                    if "minimal" in case:
                        with open(stem + ".min.wy", "w") as f:
                            f.write(f"// {case['category']} {case['function']}: {case['minimal-detail']}\n" + case["minimal"] + "\n")
                    if "run" in case:
                        with open(stem + ".run.txt", "w") as f:
                            f.write(repr(case["run"]) + "\n" + repr(case["run-full"]) + "\n")
    total = sum(counts.values())
    inside = sum(v for k, v in counts.items() if not k.startswith("outside") and k != "not-checked")
    print(f"{b - a} programs (seeds {a}:{b}), {total} functions: {inside} inside the model ({100.0 * inside / max(total, 1):.1f}%)")
    for category in ("agree-accept", "agree-refuse", "compiler-accepts-model-refuses", "compiler-refuses-model-accepts", "emit-error", "not-checked"):
        print(f"  {category}: {counts[category]}")
    for category, n in sorted(((k, v) for k, v in counts.items() if k.startswith("outside")), key=lambda kv: -kv[1]):
        print(f"  {category}: {n}")
    if not args.quiet:
        print("  main by category: " + ", ".join(f"{k} {v}" for k, v in verdicts.most_common()))
        print("  mutations: " + ", ".join(f"{k} {v}" for k, v in mutations.most_common()))
    for i, n in sorted(by_rule.items()):
        print(f"  allowed ({shown_rule(rules[i])}): {n}")
    for case in failures:
        print(f"FAIL: seed {case['seed']} {case['function']} {case['category']}: {case['detail']}")
    # A seed's entry whose disagreement no longer happens is stale: the hole was fixed, or the
    # generator changed; take the entry out.
    stale = [i for i, (_, pattern, _) in enumerate(rules) if isinstance(pattern, tuple) and a <= pattern[0] < b and i not in by_rule]
    for i in stale:
        print(f"FAIL: {shown_rule(rules[i])}: listed in the allowlist, not found")
    return 1 if failures or stale else 0


if __name__ == "__main__":
    sys.exit(main())
