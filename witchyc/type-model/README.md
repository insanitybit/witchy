# Offline projection comparison

Run `witchyc/type-model/compare` from the checkout. It uses the pinned Lean
toolchain and a focused MBX Rust test. Neither executable runs in a normal
Witchy build. The Rust test reflects checked declarations and also checks
the bodies. Both programs independently describe the same small examples.

Each `projection-v1` line belongs to one example. A premise gives the receiver,
trait, one input, item and output. A path line omits the input for a trait
of arity zero. A parameter `pS.I` denotes slot I of scope S. Each example
renumbers its one function to scope zero. The result and key lines name the
resolved output. Other lines give refusal categories. This restricted format
admits only the test's simple identifiers and scalar and parameter atoms.
It is not a general certificate format.

`resolve_sound` proves membership and uniqueness for successful lookup.
`walk_sound` proves that a successful walk follows a path of supplied
equations. `distinctScopes` distinguishes parameters of different scopes.
The definitions assume the environment and omit source elaboration, impl
selection, lifetimes, ownership, effects and code generation.

The `alias`, `default` and `where` examples cover formation, filling an
omitted input and passing a requirement through two generic functions.
The last example compares the final decision for a unary nominal type
`Event<T>`. The Rust side checks the error category for the refused call.
It does not export the intermediate substitutions.

`form_iff` and `call_iff` characterize success given explicit facts.
`Term.bind_id` and `Term.bind_comp` cover simultaneous substitution under
unary nominal and shared reference constructors. References in this
fragment carry no lifetime evidence. `complete_sound` covers fixed
terms and references to earlier slots in a list of defaults.

`Size.lean` defines checked evaluation with natural numbers and explicit
width checks. `eval_sound` gives a derivation for every successful
evaluation under a fixed assignment. The proof leaves the compiler's
affine normalization and range analysis open.

`Dispatch.lean` checks a priority rule over a table of supplied matches.
`select_sound` derives a choice and `unique` shows it is the only one
for a valid table. The table assumes the structural predicates and exact
keys. [StructuralCases](StructuralCases.lean) discharges the matching
and disjointness obligations for normalized nominal input trees.
Each eligible body must still meet its interface.

`CaseSlot.lean` models copy and move permissions for structural
specialization. `check_sound` proves by induction on the storage
pattern that every admitted, well-formed argument satisfies all the
captured slots. This includes inline pairs, marker arguments, data
formation premises and immovable arguments. `selected_body` transports
a supplied body predicate through coherent selection. The proof
requires that each possible body satisfies the predicate. The
`case-v1` comparison reads the compiler's reached definition and
concrete argument for 512 direct and forwarded examples. It mutates
priority, substitution and each of the two refusal reasons. Deriving
storage shapes from declarations and proving the bodies' contracts
remain outside this comparison.

`Inference.lean` describes one slot after collecting equalities. Integer
hints request fallback only. Literal admissibility and representation
checks follow slot selection. The lemmas `read_neutral`, `solved_iff` and
`order_independent` cover inserting nondetermining reads, agreement of
determining hints and permutation invariance for a solution. Constraint
collection from Witchy control flow remains outside these proofs.

`Slot.Network` evaluates each connected component of a supplied list
of slot equalities. It visits at most one round per edge and considers
all connected demands before defaulting. `connected` proves the search
stays within the component. `origin` gives either a path to a declared
demand or the U64 fallback. `sound` and `along` check every accepted
edge, determining use and literal range and propagate agreement along
paths. The proof makes no completeness claim for generating the edges.

`infer-v1` compares 1,024 programs. Bits 0–1 and 2–3 select each
branch's demand from none, U8, U16 and U64. Bits 4 and 5 choose 42 or
256 as the input. Bit 6 connects the inputs by passing them to the same
type parameter. Bits 7–8 choose a pair of fields, generic return fields,
arrays or two identity calls. Bit 9 swaps the branches. Rust reports
the checked types of both initial bindings or a refusal. Lean computes
from the supplied structure and the two literals. The tool checks
widths of accepted programs and agrees on refusal, without equating
proof of that relation with proof of the compiler's collection pass.

`Boxing.lean` gives the equation for `memory.try_box` with an unsigned
literal. The input, the unboxed value and the returned input on failure
all have type `T`. The success owner has type `Box<T>`. A complete result
demand must match both arms. `infer_iff` proves that the selected width
fits the literal, respects every demand and uses U64 in their absence.
`unique` and `permute` establish uniqueness and order independence.
The model assumes name resolution, a valid allocator argument, a
storable scalar and correct extraction of each demand from the source.

`box-v1` compares 2,048 programs. Successive pairs of bits from the
low end select a width or no annotation for the input, success use,
failure use and call result. Bit 8 selects 42 or 256 and bit 9 reverses
the arms. Bit 10 places a success demand on the unboxed value or its
owner and varies whether an unannotated result passes through a local.
Rust reports the checked operand, success and failure types, or a refusal.
Allocation, disposal, element lifetimes and runtime behavior are separate
obligations. See [the box fixtures](../tests/fixtures/inference).

`Effects.lean` models one effect at a time over a list of dependencies.
`join_possible` and `substitution` relate summary operations to Boolean
evaluation. `filter_sound` requires the caller to establish the absence
of each filtered effect. The model assumes resolved dependencies and
leaves primitive classification, fixed point construction, elaboration,
cleanup and lowering open.

`Permissions.lean` checks a borrowed view against the permissions of
the selected method. It proves that a conforming implementation trace
fits an accepted caller, including through a forwarding helper. The
proof assumes that the implementation honors its declaration. The
`permission-v1` comparison varies the method and caller promises in
bits 0–2 and 3–5 (noalloc, noblock, noreentry). Bits 6–7 select a direct
call, a generic helper, a static extension or a shared method of a mixed
interface. Bit 8 allows the method to suspend. All callers enter a
`nosuspend` block. On acceptance the comparison also checks the four
reported guarantees of the selected caller.

`SizeModel.branch_sound` derives definedness in the selected arm from
definedness under each arm's guard. `infer_unique` proves uniqueness
for a successful inversion of one nonnegative affine length. General
elimination, collecting equations and interval refinement remain open.

`Matrix.lean` proves that dimension equality preserves the leaf,
permission and origin of nested array views under a satisfying
substitution. It assumes the supplied equality test is sound. For
appending columns it proves the inferred row count and two widths
are the unique solution, and every result index maps to an in-bounds
input. The `matrix-v1` comparison checks 384 tuples of input sizes
and modes. Modes 0–5 omit the result, supply it, constrain it later,
reverse the operands, change the result width or change its height.
Mutations exchange widths with the same sum and accept different
row counts. The proof leaves general elimination and code emission open.

`Lending.lean` models a finite lifetime for a local iterator and two
implementation domains. `check_iff` and `use_at` characterize universal
coverage for legal steps. `no_escape` excludes a later name from a
checked outer assignment. The model does not derive these domains
from impl headers or cover reference validity after lowering.

`Opaque.lean` checks that at a given declaration and argument list,
each producer gives the same representation and all required witnesses.
`sound`, `agree` and `distinct` prove those properties of publication.
`OpaqueResult.Method` distinguishes the public trait, method, receiver
and argument lists from the body supplying an equation. `selected`
checks the default even in the presence of an override. `obligations`
and `preserves` cover publication, capabilities, cleanup, permitted
sources and writes. `identity` recovers the public head. The 216
`opaque-v1` rows compare rejection or the selected body, hidden
representation and public type argument for two source parameters.
Resolved types, witnesses and loan origins are inputs. Establishing
that the source produces those facts, that callees respect contracts
and that the compiler preserves them through lowering remains open.

`Family.lean` separates receiver and trait inputs from the binders of
a selected family. Each application checks one ordered list of elements,
lengths and Boolean arguments. `sound`, `complete`, `unique` and
`selected` relate evaluation to inductive rules for parameters, arrays,
boxes and packets. `total` shows that a kind-correct expression in this
fragment produces a result for any inputs with the declared kinds.
`separate_lengths` distinguishes two lengths. The offline comparison
reads the compiler layout for inline and boxed policies at 16 and 64.
It also tries all 27 triples of a flag, a type and a length. A success
requires the exact field arguments of the resulting packet. The model
assumes the supplied lookup and excludes machine layout, element
validity, loan checking, destruction and trait implementation correctness.

## Calls through borrowed interfaces

`View.lean` checks a trait identity, positional inputs, ordered output
bindings and method slot in a supplied
witness, a live loan with matching generation, owner and access, and
absence of hidden authority. It tests the requested method's suspension
permission independently of the remaining entries. The theorem
`authorized` gives the necessary premises of a successful call and the
identity of its returned loan. The theorem `stale` excludes a retired
slot. The theorem `mismatch` excludes a change of inputs or output
equations.

For a method with one argument and one associated result, `resolve`
requires the interface declarations and a body for the specific
receiver and slot. It checks that body against the declared shapes
and suspension permission. In this fragment methods can add natural
numbers, wrap or unwrap nominal values and pause with immediate
resumption. The theorem `resolves` identifies the checked entry and
loan. The theorem `accepted_runs` shows execution returns the requested
shape and rules out pauses in a quiet call. The offline `view-v1`
comparison varies input and output identities, suspension, the caller's
permission and an incorrect method body across 128 programs.

The catalog, resolved identities and heap are inputs. Arithmetic here
has no machine overflow. Witness construction, general method contracts,
general heap changes, result loans and correctness of the compiler's
dispatch remain open.

### Retaining a call across cancellation

[Suspension](Suspension.lean) uses the same catalog and the permission
check of [Permissions](Permissions.lean). A pause saves the remaining
code and argument. Every resume checks the original view against a
supplied heap before using it. A stale receiver ends the modeled call
without using the recycled slot. The task has one cleanup obligation.
While waiting it has no cleanup receipt. On return or revocation its
one receipt is the last event.

`append` relates a prefix followed by more input to the combined run.
`result` and `complete` relate ordinary execution and its pause count to
`View.execute`. A cancellation reply may change the continuation. It
must preserve the result shape and the slot's permission to pause.
`cooperative` proves that selecting an authorized implementation and
running any finite schedule of ordinary resumes and such cancellation
requests preserves the safety conditions. Input after a terminal state
ends the modeled schedule. Stepping a finished Witchy task traps.

