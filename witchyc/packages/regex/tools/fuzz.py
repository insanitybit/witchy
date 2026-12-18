# Random patterns and texts for fuzz/main.wy, in the form that tools/suite.py describes.
# python3 tools/fuzz.py SEED COUNT > cases
import random, sys
rnd = random.Random(int(sys.argv[1]))
words = ["foo", "bar", "Sam", "Samwise", "ab", "abc", "#", "x=", "é", "ш", "日本", "key", "K", "sS"]
atoms = list("aabbcxyz01 ._-#=\"'") + ["é", "ш", "日", "K", "ſ"]
sets = [r"\w", r"\d", r"\s", r"\W", r"\D", r"\S", ".", "[a-c]", "[^a]", "[^\"]", "[a-zA-Z0-9]", "[а-я]", r"[\w-]", r"\pL", r"\p{Lu}", "[[:alpha:]]", "(?s:.)", "[ab#]", r"[^\s]", "(?-u:\\w)", "(?-u:[a-f])"]
looks = ["^", "$", r"\b", r"\B", "(?m:^)", "(?m:$)", r"\A", r"\z", r"(?-u:\b)", r"\b{start}", r"\b{end}", r"\b{start-half}", r"\b{end-half}", "(?Rm:^)", "(?Rm:$)"]
def quote(c): return "\\" + c if c in "._-#=\"'^$[](){}|*+?" and not c.isalnum() and c != "_" else c
def node(d):
    r = rnd.random()
    if d == 0 or r < .30: return quote(rnd.choice(atoms))
    if r < .42: return "".join(map(quote, rnd.choice(words)))
    if r < .54: return rnd.choice(sets)
    if r < .56:
        a, b = rnd.choice(ranges)
        return rnd.choice([scalar(), f"[{chr(a)}-{chr(b)}]", f"[^{scalar()}{scalar()}]", r"\p{Greek}", r"\p{Han}", r"\p{L}", r"\p{Lu}"])
    if r < .62: return rnd.choice(looks)
    if r < .76: return "".join(node(d - 1) for _ in range(rnd.randint(2, 4)))
    if r < .86: return "(?:" + "|".join(node(d - 1) for _ in range(rnd.randint(2, 6))) + ")"
    if r < .92: return "(" + node(d - 1) + ")"
    if r < .94: return "(?i:" + node(d - 1) + ")"
    q = rnd.choice(["*", "+", "?", "*?", "+?", "??", "{2}", "{1,3}", "{2,}", "{0,20}", "{3,5}?"])
    return "(?:" + node(d - 1) + ")" + q
# Scalars of every length, near each other and far apart, assigned in Unicode 16 and 17 alike.
ranges = [(0xc0, 0x17f), (0x391, 0x3c9), (0x430, 0x44f), (0x5d0, 0x5ea), (0x905, 0x939), (0xe01, 0xe30), (0x10d0, 0x10fa),
    (0x1100, 0x1112), (0x1e00, 0x1eff), (0x2010, 0x2027), (0x20a0, 0x20bf), (0x3041, 0x3096), (0x4e00, 0x9f00), (0xac00, 0xd7a3), (0xff21, 0xff5a),
    (0x10400, 0x1044f), (0x1d400, 0x1d454), (0x1f600, 0x1f64f), (0x20000, 0x2a6d0)]
def scalar():
    a, b = rnd.choice(ranges)
    return chr(rnd.randint(a, min(b, a + 200)))
def text():
    n = rnd.choice([0, 1, 3, 8, 20, 60, 200, 600])
    kind = rnd.random(); out = ""
    while len(out) < n:
        if kind < .25: out += rnd.choice("ab")
        elif kind < .5: out += rnd.choice(words) + rnd.choice(["", " ", "\n", "\r\n"])
        elif kind < .65: out += rnd.choice([scalar(), scalar(), scalar() * 3, "a", " ", "7"])
        elif kind < .8: out += rnd.choice(atoms) * rnd.choice([1, 1, 2, 90])
        else: out += rnd.choice(atoms + words + [" ", "\n", "\r"])
    b = out.encode()
    return b
for i in range(int(sys.argv[2])):
    plain = rnd.random() < .15
    p = "".join(node(rnd.randint(1, 4)) for _ in range(rnd.randint(1, 3)))
    utf8 = rnd.random() < .6
    t = text()
    if plain:
        # Only literals, alike and some within others, in a text full of them.
        some = [rnd.choice(["\0", "\0\0", "a", "ab", "abc", "b", "Sherlock Holmes", "Sherlock", "lock", "ш", "шa", "日本", "x1", "x", scalar()]) for _ in range(8)]
        words_ = ["".join(rnd.choice(some) for _ in range(rnd.randint(1, 3))) for _ in range(rnd.randint(1, 5))]
        p = "|".join(words_)
        t = "".join(rnd.choice(words_ + some + [" ", "q", "."]) * rnd.choice([1, 1, 1, 5]) for _ in range(rnd.randint(0, 40))).encode()
    if not utf8 and rnd.random() < .5:
        t = bytearray(t)
        for _ in range(rnd.randint(1, 4)): t.insert(rnd.randint(0, len(t)), rnd.choice([0xff, 0x80, 0xc3, 0xe2, 0xf0]))
    print(f"f{i}", (rnd.random() < .15) + 2 + 4 * utf8 + 16, 10, 0, len(t), 1 << 62, 1, "x" + p.encode().hex(), "x" + bytes(t).hex(), "=")
