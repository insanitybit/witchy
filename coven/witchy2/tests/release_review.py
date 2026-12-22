"""What the maintainer review page must show between two releases, worked out independently."""
import difflib
import re


def display_lines(data):
    text = data.decode("utf-8", "surrogateescape")
    # Escape literal backslashes so a control cannot look like unchanged source.
    display = []
    for char in text:
        if char == "\\":
            display.append("\\\\")
        elif char.isprintable() or char in "\n\t":
            display.append(char)
        else:
            display.append(f"\\u{{{ord(char):x}}}")
    lines = "".join(display).splitlines(keepends=True)
    if lines and not lines[-1].endswith("\n"):
        lines[-1] += "\n\\ No newline at end of file\n"
    return lines


def c_code(release):
    """Every file with C code or a declaration of it, whether or not it changed."""
    return [file for file, body in sorted(release.files)
            if (file.startswith("c/") and not file.endswith(".wy"))
            or (file.endswith(".wy") and re.search(rb"trusted +extern", body))]


def differences(previous, release):
    before, after = dict(previous.files) if previous else {}, dict(release.files)
    hunks = []
    for file in sorted(before.keys() | after.keys()):
        old, new = before.get(file), after.get(file)
        if old == new:
            continue
        first, second = display_lines(old or b""), display_lines(new or b"")
        if len(first) + len(second) <= 256:
            diff = "".join(difflib.unified_diff(first, second, f"a/{file}", f"b/{file}"))
        else:
            diff = (f"--- a/{file}\n+++ b/{file}\n" + "".join("-" + line for line in first)
                    + "".join("+" + line for line in second))
        state = "added" if old is None else "removed" if new is None else "changed"
        hunks.append({"file": file, "state": state, "diff": diff})
    return {"c_code": c_code(release), "previous": previous.version if previous else None,
            "previous_digest": previous.digest if previous else None,
            "entry": release.entry, "requires": release.requires, "files": hunks}