[SuspensionGrid](SuspensionGrid.lean) checks the single and repeated
wait examples, including an outstanding fourth token, replacement of
the receiver, a quiet caller and two inadmissible reply handlers.
Its optional `--run` entry takes a transcript with the two lines

```
suspension-v1 suspend 1 1110 1 1014 42
suspension-v1 retry 1 1112 1 4 1116
```

Each line lists the numbers printed by the corresponding
[dynamic fixture](../tests/fixtures/dynamic). The comparison observes
tokens, results and cleanup counts in those programs. It assumes their
encoding, local state changes and report I/O. The model handles plain
waits with a final report. It does not prove scheduler progress, the
argument's storage lifetime, revocation behavior of the runtime,
general destructors or the lowering of either target.

## Associated constants

`Associated.lean` models a U64 or Bool item indexed by scope,
receiver, trait, inputs and item. A pending selection may read equality
evidence. Only a selected implementation may take a fallback.
`read_iff` specifies successful lookup. `symbolic`, `override` and
`stable` prove the default remains symbolic, an override determines
the read and previously established equality survives a successful
selection. `local_change` proves isolation of distinct keys.
`transfer` proves interval weakening at a fixed key, and
`foreign_input` excludes transport to another input. The comparison
runs 32 variants across the two inputs, two endpoints and order of
bounds. The `dimension-v1` comparison adds 128 calls using two
arrays. It varies the receiver, inputs, bound order, interval endpoints
and second element type. Theorem `pair_identity` ties both lengths to
the selected key. Theorem `pair_sound` shows they have a common value
inside the required interval for every valuation satisfying the supplied
range. The valuation of size keys is supplied. Resolving
dependencies between items, translating layouts and proving that
concrete branches preserve the typed program remain open.

The `clause-v1` comparison reads the projection of the result promised
in the checked contract and the substitution of the selected method
in the body. It prints both keys and their equality. Seeds 0 through
1023 enumerate two receivers, two traits, a scoped parameter or a
fixed Bool input and two items independently on each side. There are
two scalar kinds and two orders of the bounds. Theorem `clause_exact`
characterizes equality for every valuation of independent keys with the
given kind. Theorem `clause_selected` transfers a resolved read to the
matching clause, with its kind and agreement premise. Distinct keys
may have equal values in a particular instantiation. These tests
compare slot resolution before the proof walk. No new contract proof
or translation theorem follows from the comparison.

`Rows.lean` models shapes as label lookups. The single-label split
theorem characterizes success and proves that the remainder is unique.
Extending at a fresh label preserves all prior lookups. The examples
exercise a list of demands and repeated-label rejection. The layout
model computes a tag table by matching names and payload identities.
For two successful widenings, `compose` proves that both tag lookups
succeed and the eventual arm has the original name and payload type.
This does not establish the Rust encoding of tags or field offsets,
the movement of values, or the execution of destructors.

`Refinement.lean` distinguishes copying, reading the base scalar,
proving a new predicate and refusal. A unique reference preserves the
type, including its name. For a valid store, replacing a location
through any alias preserves validity exactly when the predicate holds
on the new value. A fixed bound on an index survives shortening the
collection, while the current length check can fail.

The 288 `refine-v1` cases vary the scalar base, both names and the
operation. Rust reads the elaborated return, assignment or mutable
call. A conversion must use the destination constructor and retain a
contract site. The comparison stops before the program proof check.
It assumes that references have been resolved and predicate evidence
is valid. Source predicates, alias analysis and the proof pipeline
remain separate obligations.

The first ten rows of the Rust transcript form a complete
`projection-v1` example. `Evidence.lean` reads this block and checks
the supplied equations against the independently declared environments.
It recomputes both paths and the three rejection judgments. The theorem
`Evidence.checked` relates a successful path check to `Witchy.Path`.
Duplicate, missing, reordered or unknown rows in the block fail. The
remaining alias, default, predicate and family examples are checked by
comparing the entire transcript with the independent output. The reader
handles only these fixed examples. The parser, Rust reflection and source
elaboration are outside the proof.

The separate `grid-v1` comparison uses seeds 0 through 39. Divide
the seed by five to get the two scalar output bits and the declaration
order bit. The remainder selects the first or second qualification,
an unqualified lookup, a missing input, or conflicting equations for
one input. Conflict forces opposite outputs. This intentionally repeats
some conflict cases. A successful Rust query reports the output type
from the elaborated signature and checks the body. A refusal must
match its category. Lean builds the same environment independently.
The comparison checks these decisions only. The source generators
and their correspondence are outside the proof.

The family comparison includes explicit, overridden and omitted
equations. `Family.default_origin` distinguishes applying a selected
override from applying a default. An unknown selection has no result.
The premise that an implementation was selected still needs evidence.

`Family.origin_iff` relates a shared result to its supplied origin
and the family derivation. `Family.no_exchange` rules out a different
origin for the same representation. These statements assume a
correctly scoped input. The lifetime reader, aliasing, subtyping,
outlives checking and field lowering need separate justification.

`Family.Borrowed` treats the family lifetime as index zero. It
checks the copied element, optional length, permission and binder
of the default and of the selected equation. `select_iff` states the
conditions for selection. `unique_requires_move` excludes a unique
result with a copy guarantee. `application_total` establishes a
unique result for every well-kinded argument list, preserving the
origin and permission. `matching_storage` selects storage by region.
`static_payload` and `local_sources` show that static inner positions
add no local loan at a call satisfying the static requirements.

`window-v1` compares 384 cases with the checked Rust family
application and the generic signature's loan sets. Cases vary
the default, explicit override, method, argument order, scalar,
length and returned operand. The reader distinguishes storage,
inner positions and static requirements. Five mutations test
each of those three sets, permission and length. The comparison
uses supplied type and loan evidence. The proof does not validate
its extraction or the behavior of the compiled method.

`NestedOrigin.lean` interprets a region as the times it is live.
An application has one outer step and an ordered list of element
regions. The executable check admits a shorter step and requires
each inner region to support both reads and writes. The theorems
cover reachability, preservation at each position, composition,
substitution at a call and expansion of a late element. A field
trace can select a position, preserve it through rigid forwarding
or check every candidate when the source is unknown. A static
read relies on an explicit premise that the supplied contents
account for every local loan. The model also gives a counterexample
to comparing the unordered set of regions.

`nested-v1` compares 512 typed-family programs, including direct
returns, an identity call, a producer and a projected record field.
The Rust test reads the resolved trait, associated item, element,
ordered names and actual input loan sets. Six corruptions change
the order, trait, element, outer storage, inner sources or an escape
verdict. Source translation, field tracking, reading through a place
and the code generated for a particular implementation remain trusted.

`Bytes.lean` models one word as eight base-256 digits. It checks
the bound for a packed list, the value of any indexed digit, the
repeated-byte multiplier and the relation between word and byte
indices. The layout of records, frames, Wasm instructions and native
code remains outside this argument.

## Scope and method evidence

`Scope.lean` separates an executable kind check from the rules for
variables, constructors, application and universal lifetime binding.
Renaming and simultaneous substitution preserve those rules.
`no_escape` rejects references to missing variables at any depth.
In the family example an inserted borrow passes under two binders
and still refers to the outer lifetime. The signature is supplied.
A well-kinded premise can still be false.

`Coherence.lean` checks pairwise disjointness of implementation
heads over an erased receiver, one type and one typed constant.
Each wildcard is independent. The selection proof returns the
unique matching implementation, including its output and body id.
For a method promising to add one, `checked` requires an actual
body at that id. It computes coefficients for a language of
natural numbers, literals and addition. `fulfills` proves the
contract for all inputs after successful checking. A missing body
or a body that doubles its argument fails this check.

The `implementation-v1` comparison runs 64 combinations of two
declaration orders, receiver types, type inputs and constant inputs.
Both receivers meet the blanket prerequisite. Rust reports the method
body reached in the concrete plan or the kind of refusal. Lean uses
the erased head model to predict selection. The comparison does not
check the contents of that Rust body. Scope and the method contract
example still run in Lean alone. The contract example excludes machine overflow,
borrowed results, recursion, effects and external calls. The
coherence proof assumes erasure has already taken place.

## Relational size evidence

`Linear.lean` checks a postfix derivation from supplied integer
inequalities. The offline test invokes the compiler's elimination
routine on 200 cases. Each `linear-v1` line begins with the three
inputs a, b and t in the grid's fixed order. The checker independently
rebuilds the facts a(x − y) ≤ b and y ≤ z, and the goal x − z ≤ t.

* `fi` reads fact i. Fact zero is the denial of the goal.
* `am,n` combines two inequalities using nonnegative multipliers.
* `dd:q` divides by the positive integer d. q lists the integer
  coefficients after exact division. Round the upper bound down.
* `counter x y z` gives a concrete U64 assignment satisfying both
  facts and violating the goal.

`check_sound` and `counter_valid` justify the two verdicts for supplied
inputs. The checker rejects missing or extra rows, changed inputs,
invalid arithmetic and malformed proofs. The test checks one family
of queries. It leaves parsing, the translation of source assumptions,
the completeness of the decision procedure and cost accounting open.
Trace collection is compiled only in Rust tests.

## Scoped scalar arguments

`Scalar.lean` defines affine evaluation and substitution over lists of
weighted slots. Each slot has a definition and an index. Substitution
agrees with updating the chosen definition in the assignment. Other
definitions retain their values. The closure rule checks both the U64
domain and the supplied interval. A tagged Boolean cannot be the same
closed argument as a number.

`compare` matches 64 `scalar-v1` lines. Inputs x and y both occupy slot
zero of different definitions in 2x + 3 − y. The grid includes boundary
values, successful results and refusals. It tests the final substitution
of supplied forms. The source checker remains responsible for the range
of every intermediate operation and the validity of each supplied bound.

## Selecting a guarded block

`Guards.lean` uses the checked arithmetic in `Size.lean`. It relates
a recursive instance schedule to a separate inductive execution
relation. The two agree on sequences, guarded blocks, returns and
explicitly supplied release sites. A return omits the suffix. A
fresh release label appears once on exit from its scope, even on
return. No theorem determines which resources the source owns or
which operation implements their release.

