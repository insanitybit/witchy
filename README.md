# Witchy

Witchy is designed to be a *secure*, fast, productive programming language.

#### Project State and AI Usage Disclosure

Let's be real. Witchy is AI generated. It is rapidly developed by agents in my free time. It is not a production ready language. It is my fun time project to prove that a programming language can achieve the results that I think some language should strive for. I'm working to stabilize the language and to write the documentation by hand, and to write code using Witchy by hand, but I will likely never put meaningful effort into hand writing the underlying tooling myself.

## Secure

"Secure" doesn't just mean memory safety or formal proofs, although it does mean *at least* those things. Witchy intends to be a secure language in the sense that it takes a much more severe threat model into account than most other languages. It assumes memory safety and proofs will fail and it assumes that dependencies are malicious.

Witchy's core security primitive is its capabilities model. The following program demonstrates how this works - the `main.grants.toml` declares at build time what grants the program will require, and those are provided to the program as arguments. These capabilities constrain the program.

`main.wy`
```python
import fs
import string
import third_party

fn main(input: File<Read>, allocator: Allocator) -> Result<(), U64>:
    let Ok(text) = input.read_text(&allocator) else Err(_):
        return Err(1)
    third_party.handle_text(&text)
    text.close()
    return Ok(())
```

`main.grants.toml`
```toml
[launch]
version = 1

[flags]
source = { type = "path" }

[files]
input = { from = "arg", name = "source" }
```

Even if `third_party` is a malicious dependency it has no access to networking, the file system, or even allocation. It can read the text you handed it. That's about it.

In fact, on Linux, Witchy programs will *automatically* sandbox themselves with `Landlock` and seccomp so that even if there were some sort of memory safety issue the program would remain constrained.

When you develop a witchy binary you decide what amount of trust to delegate to a third party package. You know what that package is capable of. When someone runs your witchy binary they trust the binary developer, not every random dependency that was pulled in.

The security premise of Witchy extends radically beyond this - the release management, proof system, review and package trust system, and future work are all designed with security in mind.

## Fast

Witchy's performance is intended to compete with or exceed Rust. It does not today. It probably won't for a long time, that's just the reality of competing with a language backed by LLVM that's had a decade of development. But the memory model of Witchy is similar to Rust and Witchy has optimizations that are not easily available to Rust code. I think there's a very real possibility that Witchy will eventually be the faster language. In practice, expect to be faster than Go but slower than Rust.

Witchy has a few optimizations that other languages don't typically have. 

#### Proofs
The first is integration of Lean, which we see a lot of these days with vibed languages.

```python
fn count_zeros(values: &[U64]) -> U64:
    ensures result <= values.len()
    proof:
        auto
    let mut count: U64 = 0
    for i in 0..values.len():
        invariant count <= i && i <= values.len()
        if values[i] == 0:
            count += 1
    return count

fn main(out: Console<Write>):
    let values: [U64; 5] = [3, 0, 7, 0, 9]
    out.print_int(count_zeros(&values))
```

What's interesting here is that the proof is actually useful to the optimizer. We know that `count` can never be greater than the number of elements we've visited, so we know that incrementing it can never overflow. Witchy can just skip the overflow check entirely.

Without the proof — ARM64
```
adds    x1, x1, x3
b.hs    overflow_trap
```
With the proof — ARM64
```
add     x1, x1, w3, uxtb
```

#### Brands
```python
nopanic fn lookup<G: Brand>(d: &Distances<G>, n: Node<G>) -> U64:
    return d.get(n)
```

`G` tells us that `n` and `d` came from the same opening of the graph. The graph library guarantees that every node issued under that brand is a valid index into the distances table.

So we can skip the bounds check. The brand itself doesn't exist at runtime.

There are a number of other interesting features that make optimizations possible, like static effects, `nopanic`, etc.

## Productive

Witchy has a daemonized compiler. The goal is to compile extremely fast. I'm hesitant to say "N times faster than Y language" but the results are promising. It's *intended* to be orders of magnitude faster than languages that already compile quickly, like Go, especially for builds that aren't fully optimized.

Witchy also builds in testing harnesses that know when to run tests and when not to. If a changed line of code isn't covered by a given test, that test won't run.

Witchy also builds more into its standard library than Rust does. While it does not impose requirements to use those modules, the goal is to have solid out of the box options.

While early benchmarks are promising and do demonstrate the "orders of magnitude" wins, it's just too early to put real numbers anywhere or make concrete claims. I've seen exponential and quadratic compile time regressions in witchy's compiler that are hard to catch without larger and more varied projects. At the same time, witchy's compiler hasn't been directly optimized so there's tons of room left on the table.

## Editor support

[Use Witchy in Zed](editors/zed/README.md) for code completion and GitHub Copilot inline suggestions.
