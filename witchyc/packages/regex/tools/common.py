# How often each ASCII byte is met, in ten-thousandths and at least 2, for `common` in prefilter.wy.
# python3 tools/common.py DIRECTORY...
# Every kind of file counts the same, however much there is of it. The table in use was made from
# the Go 1.27 distribution (its source, documents and other texts) and the manual pages of macOS.
import collections, os, sys
kinds = collections.defaultdict(collections.Counter)
for root in sys.argv[1:]:
    for where, _, files in os.walk(root):
        for name in files:
            kind = os.path.splitext(name)[1][:5]
            if kind in (".go", ".c", ".h", ".s", ".md", ".html", ".txt", ".json", ".1", ".3", ".5", ".8"):
                try: kinds[".man" if kind[1:].isdigit() else kind].update(open(os.path.join(where, name), "rb").read(200000))
                except OSError: pass
share = [0.0] * 128
for counts in kinds.values():
    total = sum(counts.values())
    for b in range(128): share[b] += counts[b] / total / len(kinds)
print("".join(f"{min(999, max(2, round(s * 10000))):03}" for s in share), file=sys.stdout)
print({k: sum(v.values()) for k, v in kinds.items()}, file=sys.stderr)