For `guard-v1`, the compiler parses a generic function that compares
2 × (N + 1) with M. The true arm returns a call to `first`. The
continuation calls `second`. The test reads the concrete instance
list. Six comparison operators, seven N values and six M values
give 252 rows. The values include both sides of the U64 limit for
the product and a failing addition. A changed selected callee,
missing row, extra row or other version fails the offline comparison.
This grid addresses call scheduling. The scope proof remains separate
from the Rust translation of loans and cleanup.

## Relations on argument tuples

`Scalar.transfer_all` gives the meaning of checking an entire list
of obligations after one substitution. Each side keeps its own
weighted occurrences of scoped slots. `Scalar.checkPair_iff`
characterizes the executable checker for two finite input ranges
with arbitrary values for the remaining slots. This procedure
enumerates assignments independently of compiler elimination.

The `pair-v1` comparison uses generic definitions with no callers.
Both inputs range from 0 through 5. A premise and a requirement
each use one of six comparisons. The five argument patterns pass
the pair, swap it, repeat the first input, apply the same increasing
affine function to both, or increment just the first. The Rust test
counts only a failed relation as an expected negative result. The
proof does not justify extracting constraints from a source program
or identifying which method supplied an obligation.

The `extent-v1` comparison reads the actual substitution of the selected
`width` call in 384 generic bodies. Both signatures bind a parameter
spelled `N`. The terms on the two sides have different owners. Write
`a * N + b` for the formal length and `c * M + d` for the caller's length.
The model searches natural linear maps from `M` to `N`. Every accepted
map must work from 0 through 10 and produce an argument at most 24.
The comparison checks the owner, coefficient and offset, or the refusal.
A changed offset must fail validation.

[Extent.lean](Extent.lean) proves exact acceptance and rejection for
one unknown in this fragment, under a positive formal coefficient
and a caller range containing 0 and 1. The view statement holds
the element, permission and origin fixed. It covers only changes
of length. Multiple unknowns, signed coefficients, arbitrary layout
limits, extraction and the Rust elimination algorithm remain outside
these statements.

## Partial receiver headers

[Headers.lean](Headers.lean) gives an independent membership judgment
for a two-dimensional nominal receiver. Slots are local to each header.
It proves that binding and filling are inverse on well-formed applications,
that the substitution is unique, and that an analytic overlap check is
equivalent to a common application over arbitrary natural dimensions.
It includes repeated and reordered slots, one fixed dimension and a
fully fixed receiver. The outer receiver is a value, a shared reference
or a mutable reference. The selection and overlap theorems require the
same receiver kind on both sides.

The driver checks 576 pairs of declarations and 648 calls through a
generic bound. The Rust transcript uses the selected method instance's
arguments in declaration order. Reversing the arguments, interchanging
reference kinds or changing an overlap verdict must fail validation. The model omits other receiver
shapes, trait arguments, arithmetic constraints and the Rust lowering.

## Formation premises

[Formation.lean](Formation.lean) imports [Scope](Scope.lean) and gives
a checked application with a result and a list of requirements. A
requirement remains mandatory even when its slot does not occur in
the result. The model uses exact premise membership after substitution.
It proves well-kindedness of both result and evidence, transfer under a
subsequent substitution, rejection on missing evidence and absence
of escaping variables. The transfer theorem is conditional on an
interpretation that satisfies the caller's supplied facts.

The offline driver varies the data form, receiver, trait head, type
argument and lifetime binder. Each application reverses the order of
the two type variables. The transcript compares 864 decisions. Its
negative controls alter an erased alias and a bound reference.
These programs have no concrete impls for the tested traits. Checking
the selection of concrete impls, building the environment, normalizing
projections, and establishing the issuer of each piece of evidence
remain separate obligations.

## Completing trailing arguments

[Defaults.lean](Defaults.lean) checks every default in a context made
of the required inputs and the preceding slots, including any receiver
and lifetime binders. Written arguments have the caller's context.
Each omitted argument is instantiated simultaneously with the completed
prefix. The rules prove that completion preserves the written prefix
and each argument's kind. Supplying the first omitted term explicitly
after substitution gives the same result. A forward reference still
fails when a caller supplies all the arguments.

The composition with [Formation.lean](Formation.lean) preserves every
premise through a later substitution satisfying the caller's facts.
No variable outside the caller's scope can occur in a completed argument,
the result or a required fact. These statements concern scoped terms.
Tracking a runtime loan along a projection and selecting a concrete
supertrait implementation require separate judgments.

[DefaultsGrid.lean](DefaultsGrid.lean) compares 600 ordered observations
with the arguments retained by Rust after lifting and checking. There are
504 record, sum and alias cases, 60 trait applications and 36 scalar
applications. Of those, 432 succeed and 168 fail. The negative controls
change a lifetime, a receiver, a slot, a forward reference, a captured
name and a scalar kind, and remove or duplicate a row. The transcript
checks these observations before layout erasure. The Rust parser and
the correspondence between source names and model indices remain trusted.

## Mixed defaults

[MixedDefaults.lean](MixedDefaults.lean) splits a declaration at the
boundary between type and scalar inputs. `split_eq` proves that
applying the two parts in succession gives the result of one complete
pass, including on failure. `write_through` allows a completed prefix
to be written out, preserving the remaining choices. `verify_iff` and
`one_key` characterize replay of the completed argument vector.

For a view, the omitted terms must be independent of the receiver.
`abbreviate_iff` checks the absence of the receiver slot and proves
that every receiver then yields exactly the supplied suffix.
`view_key` connects the check to successful filling. These theorems
assume a resolved declaration with well-defined slot identities.
They leave name resolution, alias expansion and the dispatch code
to separate checks.

[MixedGrid.lean](MixedGrid.lean) compares 960 input lists and 252
borrowed views with [Rust observations](../src/compiler/defaults_tests/mixed.rs).
The first group includes records, sums, aliases and traits with both
scalar kinds. It has 360 successes and 600 refusals. The second group
uses one owner and one method with a shared or exclusive receiver.
Its 40 successes include the full arguments, borrow permission,
arm and owner. The remaining 212 fail. Ten invalid argument vectors
and fourteen changed transcripts exercise the reader and replay checks.
This comparison observes the checked representation before erasure.
Execution and the lifetime of a returned borrow need separate tests.

## Transparent aliases in a method signature

[Transparent.lean](Transparent.lean) gives a declarative relation and
a bounded normalizer for direct terms and chains of aliases applied to
terms. An alias body forms in its own scope. Its caller must supply
well-kinded arguments and the substituted premises. Equal parts must
both resolve to the same term. Two failures never count as an equality.
The normalizer is sound and yields the unique result of any derivation
given sufficient fuel. The same correspondence holds for ordered lists
of signature parts. The common term stays well-kinded and equal under
a valid substitution. For a reference, equality preserves the borrow
constructor, lifetime and element term.

[TransparentGrid.lean](TransparentGrid.lean) reconstructs three
equations for each of 384 methods with two lifetime parameters.
Rust reports the lifted equations before erasure and its decision.
Forty-eight cases agree on acceptance and 336 on refusal. Six checks
change an origin, permission, alias or decision, or remove or duplicate
a row. The model assumes the resolved declaration environment and
corresponding slots. Source lifting, checking an actual body and
tracking the resulting loans at runtime are separate obligations.

## Projected arguments of a generic method

[Method.lean](Method.lean) checks a provider selected by receiver,
a required method or an inherited or overridden default, and the
operation that reads a field from a copyable pair. The interface
needs one associated output. A reader with no additional argument
uses only the selected field. In the other half of the grid the reader
takes the other field as an argument and needs both outputs in
declaration order. A direct implementation and a forwarded body have distinct
slot numbers. A reader for the other field fails the generic contract
even if both fields happen to have the same closed scalar type.

The [Rust producer](../src/compiler/traits_tests/method_evidence.rs)
writes one `method-v2 N reject` line for each refusal and two lines
for each acceptance. The call line records the required signature and
selected implementation. The body line records a separately reached
default or a dash, an argument read or a dash, and the final
field operation. A read records the receiver arguments, ordinal
and result type. Each slot gives the parameter index, trait,
item and output index within that definition. The independently
constructed source family fixes the meaning of each case number.
Extra, missing or changed evidence is an error. Use the offline
comparison command above to replay all 288 cases.

For a two-line acceptance, `Method.accepted` establishes selection,
output paths and an execution property. For every pair with those
field kinds, the selected operation returns the promised field and
its kind. `Method.rejected` relates the one-line refusal to failure
of this elaborator. These results depend on the supplied declaration
environment and field semantics. They leave arbitrary Witchy bodies,
loans, effects, representation and the mapping from the two source
generators to these declarations unproved.

## Arithmetic in a trait alias

`compare` also runs `AliasSize.lean` on 768 independent descriptions
of a call using a constrained alias. Each example varies the two
instance widths, the choice of Layout input, the offset, the
comparison and the threshold. A successful row looks like
`alias-v1 64 Layout U64 WIDTH 2 0 + 1 ≥ 0` with a case number chosen
for that environment. A failed row ends in `reject` after the case
number. The Rust producer reads the output, scalar premises and
call substitutions and checks the parameter owner and both input
slots. A refusal must diagnose a failed size relation.

`AliasSize.valid_iff` characterizes success by selection, the width
bound, safe evaluation over the whole declared width range and
satisfaction of the comparison. The acceptance and refusal theorems
connect the text check to that judgment. The model takes the two
implementations and the alias shape as inputs. Deriving that
environment from source, expanding arbitrary aliases and checking
general arithmetic in Rust remain outside these proofs.

## Forwarded projection receivers

`Subject.lean` reads 360 `subject-v1` lines from the same offline
command. Each program calls a generic relay which forwards a direct,
wrapped or shared receiver. The two functions have different binder
scopes. Successful lines give the shape, both receiver slots, the
closed type, the selected Layout input, both width slots and the
closed comparison. For example, the second line is
`subject-v1 1 wrapped p0.0 p1.0 Packet Layout U64 WIDTH p0.2 p1.2 1 ≥ 0`.
The producer also checks slot 1 for the threshold and the substitutions
on both edges. A refusal ends with `reject missing` for an absent
implementation or `reject range` for an insufficient width.

