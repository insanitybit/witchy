# Turns the TOML tests of Rust's regex crate into lines tests/suite.wy reads.
# python3 tools/suite.py RUST_REGEX_DIRECTORY > tests/suite.txt      (Python 3.11 or later)
#
# A line is one test: fields between spaces, texts in hexadecimal after an `x`.
#   name flags terminator from to limit patterns... haystack expected
# Flags: 1 any case, 2 Unicode, 4 UTF-8, 8 anchored, 16 compiles, 32 earliest, 64 overlapping,
# 128 all matches. Expected: matches as `pattern:start-end,start-end,-;`.
import sys, tomllib, re, os

root = sys.argv[1]
names = """anchored bytes crazy crlf earliest empty expensive flags iter leftmost-all line-terminator misc
multiline no-unicode overlapping regression set substring unicode utf8 word-boundary word-boundary-special
fowler/basic fowler/nullsubexpr fowler/repetition""".split()

def unescape(text):
    out = b""; i = 0
    simple = {"n": b"\n", "r": b"\r", "t": b"\t", "0": b"\0", "\\": b"\\", "'": b"'", '"': b'"'}
    while i < len(text):
        c = text[i]
        if c != "\\" or i + 1 == len(text):
            out += c.encode(); i += 1
        elif text[i + 1] == "x":
            out += bytes([int(text[i + 2:i + 4], 16)]); i += 4
        elif text[i + 1] in simple:
            out += simple[text[i + 1]]; i += 2
        else:
            raise ValueError(text)
    return out

def spans(groups):
    return ",".join("-" if not s else f"{s[0]}-{s[1]}" for s in groups)

def expected(match):
    if isinstance(match, dict):
        return f"{match['id']}:" + spans(match["spans"] if "spans" in match else [match["span"]])
    if match and isinstance(match[0], int):
        return "0:" + spans([match])
    return "0:" + spans(match)

for name in names:
    with open(os.path.join(root, "testdata", name + ".toml"), "rb") as f:
        for t in tomllib.load(f)["test"]:
            patterns = t["regex"] if isinstance(t["regex"], list) else [t["regex"]]
            hay = unescape(t["haystack"]) if t.get("unescape") else t["haystack"].encode()
            end = unescape(t.get("line-terminator", "\\n"))
            a, b = t.get("bounds", (0, len(hay))) if not isinstance(t.get("bounds"), dict) else (t["bounds"]["start"], t["bounds"]["end"])
            flags = (t.get("case-insensitive", False) + 2 * t.get("unicode", True) + 4 * t.get("utf8", True)
                + 8 * t.get("anchored", False) + 16 * t.get("compiles", True) + 32 * (t.get("search-kind") == "earliest")
                + 64 * (t.get("search-kind") == "overlapping") + 128 * (t.get("match-kind") == "all"))
            row = [name + "/" + t["name"].replace(" ", "_"), flags, end[0], a, b, t.get("match-limit", 1 << 62), len(patterns)]
            row += ["x" + p.encode().hex() for p in patterns] + ["x" + hay.hex(), "=" + ";".join(map(expected, t["matches"]))]
            print(*row)
