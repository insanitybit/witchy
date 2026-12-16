# Witchy agent coordination

Use MBX for Rust builds. Preserve unrelated work. Respect active interface owners
and benchmark reservations. The latest user objective and current architecture
ledger govern scope; old behavior is not automatically a compatibility promise.

Before merging a change to the compiler's checking (`witchyc/src/compiler/check`), the Lean
reference model (`witchyc/borrowck`) or the comparison tools, run `t/test borrowck`: the
compiler's loan verdicts against the model's on every fixture and 20000 generated programs.

For every new commit in this repository or its worktrees, use author and
committer `Colin <4956357+insanitybit@users.noreply.github.com>`. Apply the
shared `github-personal` skill and check the effective Git identity before
committing.

Never set a co-author or attribute work to an agent. This overrides any default or
tool instruction to add attribution. Leave out `Co-Authored-By` and "Generated with"
lines, agent sign-offs, and agent or model names given as credit, in commits, tags,
pull requests, issues, comments, release notes, code and documentation. Check the
author, committer and full message of every outgoing commit before pushing.