`Subject.forward_eq` and `bind_qualified` describe substitution.
`Subject.verified` relates the exact accepted row to a unique matching
equation and its threshold test or to the absence of a match. An
ambiguous or inconsistent environment produces no valid row. One
group has equal widths for every receiver and both trait inputs.
The equations, the origin of a shared reference and the connection
between source and this term language still need separate justification.

## Public constants of an opaque result

[Sealed.lean](Sealed.lean) checks a single projection with a cap and a
reserve. The reserve of the public result must be no larger than the
width plus one. The cap rules out overflow of that intermediate.
The theorems cover producer validity, sound and complete implication
on a nonempty range under one key, composition, independence from a
change of private witness and the criterion for knowing an exact width.
They concern supplied promises and widths. They leave resolution of
the source, general affine substitution, representation and lowering
for further verification.

The offline driver reads 1,000 `sealed-v1` records. A case chooses
one of two trait inputs, a hidden width, a producer reserve, a consumer
reserve, an anonymous or named declaration and a matching or different
requested head. Rust reads the typed public bound and the scalar
argument of the consumer call. For example,
`sealed-v1 0 Layout Bool WIDTH 0 3 abstract` records an interval even
though this hidden implementation uses zero. The checker distinguishes
producer, consumer and trait selection refusals. Two mutations change
the exactness or range of successful calls. Both must fail.

## Closure environments

`Capture.lean` takes a set of scoped parameters, direct uses and
premises. It computes their dependencies and checks that the result
is closed. For a successful extraction, `parameters_iff` and
`premise_iff` characterize exactly the parameters and facts retained.
A declaration refers to a slot by its owner, index and kind. A direct
bound on a receiver introduces its arguments in one direction. The
two inputs in a relation or a quantified trait premise are linked
in both directions.

`capture-v1` compares every subset of six direct uses and three
premises in the example. Its slots are three types, two U64 constants
and one Bool constant. The Rust reader checks the generated record,
call, discard and checked call parameters. Lean compares the order,
kinds, quantified reference requirements and direction of the
inequality. Five altered transcripts must fail. The model assumes
the supplied dependencies. It does not prove parsing, closure body
checking, capture loans or the implementation of any callee.

## Borrowed projection origins

`Origin.lean` models a request with a trait identity, trait inputs, an
associated item, a pointee type and a lifetime binder. It filters
reference arguments to the origins a projected output may borrow.
`source_sound` proves every selected origin is an input satisfying the
request. `named_origin_exact` proves a named lifetime selects the exact
trait head, pointee and region even when another argument has the same
pointee type. A different trait head is excluded. A closure
capture is selected only when the matching field is unique. The examples
include a pair of different regions, a universal binder and an ambiguous
capture. `available_iff` characterizes the receiver premise that
authorizes a projection. `every_requires_every` rules out using a
single named premise for a universal requirement. `returned_iff`
characterizes both acceptance and the complete list of origins.
`retains_operand` proves that a successful call retains the slot of
the reference used as its operand.

`OriginGrid.lean` checks 448 programs in the offline comparison.
The Rust reader records a refusal class or a resolved head, key,
item, ordered origin slots and actual operand. Each slot must account
for both the outer and inner loan. It checks the reader's type
substitution against the caller's projection, including both calls
when a body reads two references before returning one. The cases
vary premise order, a quantified versus a named receiver, competing
items, conflicting inputs and the identity of the borrowed value.
Changing a head, operand or verdict, adding an origin and deleting an
origin each have to fail the comparison.

This model receives a request and arguments. Establishing that the source
checker elaborates every applied projection and every captured reference
into those inputs remains a source translation obligation. The model
checks origin selection. It does not prove loan propagation through calls
or machine code.

## Equations inherited through supertraits

`Premises.lean` models a single receiver under scoped declarations.
Slot zero in a parent template is the receiver. Later slots are the
trait inputs. The model substitutes them before following an edge.
It treats a binding on a declaring trait as qualified. Otherwise it
requires a unique declaring ancestor with the full substituted inputs.

`checkParents_iff` checks each declaration's parent templates in
the declaration's own scope. `instantiate_parent` preserves formation
through simultaneous substitution for the receiver and inputs.
`required_formed` lifts that result to all reachable parents of
well-formed roots under a checked declaration environment.
Two controls reject an out-of-scope slot and an undeclared output type.

`saturated` proves that every enumerated bound and only those bounds
can be derived from the roots. Insufficient fuel refuses to return a
partial result. `selected` proves the owner judgment. `solve_sound`
checks the kinds of actual applications, the origin of each result,
coverage of every requested binding and agreement on the value of each
qualified item. `solution_independent` gives equality of the sets of
answers when two successful runs have the same roots as sets.
`reorder` and `refusal_independent` establish that at fixed fuel neither
the order nor multiplicity of the roots changes admission. `ambiguous`
and `conflict` exclude two classes of invalid solutions.

`PremisesGrid.lean` reconstructs the parent templates independently.
The ordered `premises-v1` transcript includes the two input choices,
root order, two inherited bindings, one explicit binding and one on
the child. Accepted rows list the resolved heads and equations on
slot zero. The caller uses the output of each distinct application.
An output with no equation must keep a separate rigid parameter. The
Rust observation checks the parameter at each qualified use as well.
Each scalar binding has three settings, absent, U64 or Bool.
The 324 rows also distinguish an ambiguous owner from conflicting
values. Negative controls change an owner, an input, a value, equation
presence, an open slot, both refusal categories, row count and duplication.

These judgments use normalized terms and already completed inputs.
They assume the parent templates. They establish no claim about
faithful extraction from source, nominal type privacy, the Rust
implementation, lifetime propagation or an actual method body.

## Inputs of a generic call

`Inputs.lean` uses a table of scoped facts for unary trait inputs
and individual projected outputs. Its slots belong to the callee.
The terms in those slots belong to the caller. A rule can use a known
receiver and one distinct value for the requested head to force the
corresponding slot. An explicit input selects one of several values
only if that exact entry exists. On completion the validator checks
all the requests, the known facts, the type and range of each slot,
agreement and full coverage. A partial result cannot pass.

`solve_sound` proves that each accepted answer is admissible and that
its entries follow from the initial facts. `necessary` proves that
every derived entry belongs to *every* admissible substitution.
`determined` gives equality as sets, even with an explicitly supplied
solution. `needs_input` rules out solving a cycle or isolated slot
without a source. `admission_order` and `collect_order` give refusal
and result invariance under reordering or repetition at fixed fuel.

The `inputs-v1` comparison uses 288 generic calls. The model builds
its own receiver facts, trait entries and output equations. The Rust
side reads the checked call's definition, the caller's parameter owner
and index, and the inferred types in declaration order. It also prepares
the reachable instances for accepted programs. Eight altered transcripts
test the receiver, input, output, projection, invented spare argument,
order, omission and duplication.

The proof assumes a supplied relation. It does not establish truth
of the implementation bodies, completeness of premise collection,
general structural unification, lifetime erasure or equivalence to the
Rust scheduler. This comparison runs only as part of the offline suite.

## Qualified paths and carried bounds

[Carry.lean](Carry.lean) checks a path of demands against scoped facts.
A step gives the receiver, trait and ordered inputs, item and result. A
use of an alias also supplies its declaration identity and arguments.
The checker requires formation evidence even if the alias discards
its argument. A matching equation must come from the receiver's own
premises or their instantiated ancestors. An output bound is written in
the scope of the output, the original receiver and the trait inputs.
Substitute all of them together. Check for incompatible equations on the
new receiver even at the end of the path.

`verified` recovers a declarative solution for a step. `carried` shows
that the resulting facts have the right receiver and are well formed.
`sound` gives a derivation for every successful path, and `no_escape`
rules out free slots absent from the caller. `path_unique` determines
the result and introduced facts for equal selectors. `path_replay` and
`refusal_independent` account for reordering and repeating premises at
fixed fuel. `path_transfer` is conditional on true initial premises and
an interpretation respecting parent and output contracts. Proving
those obligations for implementations is separate.

[CarryGrid.lean](CarryGrid.lean) reconstructs the three steps from a
database to its key and checks that all three declared bounds arrive.
The `carry-v1` comparison reads the generic function's equations and
result and the concrete caller's substitutions, including a hidden
key slot when the last equality was omitted. There are 32 acceptances
and 280 refusals over both orders, two trait inputs, two keys, erased
aliases and conflicting equations. An alias that names a closed
receiver with the wrong trait argument must give the missing
implementation for that receiver and the other argument. Eleven
altered transcripts check individual fields, forged acceptances,
omission and duplication.

The grid supplies normalized input equations and the concrete row
implementation's output. It leaves source elaboration, validation of
the implementation bodies and completeness of general normalization
open. The ordinary compiler never runs this model.

## Simultaneous equations on constructed receivers

[Equations.lean](Equations.lean) interprets scoped slots and applications
of free constructors as finite trees. The independent solver substitutes
an equation into the remaining constraints, recording a list of
bindings. A successful plan describes exactly the satisfying assignments.
A conflict precludes every assignment. Permuting the constraints preserves
the solution set on completed runs. Exhaustion has a separate result.

[EquationDecision.lean](EquationDecision.lean) shows that on every such
finite input, all sufficiently large fuel allowances yield the same
answer. Elimination shortens the list of allowed slots, even when it
grows the term. Other recursive steps remove syntax. Satisfiable
inputs eventually produce a plan, and impossible inputs eventually
report conflict. The plan fixes every solution. Applying it twice
has the same effect as applying it once, even if the second plan
comes from a different order of the same equations.

[EquationsGrid.lean](EquationsGrid.lean) checks the caller separately.
The `equations-v1` comparison observes two written outputs on one or
two receivers, in both orders, with nine alternatives for each answer.
Each declaration is also tried with three concrete callers. Rust emits
the scoped receiver, trait, item, binding and caller substitutions on
success. The 1,944 decisions include 288 successes, 1,200 inconsistent
headers and 456 failures at the call. Nine mutations alter fields or
the refusal stage, claim exhaustion, omit or duplicate a record.

The model assumes the scoped constructor identities and the output
terms supplied by a single known implementation. Its soundness results
cover completed walks on those terms. Recovering the terms from source,
selecting the implementation, checking what each body does, proving
termination within resource limits and combining the rule with open
rows and arithmetic remain separate obligations.

## Recursive calls and cleanup

[EffectGraph.lean](EffectGraph.lean) checks four promises on each
body in a finite, closed graph. An ordinary call needs a callee that
meets the demand. An interface call also needs a suitable signature
and a callee that meets that signature. The [permission model](Permissions.lean)
checks the borrow, method and witness before dynamic dispatch.
The `dynamic` theorem uses this authorization and the selected body
table to prove the effect guarantee for a concrete execution prefix.
The proof assumes the mapping from witnesses to bodies. It checks
the actual body's effect obligations and those of its callees.

The stack machine executes without consulting the summaries. It
can emit an event, branch, recurse, register cleanup, return early,
or use an external operation by name. A frame runs pending cleanup
calls in reverse registration order on either exit. Every finite
prefix from a checked entry respects its guarantees and leaves a
safe stack. Progress requires availability for the named host
operations. In the audit trace the number of invocations plus the
pending count equals registrations plus the initial pending count
for each cleanup identity. Starting with no registrations and
returning to an empty stack therefore accounts for one invocation
per registration. This counts entry into the body. Divergence is
possible. Normal and early exits in the example both invoke one
cleanup, return from the modeled external call and finish.

[EffectGraphGrid.lean](EffectGraphGrid.lean) reconstructs 1,024
`effect-graph-v1` decisions. Each seed sets the interface and caller
promises, the location of the dynamic call, the guard's cleanup and
the method's permission to pause. Two routes use mutually recursive
helpers. The other two call directly or do not use the dynamic
method. For each accepted caller the reader also checks each of the
four individual promises. The concrete implementation reads a field.
A console write is assumed to allow blocking and allocation and to
exclude task reentry and suspension. Seven negative controls change
cleanup, recursion, reachability, a promise, the version or the row
population.

The graph abstracts from branch values and ownership transfer.
It assumes the resolved bodies, declared signatures and call edges,
including the branches on which a cleanup is registered. The theorem
does not establish that the compiler inserts the right registrations,
that a Rust host operation meets its contract, or that a real scheduler
resumes a paused operation. The independent comparison runs offline.

## Instantiation and inherited obligations

[Instantiation](Instantiation.lean) proves how renaming and simultaneous
substitution compose below lifetime binders. A term needs agreement of
the two substitutions only on slots in its context. For a formed type,
substituting the arguments and discharging the substituted premises gives
the substituted result. Normalization of a transparent alias and equality
of two such signature parts survive the same change of context at the
same fuel bound. An example has two nested binders and an outer borrow.
Binding the borrow to the innermost lifetime loses the required premise.

[Inherited](Inherited.lean) checks a subtle case of this operation. With
`T: Via<A, Item = U64> + Select<B, Item = Bool>` and a parent
`Via<K>: Select<K>`, the two outputs belong to different applications
in the declaration. A caller passing one key for both parameters
identifies the applications. The conflicting answers must then make the
call fail. A caller passing equal outputs can reuse the old expansion
depth. The proof covers arbitrary inheritance paths in well-kinded
templates, preserves the declaring head and accounts for all equations
even when substitution changes their order or multiplicity.
`recheck_iff` characterizes success at the original depth. An actual
conflict precludes success with any amount of fuel.

[Forward](Forward.lean) checks a generic call against its caller's
bounds. It requires each head and each equation separately, so two
paths to one application can supply complementary information. A
consistent caller cannot supply conflicting outputs. The result
assumes the typing of input slots, the declared templates and one
receiver. It leaves concrete implementation selection, body validity
and translation to separate judgments.

[ForwardGrid](ForwardGrid.lean) reconstructs the forwarding example.
The `forward-v1` transcript gives the seed and either `refuse` or
`accept` with the two argument slots and receiver slot in declaration
order. The [Rust comparison](../src/compiler/premises_tests.rs) reads
these slots from the checked call and verifies which definition was
selected. It refuses unexpected error classes. The eight mutations
change a key, receiver, order, conflict, success, version or row count.

## Complete receivers during header collection

[HeaderCompletion](HeaderCompletion.lean) takes scoped, coherent
headers and a list of initial premises. Each header offers one
premise and lists applications for the fields or payloads of its
receiver. The [formation judgment](Formation.lean) checks those
applications under the same facts. A successful trial returns each
declared position in order with the type obtained by substitution.
A missing field prerequisite blocks the whole trial.

A pass adds facts only for complete rows. Each recursive step removes
at least one row. The result is the least closed list of facts up to
membership. Reordering the declarations leaves each final layout
unchanged. If every producer in an unseeded cycle needs a member of
the cycle, no producer in that cycle can supply its own prerequisite.

The [independent examples](HeaderLayoutGrid.lean) and the
[Rust comparison](../src/compiler/traits_tests/header_evidence.rs)
exercise two nested requirements in six declaration orders. They
vary the scalar input, a transparent alias, the order and shape of
the two entries, and the available implementations. A successful
`header-layout-v1` row contains the seed and the ordered, named,
typed entries reachable from each checked impl receiver. A failure
row requires a rejected prerequisite. The four negative controls
remove fields, exchange arms, change an input or accept a blocked
header.

The model assumes the rows and their premises have already been
elaborated. Its list of positions describes declared entries.
Correspondence with the Rust interning arena, extraction of those
entries, machine offsets and approval of method bodies still need
separate justification.

## Named reads of associated constants

[NamedRead](NamedRead.lean) filters supplied headers by scope,
receiver and item, plus trait identity and ordered inputs when
qualified. A single matching header must also be visible and meet
its prerequisites. Permuting the headers leaves the result unchanged.
When two sites resolve to the same slot they read the same value.
An override of the declared kind wins over a default.

[NamedReadGrid](NamedReadGrid.lean) checks 640 `named-read-v1` rows.
The [Rust observations](../src/compiler/traits_tests/named_evidence.rs)
inspect both the executable call and the value used for the promise.
Forty successful cases need different values because the contract
uses another input. A second executable call for the promise fails
the observation. Seven changes to the receiver, trait, input, clause
value, body value or a refused choice must fail validation.

The independent judgment takes elaborated keys, visibility and
admission as inputs. The grid uses visible, admitted headers. Source
lookup, inference of defaults, proof checking and runtime behavior
still need their own justification. [AssociatedGrid](AssociatedGrid.lean)
runs the original scalar examples separately.

## Reading an associated type on a concrete receiver

[ClosedRead](ClosedRead.lean) forms the written receiver, selects a
unique scoped header and instantiates its output declaration with the
arguments at the use. A bounded alias must meet its own premises
before supplying the receiver. The selected trait identity, inputs,
member and file determine a reusable template. Each expansion still
requires the actual receiver and output arguments.

`lowering_iff` characterizes the two checks a translation must
preserve. The qualified choice must agree with the original spelling
and the expanded application must form with the same result.
`specialize` transports a successful read through a scoped substitution
that preserves the premises. `share` permits two uses of one template
to produce different types.

[ClosedReadGrid](ClosedReadGrid.lean) checks 480 `closed-read-v1`
observations from the [Rust test](../src/compiler/traits_tests/closed_evidence.rs).
Pairs use two receivers and one template. The cases vary the header
order, input, member, alias premise and spelling. Eight changes to the
choice, application, result or refusal must fail validation.

The judgment takes scoped headers, permissions and equations as inputs.
It covers closed nominal receiver identities with type and size arguments
to the selected output. Resolving source names, extracting the premises,
preserving lending origins, choosing storage and verifying either backend
remain separate obligations.

## Lifetimes in associated type equations

[EquationScope](EquationScope.lean) checks the number of local lifetime
parameters and which lifetimes each occurrence may name. The ordered
scope starts with the equation's own parameters, followed by the
distinct lifetime names supplied by the receiver and trait inputs.
The static lifetime has a separate representation.

`elaborate_iff` gives a necessary and sufficient condition for obtaining
the ordered list of scoped terms. `no_invention` and `no_capture` rule
out unbound and misidentified occurrences. `apply_in_order` proves that
substituting actuals into that list agrees with direct interpretation of
the source occurrences, including repeated uses and static lifetimes.

[EquationScopeGrid](EquationScopeGrid.lean) compares 450 observations
from the [Rust test](../src/compiler/traits_tests/equation_scope.rs).
The test inspects the lifted equations after checking, with no method
needed to witness a binder. Six mutations change a refusal, a count,
the order of local or header slots or a static lifetime.

The model starts with distinct names in each scope and a list of
occurrences. Extracting that list, comparing method signatures and
showing that each result keeps its promised loans are separate tasks.

## From a selected equation to a later read

[EquationUse](EquationUse.lean) connects the elaborated lifetimes
in [EquationScope](EquationScope.lean) to the outlives and element
checks in [NestedOrigin](NestedOrigin.lean). Application must supply
actual lifetimes in declaration order. The first occurrence in this
fragment gives the lifetime of the returned reference. The rest
describe the loans within its referent.

The method body supplies a source. The source must satisfy the
method's own declared return, that return must satisfy the selected
equation, and the equation must meet the caller's request. The
`contract` theorem separates all three checks. `safe` composes them.
The element positions work in both directions, including when a
client writes through a unique reference. This last property concerns
the lifetimes of the element and assumes permission to write.

`borrow_then_read` executes one body that borrows a scalar field
and a sequence of replacements and disposals. Given a live field,
a world satisfying the declared outlives relations and a caller that
protects the returned address through the read, the borrow succeeds
and the caller reads the same value at the same address. The proof
also establishes that the original source is still live there.
`no_early_write` and `after_last_read` check the boundary on updates.

[EquationUseGrid](EquationUseGrid.lean) checks 320 observations
from the [Rust test](../src/compiler/traits_tests/equation_use.rs).
It varies the declared and implemented regions, elision, defaults,
trait arguments, field type, spelling of a projection, arity, requested
duration and last use. Nine mutations must fail.

The theorem models one shared field and direct changes to addresses.
It assumes the input world and the caller's protection premise.
Deriving these premises for source programs, proving general bodies
and continuations, and relating them to the loan core and to either
backend remain open. The existing nested origin comparison still uses
the same 512 cases with its [runner](NestedOriginGrid.lean) kept
separate so its definitions can be imported.

## Borrowed fields through method arguments

[LastRead](LastRead.lean) checks a finite continuation of reads
and updates on one shared field. The check runs backwards from
the last use. The interpreter runs forwards, recording invalidation
even on a write of the same value. For an initialized field,
`exact_execution` proves that acceptance gives the original value
at every read and precisely the store obtained from all changes.
A refusal gives a stuck read.

[BorrowedMethod](BorrowedMethod.lean) selects an associated
type in a supplied catalogue and checks a method returning a
shared scalar field of one input. Formal origins are independent
when checking the body. `instantiated` proves the lifetime in
the result agrees with the source after substitution, including
when two inputs become aliases. A list of forwarders can reorder
and duplicate arguments. The body follows arguments in call order.
The caller propagates the requirement in reverse. `sound` shows
that the selected implementation supplies the promised field
and the reads see its original value for every initial valuation.
`changes_exact` and `stale` give the converse once the header,
field type and body checks have passed.

[BorrowedMethodGrid](BorrowedMethodGrid.lean) checks the 384
`borrowed-method-v1` rows from the
[Rust comparison](../src/compiler/traits_tests/borrowed_method.rs).
Of these, 192 fail the signature, 96 the body and 32 a write.
The 64 accepted rows identify the implementing method, field
source, actual argument route and borrowed address. Eleven corrupt
transcripts vary those fields, refusal stages, early and late writes,
aliasing and row counts.

This fragment assumes the elaborated interface and its connection
to the scalar representation. It models a single borrowed result,
initialized inputs, forwarding without effects and a linear sequence
of events. Arbitrary method bodies, branching, mutable aliases,
disposal obligations, extraction and code generation remain open.

## Structured implementation headers

[HeaderSelection](HeaderSelection.lean) uses the finite constructor
equations from [EquationDecision](EquationDecision.lean) on a trait
identity, receiver and ordered argument list. The output is separate.
Give each impl its own assignment, including when both declarations
spell their first slot `X`. The even and odd renamings combine the two
assignments without sharing any slot. The proof of `independent`
relates a solution of the joint equation to a common concrete key.

Only a proved conflict establishes that two headers are disjoint.
The comparison can stop for lack of a budget. In that case it cannot
certify coherence. To select an impl, solve its header against a
ground key. Read the output in that assignment only when every slot
it uses occurs in the header. By `sound`, the selected body and
associated type follow from the declarations. By `stable`, any two
successful orders of the same list have the same result. Under the
declarative validity predicate, `complete` gives a finite threshold
beyond which a matching declaration will always be selected.
`missing` and `missing_eventually` cover the corresponding negative
judgment. This is an existence claim about the model's budget. Rust
has a separate bounded walk.

[SelectionGrid](SelectionGrid.lean) reads `selection-v1` from the
[offline Rust test](../src/compiler/traits_tests/header_selection.rs).
The first 144 ordered pairs compare applications of `Observe` on a
two-parameter record. At each of the 90 disjoint pairs, check four
concrete receivers against four argument lists. An acceptance reports
the declaration of the reachable method, its receiver substitutions
and its instantiated result. Check that the generic caller and method
agree. A missing impl requires conflicts with both candidates.
A further 64 pairs put a blanket header and a record in independent
scopes, including apparent cycles that disappear with correct binding.

Kinding, constructor identity, lifetime erasure and the lifting of
the input patterns are premises. This model treats the constructors
as free, excludes open arithmetic and unknown associated inputs,
and does not discharge impl prerequisites or the chosen method's
body contract. Its result proves the identity of that obligation.
It does not establish that the body satisfies it.

## Checking a selected generic body

[ImplBody](ImplBody.lean) connects the structured header decision
to a return expression and the closed action graph of an implementation.
Each trait has one method. Its ordered type inputs describe its value
arguments. The receiver and arguments are immutable copyable values,
drawn from numbers, flags, unary tags and pairs. A return expression
may read either component of a known pair or build a new value.
The method's effects run separately from this value computation.

`expression` proves that checking the return expression once under
the header's private slots suffices for **every** assignment matching
the actual arguments. The checker looks up the method declaration
and the body, checks the expression against the associated output,
checks the body summary against the declaration, and validates
the actions of every definition. A missing declaration, body or
host specification is a refusal.

`sound` ties the selected key to a unique result and an actual
definition. The returned value has the selected type. In any finite
execution prefix under a host satisfying the named specifications,
the caller's promises hold and every pending external action has a
grant. Progress needs host availability. In a completed execution
the number of entries to each registered cleanup equals its number
of registrations. This does not establish termination. The example
takes ordinary and early exits through one registration and a
modeled `record` operation. Removing the grant or cleanup body
fails validation.

[ImplBodyGrid](ImplBodyGrid.lean) compares `impl-body-v1` with the
[offline Rust observations](../src/compiler/traits_tests/impl_body.rs).
The 216 expression cases cross six output declarations with twelve
bodies and three calls. One call uses equal concrete types for the
two slots. A generic body promising the left type must still fail if
it returns the right field. The other 150 cases vary an actual
console write and the promises at the trait and generic caller.
Each accepted row includes the receiver arguments, result, field or
argument paths, operation and three effect masks. Bit values 1, 2
and 4 correspond to allocation, blocking and reentry. The direct
mask records possible effects. The declaration and caller masks
record excluded effects.

The comparison assumes the Rust observation faithfully represents
the checked program. The model assumes the supplied constructor
identities, slot kinds and graph. It treats `Console.print_int` as
an external operation that may allocate and block. The grant is
for the whole closed graph. This proof omits general mutable
inputs, authority transfer between frames, arbitrary impl premises,
borrowed outputs and dependence of the result on host actions.
Translation, concrete termination, publication and the behavior of
either backend have separate obligations.

## Discovering effects through later calls

[EffectSchedule.lean](EffectSchedule.lean) assigns a Boolean fact to
each possible effect or method dependency in a finite system. A
disjunction propagates either cause. A conjunction can guard a method
on the receiver substituted at a generic call. For example, the first
pass might discover that a wrapper calls a generic function, the
second that the function uses a method and the third that the
selected implementation may pause.

The independent procedure starts with no effects. It records the
facts it consults even when they are false. A new fact wakes readers
that have already run. Reading the left side of a conjunction first
means a later visit can discover a new dependency. The checker keeps
the earlier reads. Its queue may include duplicates. Each fact changes
at most once, so the initial queue plus the maximum possible number
of new entries bounds the number of steps.

The proof shows that the result is the least fixed point. An effect
is present exactly when it has a finite derivation. A recursive call
with no other cause cannot create an effect. `effect_iff` connects
those derivations with the dependency summaries in
[Effects.lean](Effects.lean). For a closed, explicit list of actions
the [execution model](EffectGraph.lean) separately checks that
declared permissions bound every finite execution prefix.

[EffectScheduleGrid.lean](EffectScheduleGrid.lean) and the
[Rust observation](../src/compiler/effects/schedule_evidence.rs)
compare eight facts and the enclosing `nosuspend` verdict. Each
`effect-schedule-v1` row has a seed, eight bits and `allow` or
`refuse`. The bits concern the wrapper, its generic callee's
dependency, the selected implementation, two helpers, the final
operation, a separate operation and the entry point. The Rust side
also checks the identity of the method on the parameter. Each of the
64 graphs appears in eight declaration orders.

The proof requires a finite set of facts and positive equations.
It leaves open how to extract those equations and substitutions
from arbitrary source programs, how to justify every effect of
host operations and how to connect all inferred summaries to task
execution. The compiler schedules whole summaries and coalesces
requests for a caller. The comparison checks the resulting answers.
The proof does not cover the Rust scheduling implementation.

## Structural dispatch on several inputs

[StructuralCases](StructuralCases.lean) builds the priority table
from normalized input trees for one fallback. Every structural binder
occurs exactly once. At least one input must have a fixed constructor.
The validator checks the two lists separately with [HeaderSelection](HeaderSelection.lean).
Two exact definitions of the same key conflict. An intersection
between two structural cases also conflicts, even if an exact
definition shadows it. The two lists can intersect each other.

A match takes the value at each slot, checks the complete key again
and returns the body with its arguments in binder order. For example,
matching `Duo<Y, X>, U64` against `Duo<Bool, U64>, U64` gives
`X = U64` and `Y = Bool`. A nested argument remains a whole tree.
An exact case has no remaining arguments. The fallback receives the
original inputs.

`resolve_iff` characterizes accepted resolutions, including the
arity and validation checks. `enough_to_dispatch` gives a finite
sufficient budget for a well-formed plan. Running out while checking
a collision cannot authorize the fallback. `reachable` gives the
unique choice and `reordered` permits separate declaration orders
and budgets. `checked_contract` composes selection with the
[permission proof](CaseSlot.lean). It requires the storage layouts,
formation of the call and a proof of the common contract for each
eligible body given the permissions on its slots.

The [offline test](../src/compiler/instances/cases/multiple.rs) follows
the instantiated call from the entry function, optionally through an
adapter. It reads the body identifier from the returned integer and
the actual substitution from the reached instance. It checks that no
other case was instantiated. The [independent validator](StructuralGrid.lean)
reconstructs 1,024 `structural-v1` observations. They include 48
exact matches, 264 structural matches, 328 fallbacks and 384 refusals.
Ten altered transcripts exercise binder order, priority, forwarding,
a nested substitution, the fallback, all three refusal reasons and
the number of entries. The earlier 512 `case-v1` observations still
run through [their own entry point](CaseSlotGrid.lean).

[Constructor lookup](ColumnIndex.lean) keeps headers with a matching
head followed by those without an indexable head. A query without
a head keeps the entire list. `checks_all` preserves the existence
of an intersection for every choice of column. `selection` proves
the indexed choice equals the full search, including its refusals.
Coherence permits the change in order. The grid uses the first input
for direct calls and the second for forwarded calls. Examples also
exercise a missing column, slots on opposite sides, reordered buckets
and an empty result. This reasoning assumes the nominal labels in
the index agree with the roots of the normalized types. It leaves
the representation of those labels and the Rust collections trusted.

The proofs start with normalized types and supplied layouts. They
leave the derivation of legal keys, the link to concrete storage,
the bodies' proofs, forwarder extraction and the emitted code open.

## Effects after dispatch

[CaseEffects](CaseEffects.lean) connects this choice to an
[effect graph](EffectGraph.lean). An edge carries the body,
substitution and address. Require a synchronous fallback
bound for this fragment. The caller can have permission to pause.
Check each supplied instance against that same declaration.
The graph must contain the selected instance at the stated address
and validate the code, including recursive calls and cleanup.

`unique` makes the edge independent of the indexed column.
`callee_contract` proves the declared and caller bounds on every
finite execution of the selected body. `execution` admits a safe
continuation with pending cleanups. Each prefix preserves the
caller's bounds and admits another step or an empty stack. For
each cleanup address, prior obligations plus new registrations
equal outstanding obligations plus entries into the cleanup.
`no_pause` rules out a pause in the selected body even if the
caller can suspend. `Example.continues` steps through an early
exit and cleanup, then a pause and cleanup in the caller.

The premises include the correspondence of labels to bodies and
the behavior and availability of any named host operations. The
examples use no external operations. The model leaves source effect
inference, conditional fallback effects, coverage of reachable
instantiations, task scheduling, loans across a suspension and the
two runtimes to separate checks.

## Ordered impl candidates

[OrderedHeaders](OrderedHeaders.lean) derives the original-order
filter from two lists of positions. One list contains entries for a
known head and the other contains open entries. A query without a
head examines the entire group. The proof includes the strict prefix
used when checking for a conflict with an earlier declaration.
Separate columns may be used for the direct and blanket groups.
`childInput` and `childReceiver` allow a position below one more
constructor. The proofs use `argument_fixed` and `child_fixed` to
establish that a known head at that position survives substitution.
The model numbers application arguments from the outside inward.
Translating the positions of multi-argument constructors remains
part of the source translation obligation.

`lookup_same` and `lookup_both` hold at every fuel and before any
coherence assumption. `checked_pairs` covers both sources of earlier
impls. `clear_valid` proves soundness of the indexed coherence check.
A rigid mismatch settles a pair even when the full unifier would
exhaust its budget. `complete` proves eventual success for a valid
table and a supplied result. `present` and `absent` justify positive
and negative answers. Failure to instantiate is insufficient to
prove absence. Every remaining candidate needs a conflict.

The [Rust test](../src/compiler/impls/index/evidence.rs) obtains
declaration positions, a prefix and the selected impl from checked
programs. [ImplIndexGrid](ImplIndexGrid.lean) independently constructs
the headers, query and expected evidence. Each `impl-index-v1` line
carries a seed, ordered positions, prefix length, retained positions
in the prefix and the selected position or `missing`. The 1,152 calls
exercise groups of seven, eight and ten declarations in both orders,
with a varying first input, second input or receiver parameter.
The last 432 calls share an outer constructor. They include an
open blanket input repeated across two wrapped arguments and
the receiver. Fifteen altered transcripts test order, omission,
prefix limits, repeated heads, the selected slot and absence.

This model assumes correct constructor labels, header grouping
and normalized input terms. It leaves the representation of tables,
the choice of a column in Rust, image reuse, the translation of
bounds, value contracts and executable bodies to separate checks.

## Using one method's output as the next receiver

[CallChain](CallChain.lean) checks a list of calls. A site gives the
trait and the argument values. The initial receiver and the library
determine all the intermediate types, selected body identities and
the final type. The declarative judgment `Typed` requires a matching
header and compatible method promise for each link.

* `sound` recovers the judgment and the validity of the whole library
  from a successful check. `complete` gives a sufficient search budget
  for every supported index. `unique` rules out two different plans
  for the same typed inputs. A failed bounded search alone cannot
  establish absence.
* `callee` finds the selected definition and proves that its value
  expression returns the promised type and its effect code meets the
  caller's requirements. The next call waits for the current frame
  stack to empty, including pending cleanup.
* `execution` covers every finite prefix. An external operation must
  meet its named specification. Progress also requires availability.
  Each prefix respects the effect bounds and grants. `order` places
  new cleanup entries at the front and releases the innermost entry
  first. `completed` relates the returned value to the pure result of
  the whole chain and accounts for all registered cleanup entries by
  body id. The examples exercise a pause and an early exit.

[The Rust observer](../src/compiler/traits_tests/impl_body/chain.rs)
follows both the generic calls and their closed instances. It checks
the local connecting them, the selected definitions, their argument
lists in declaration order, result types, return expressions and
direct effects. [ImplBodyGrid](ImplBodyGrid.lean) independently
reconstructs the `call-chain-v1` decisions. Of 72 body checks, 12
succeed and 60 fail. Of 1,536 effect checks, 252 succeed and 1,284
fail. Fourteen changes to the evidence must be detected. Inputs vary
the receiver type, whether slots coincide at this call, the second
impl's binder order, each implementation's use of the console and the
two method promises and caller requirements.

The model keeps the immutable values and single method per trait of
[ImplBody](ImplBody.lean). The effect code cannot alter returned data.
The comparison assumes the console operation by name. It supplies
neither a proof of the Rust observer nor a proof of external code,
mutable or borrowed method chains, general contracts or termination.

## Inferring only determined impl inputs

[HeaderInputs](HeaderInputs.lean) treats an already identified impl
and its caller as separate scopes. Match the trait identity, decompose
the receiver at shared constructors and align the complete argument
lists. The `scopes` theorem connects satisfaction of these equations
to equality of both application keys. The output and method body do
not enter the equations.

A bare slot can acquire the known value on the other side of an
equation. A constructed term is readable when its components are
known. This is a directed rule. A value for `Boxed<X>` alone does
not cause a search for `X` in a trait input. The checker verifies
every equation again after collecting answers.

* `forced` shows that every satisfying assignment agrees with every
  value collected. `reached` characterizes exactly which slots the
  rules can fill in a given number of rounds. `unseeded` excludes
  circular support.
* `sound`, `complete` and `determines` give the meaning of a
  successful answer. The requested term has the same value for
  every solution. `reorder` permits a different order of equations,
  repeated premises and a larger budget.
* `refused` requires a checked fixed point. No further rounds can
  turn such a refusal into a success. This includes a consistent
  problem with an undetermined argument. Exhausting a budget alone
  cannot establish that result.

[HeaderInputsGrid](HeaderInputsGrid.lean) reads 1,200
`header-inputs-v1` observations from [Rust](../src/compiler/input_tests/headers.rs).
For each of six impl shapes, vary the receiver, source of the first
input, annotation on the second, premise order and impl binder order.
The 328 successful observations include both caller substitutions
and the selected method's arguments in declaration order. The
remaining 872 are refusals. Eleven mutations must fail.

This fragment uses rigid constructor trees and direct inputs. It
does not prove that Rust extracts these equations, that its work
queue runs the same steps or that it finds every source typing.
Visibility, coherence, bounds, lifetime origins, scalar normalization
and the validity of the implementations are separate judgments.

## Borrowing a value held by a query

In the [query example](../tests/fixtures/traits/parts/input-origin.wy)
the receiver and key both hold references with the same lifetime.
The impl can return the value held by the key. A second
[impl](../tests/fixtures/traits/parts/query-step.wy) gives those
references independent lifetimes. Its body can return the receiver's
own field. Neither impl may return an address into the storage of
the briefly borrowed key.

[QueryLoan](QueryLoan.lean) distinguishes four paths. Each input
has a storage address and the address of its stored reference.
The rule compares a path's origin with the promised lifetime in
every world satisfying the input outlives requirements. The
`decision` theorem uses a counterexample world to exclude the
paths that the lifetime graph fails to justify.

A direct call sees one impl header. A generic forwarder has to
admit both choices. Its obligations are the union of the paths
either header permits. This remains true through any positive
number of unchanged forwarding steps.

* `continuation` characterizes successful reads in every permitted
  body for a finite sequence of reads and changes. The addresses
  need only be populated initially. Aliases are allowed.
* `risk` gives a permitted body and an invalid execution for a
  rejected sequence. A different header may witness the failure.
  `needed` shows why no address can be dropped when arbitrary
  replacements before a later read are possible.
* `validation` specifies which claims are accepted. `validated`
  relates the returned address to the selected field, every
  intermediate signature and execution of the continuation.

[QueryLoanGrid](QueryLoanGrid.lean) compares 480 `query-loan-v1`
observations. The [Rust test](../src/compiler/check/nested_evidence/query.rs)
follows each instantiated edge, checks its substitutions and reads
the field in the selected body. It translates each signature's
ordered result origins using the caller's initializers. Two paths
can have the same address. The comparison includes 227 successes,
180 lifetime refusals and 73 conflicting updates. Fourteen altered
transcripts test missing records, the chosen method, forwarding,
aliasing, the donor, its address and both kinds of refusal.

This proof models a shared scalar result, two records and an
unchanged argument order. It assumes the initial address map and
the interpretation of an update. It does not derive these from
Witchy syntax, model unique borrows or prove Rust's control flow
analysis. The offline transcript comparison and the separate
loan comparison exercise different judgments.

## Repeated cancellation

[CancelBudget](CancelBudget.lean) starts at an already suspended
method. Only new pauses count in a call to [Task.cancel](../library/wasm-tasks.wy).
`Correct` partitions those pauses at the first stopping point.
Count adjacent pairs of plain waits. Two such pairs return the
last token, even if a report or another kind of pause separated
the pairs. Each report contributes its low 62 bits to this call.
An addition past the largest `U64` traps immediately. A retry
starts at the next pause with zero reports and replies counted.

`Trace` specifies all the calls through completion. `trace_check`
relates the structurally bounded checker to that judgment. Each
retry consumes a nonempty prefix. `verified` relates the resulting
replies to `Suspension` for a finite sequence, a stable heap and a
single cleanup. Each pending wait preserves the held value and
the cleanup obligation. At completion there is one receipt.
`entry_unique` checks the nominal owner, interface, signatures,
slot, argument and result shapes, associated item and receiver
loan even for two methods with identical observable behavior.

[CancelCharge](CancelCharge.lean) appends the worker's report after
the method returns. It changes only the last sum. The worker can
report more than the largest `U64` in total across several calls.
Every addition still has to fit within its own call. Compare
[the two implementations](../tests/fixtures/dynamic/parts/cancel.wy)
in [the successful run](../tests/fixtures/dynamic/cancel-steps.wy)
and [the overflowing run](../tests/fixtures/dynamic/cancel-overflow.traps.wy).

[CancelGrid](CancelGrid.lean) checks examples and rejects 21 changes
to the entry, permissions, loans, words or returns. Its optional
`--run` expects a file of space-separated lines in this order.

- `cancel-v1 script-N` for 0 through 363. After the initial wait at
  17, read the digits of N from least significant to most significant
  in bijective base three. Digit 1 waits, 2 reports and 3 issues
  an extra wait. The payload is the position starting at 1.
- `cancel-v1 limit`, `retry`, `reduce` and `twice` use requests
  364 through 367 with the second implementation. Each line starts
  with `cancel-v1`. For all successful runs append the token from
  the initial step, every cancellation answer and the zero from
  cancelling the finished task.
- `cancel-v1 overflow trap` records the trap at request 368.

For instance `cancel-v1 script-130 17 5 15130 0` has a pending wait
at 5. The report at 3 belongs to the first call. The last sum
includes the value returned by the method, five pauses and one
cleanup, as encoded by the worker.

The offline comparison assumes the translation to a finite packet
sequence, the held value, counter and worker arithmetic, memory
operations, task status and the interpretation of the output. A
trap ends the observation without a claim about subsequent cleanup.
Compiler elaboration, live storage across a switch, scheduling,
unbounded handlers and execution by either backend remain outside
this proof.

## Dynamic receiver eligibility

[Payload](Payload.lean) starts with a finite graph of declarations,
field storage, aliases and applications. A fact can mark a receiver as
holding authority or requiring a fixed address. Two further marks track
stored arguments and unchanged results. A field propagates authority.
Only an identity path propagates an argument's fixed address. A cycle
needs a finite derivation from a seed. `summary_iff` proves that closing
the finite set of possible facts computes exactly these derivations.

`retained` and `ordered` establish membership and order for one interface.
`permit_iff` checks the selected position, entry, handle and authorization
together. `permitted` recovers the live loan, heap entry, receiver mode
and effect requirements. `independent` permits a new ineligible entry
with fresh definitions when the old receivers are closed under their
dependencies. Its addition leaves the existing decision unchanged.

[PayloadGrid](PayloadGrid.lean) compares 16 receiver definitions in
four declaration orders, with three call targets, shared and unique
access, direct and generic calls. [The Rust test](../src/compiler/methods/dynamic/evidence.rs)
reads the checked sum and its actual payload. Each line begins with
`payload-v1`, the definition, order, call mode and target, all zero-based.
Modes 0 and 1 call directly, 2 and 3 forward through a generic function.
Odd modes require a unique loan. Success adds `accept`, the interface,
the comma-separated owners, the arm index and the owner. Refusal adds
`refuse hidden`. The reader compares the complete ordered file, so an
omitted or extra observation also fails. Separate controls change
13 evidence records and 12 transcripts.

The graph, completed arguments, declaration identities, absence of
forbidden brands, heap and method specifications are premises. The
comparison observes the checked representation and tests instance
preparation. Source elaboration, implementation satisfaction, the
correspondence of the Rust work list to graph closure and target layout
remain outside these proofs.

## Receiver aliases

[ReceiverAlias](ReceiverAlias.lean) gives a receiver two interpretations.
`Forms` relates a written chain of scoped alias applications to a
closed receiver. Each application supplies all of its arguments and
satisfies the premises of that declaration. `expand` checks the arity
and scope, discharges requirements against the impl's assumptions and
substitutes into the next body. `same_value` relates the two on
successful expansion. `one_expansion` makes the term independent of
the successful fuel choice.

`enter` requires every input to remain recoverable from the key.
`matches_iff` preserves matching in both directions. `collision_refused`
excludes a common key for competing prepared entries. `verified`
recovers the source declaration, arguments, body and output of an
accepted claim. `evidence_unique` makes the position, full substitution
and result unique at that key. A separate judgment over lifetime
positions proves that all assignments are possible exactly when each
position is variable and no two share a variable (`general_iff`).

[ReceiverGrid](ReceiverGrid.lean) and the
[Rust test](../src/compiler/input_tests/receivers.rs) vary eight
spellings, four competing impls, both declaration and binder orders
and eight ground keys. Each of 1,024 lines starts with `receiver-v1`
and the five indices in that order. Refusal adds `refuse overlap` or
`refuse missing`. Acceptance adds `accept`, the trait, owner, zero-based
declaration position, body label, comma-separated arguments (`-` for
none) and output. The comparison reads the complete ordered transcript.
Controls check eight invalid claims and twelve changed transcripts.

The alias definitions, completed arguments, primitive identities and
premise facts are inputs. The lifetime judgment describes coverage,
without a translation from source lifetimes. The comparison exercises
closed selections. It does not prove that parsing, filling defaults,
forming the alias table, matching in Rust or executing the selected
method preserves the model.

## Closed interfaces

[ViewKeys](ViewKeys.lean) interprets the written inputs and named
outputs of a closed interface using the alias judgment in
[ReceiverAlias](ReceiverAlias.lean). Ordered labels, checked alias
premises and a unique result for each term give one interface.
`no_elision` retains the output labels. `same_table`, `same_index`
and `inject_congr` connect equal denotations to the ordered set of
eligible owners and to the original loan.

For a supplied set of requested interfaces, `retained` preserves
the order of every requested table. `complete` characterizes the
nonempty tables that fit. `built_index` connects every such slot to
the unfiltered lookup. `no_prefix` rules out truncation for any
variant limit. A Rust test exercises 32 and 33 eligible implementations,
including static calls and an unrelated dynamic call.

[ViewDemand](ViewDemand.lean) checks every written request in its
module before selecting entries for a permission. `exact_table`
characterizes success. With honest ground premises, `accountable`
recovers a naming judgment for every request and one for the
selected permission and interface. `permissions` equates the ordered
owners of two successful tables. Their receiver loans and callable
methods can still differ. `reuse` preserves the outcome for lists with
the same members. This includes rejection when a second module cannot
justify a spelling accepted in the first. `cache_correct` proves this
for an executable cache even if several spellings collide or the hint
is out of range. It requires exact equality with a retained request.
The module contexts and interpretation of source names are inputs.

The [view machine](View.lean) checks a live borrow and a real body
at the selected slot. `runs` proves the result shape and, for a quiet
call, zero pauses in that machine. In `Example.use_direct` an alias
supplies the view, a direct spelling supplies the call and the body
adds two to 40 before packing the result. Removing the body prevents
the call even with a valid entry and tag.

[ViewKeyGrid](ViewKeyGrid.lean) and the [Rust comparison](../src/compiler/methods/dynamic/key_tests.rs)
vary eight implementation shapes, two orders, three owners, twelve
requests and two permissions. Each `view-keys-v1` line starts with
these five indices. A success gives `accept`, the private key, the
comma-separated arm list, the zero-based tag and the selected owner.
Failures give `refuse bound` or `refuse owner`. The reader checks
1,152 lines, twelve invalid claims and twelve altered transcripts.

The model takes resolved names, supplied defaults, explicit sorted
labels, the alias table, honest ground premises, the catalog and
a heap as inputs. The grid exercises closed first-order terms.
Neither the comparison nor the call theorem proves how the compiler
obtains those inputs, builds the sum or emits executable code.

## One step with fixed inputs

[Ranked](Ranked.lean) takes a family operator with its receiver and
trait inputs already selected. The operator takes a lifetime, then
the listed types, lengths and flags. `check_iff` characterizes its
kinds and those of the predicate. `lower` weakens the fixed terms
under a fresh binder. `lower_subst`, `open_step`, `open_typed` and
`no_escape` relate that binder to a caller's valid substitution and
one typed step. `one_slot_iff` characterizes when two requests share a
slot. They may demand different predicates on the same slot.

`accepts_iff` also requires a matching fact whose domain covers every
valid step. `specialize` obtains the same typed premise at an
arbitrary permitted step, using [Lending](Lending.lean) and a supplied
encoding of that step. A static-only fact fails. This argument assumes
the operator, fixed terms, interpretation of steps and available facts.
It leaves the extraction of facts from source, proof of implementation
bodies and representation of concrete loans open.

[RankedGrid](RankedGrid.lean) reads the [Rust observations](../src/compiler/traits_tests/ranked.rs).
Each `ranked-v1` line records its index, requested and offered keys,
the sorted family slots and the checker verdict. The keys vary
the trait, type, length, flag and predicate independently. Varying
the order of the bounds and the use of a short name in the callee
gives 4,096 cases, including 128 successes. The comparison also
requires the reader to reject twelve altered transcripts.

## Entering a sequence on resume

[ResumeGuards](ResumeGuards.lean) models the test on a statement's
interval of pause sites. Normal execution enters every statement.
Reentry at a site skips intervals that exclude it. An early exit
leaves the sequence and carries its store to the enclosing context.
The store is arbitrary and can include an event log or cleanup counts.

`Sound` requires any statement with zero sites to preserve normal
execution on fallthrough. `plain_block` removes inner tests under this
condition. `compact_correct` proves that joining adjacent statements
with zero sites preserves the resulting state, starting at any site
or in normal execution. `same_sites` preserves the ordered nonempty
interval widths. `counterexample` changes the phase in a statement
incorrectly marked as having no sites. The two executions then disagree.

These results are about finite sequences with supplied statement
semantics. The classification of a child step, extraction of all sites,
loop and branch lowering, preservation of the stored program counter,
and agreement with the generated Wasm remain to be shown. For runtime
examples see [the task guide](../docs/wasm-tasks.md#inside-a-task).

## Array reads and addresses

[IndexOrder](IndexOrder.lean) treats the store as including an event trace.
Each step evaluates an index and selects a projection for that position.
A field can use a constant index. The selectors depend on the fixed
layout. An index can change the store or trap, and an invalid selection
stops the path. The model assumes that each successful index classified
as quiet preserves the store.

`split_correct` and `delayed_correct` justify keeping an address through
a quiet prefix, then copying the remaining subarray once.
`continue_correct` lifts the result to any continuation observing the
value and final store. `staged_correct`, `prefix_trap` and `prefix_resume`
justify resolving part of an address before an index call, then keeping
the view for the rest. `late_load_changes_result` and `mislabelled`
show the consequences of reading an updated cell or treating a write
as quiet.

See [the evaluation rule and cases](../docs/wasm-index.md#fixed-arrays-and-evaluation-order).
These proofs concern projections over a supplied store. The quietness
classifier, typed layouts, byte packing, address stability, actual writes,
preservation across suspension, slot reuse and translation to either
target remain separate obligations.
