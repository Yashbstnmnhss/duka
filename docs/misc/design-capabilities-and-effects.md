# Capabilities, effects and the unified userdata

A design note. Nothing here is implemented yet. It ties together several
threads: userdata typing, LSP support, algebraic-effect-style handlers, a
Zig-style abstract IO stream, and async.

## The one idea underneath everything

The type skeleton `Ty<L>` (`shared/src/dtype.rs:22`) is shared by two worlds:

- value world: `Type = Ty<NoExt>`
- type world: `TypeContext = Ty<TypeLeaf>` (`frontend/src/analyzer/tyval.rs:23`)

Containers like `Table`/`TypeTable` already use the same variant in both
worlds; the generic `L` decides what a slot can hold. Userdata is the one
place this symmetry is broken: the value world has a real payload plus a
metatable (`backend/src/value.rs:205-229`), while the type world has only
`Ty::UserData { name }` — a name with no metatable, no payload.

**Fix: give `Ty::UserData` a metatable slot, exactly like `TypeTable`.**

```
Ty<L>::UserData {
    name: Box<str>,
    mt: Option<Box<Ty<L>>>,     -- same shape as TypeTable's metatable
}
```

The two worlds then share one variant and remain interoperable: a value-world
userdata and its type-world projection are the same concept at two `L`s.
Nothing else is needed. In particular there is no new `caps` field and no
separate `TypeUserData` variant.

## Why the metatable is enough

`TypeTable` already has a working metamethod mechanism in the evaluator
(`frontend/src/analyzer/eval.rs:2810-2866`, `try_metamethod`). It looks up an
entry in the metatable by a key like `__mul`:

- if the entry is a live `TypeLeaf::Closure` (`:2821-2826`) or a folded
  `Type::TypeFn{id}` that can be recovered (`:2827-2839`), the evaluator
  **executes** it via `closure_of_value` + `apply_closure_with` (`:2863`)
- otherwise it is an ordinary type value and only serves as a static
  constraint

Unit already rides on this: `UnitMT = { __mul, __div, __pow }` is attached as
a metatable (`frontend/src/analyzer/builtin/builtin.duka:204-208`) and
`2m * 3s` actually calls `MulUnit` during type evaluation.

A userdata that carries `mt` gets the same behavior for free. Capabilities are
just metatable entries: a `typefn` entry gives type-evaluation-time behavior,
an ordinary entry gives a static member signature (which LSP can read). No new
dispatch mechanism is introduced.

Consequences:

- **Bang** — a "Bang handler" is a userdata whose `mt` has `__bind`,
  `__return`, `__zero`, `__while`, `__forin`, `__combine`. `Result` is one.
- **Stream** — a "stream" is a userdata whose `mt` has `read`, `write`,
  `poll_ready`, etc. A Zig-style abstract IO, structurally typed by its mt.
- **Unit** — the three scattered representations (`Units` label at
  `dtype.rs:304`, `UnitMT` closures in a TypeTable mt, `WithUnit` folding at
  `builtin/mod.rs:1050-1063`) collapse into one userdata with an mt. "Empty
  units" becomes "drop the wrapper" instead of scattered normalization.

Every one of these is "a userdata with a particular mt", one concept, one
mechanism.

## Type-constructor functions: `@view`

We need a way to *view* a table literal as a typed userdata without a new
keyword. `local a = SomeThing { ... }` collides with a function call, so use
a function with a fake body — the existing `as` / `as_const` pattern
(`backend/src/builtin/core.rs:133-156`, both `@inline(fake)`, body is
`Ok(who)`). Such a constructor gets its own attribute, `@view`:

```duka
@view
function bang<T>(t: T): Bang<T> end

local Result = bang {
    __bind = ..., __return = ..., ...
}
```

`@view` is a specialized form of `@inline(fake)` — it implies the identity
runtime body, and adds two rules specific to this class:

- runtime: identity, zero cost
- compile time: the argument `t` must be a **table literal**; its structure
  (the set of methods present) is inferred as `T`, and that `T` becomes the
  **metatable of the result userdata** `Bang<T>`. So the capability set is
  carried in the type and is the same thing the metatable mechanism reads.

### Presentation: `{ ... }` form

The name exists to make the call read as a typed construction rather than a
plain function call. The source form is a call whose argument is a table
literal, but **hints, hover, signatures and any formatter must render a
`@view` call in prefix form with braces**:

```
bang { __bind = ..., __return = ..., ... }      -- not bang({ ... })
```

This is the whole readability point of `@view`, so the presentation rule is
part of the contract, not a cosmetic extra. When the LSP shows a signature,
a hover, or a completion for such a function, or a formatter lays out source,
it uses `name { fields }` instead of `name({ fields })`. (That prefix form is
a display convention only — parsing still accepts the ordinary call; a real
`name { ... }` syntax is not introduced, since it collides with a call.)

This is the `as_const<T>(x) -> T` trick, specialized so that the inferred `T`
is attached as the result's mt rather than just returned as a plain type.

`Bang<T>` here is just the userdata-with-mt whose mt is `T` (a `TypeTable`
structure). Capability checking becomes "does `T` have `__bind` with the
right signature" — an ordinary `member_type` / unified member-provider query.

## BangDo as a handler

`Result! do ... end` is a CPS desugaring (`frontend/src/analyzer/visitors.rs:1217-1576`)
into calls on six context methods. Today it reaches no typechecker (resolved
before `TypeChecker`) and has no static validation.

With the above:

- the context expression is a userdata with mt; `bang { ... }` produces one
- desugarer/typechecker read the context's `Bang<T>` type and verify that the
  operations used in the body (`local!`, `do!`, `while!`, `return`) exist in
  `T`; missing operations become a compile error instead of a runtime one
- the six-method set stays fixed for now, but each handler declares which it
  supports by which methods it puts in its mt; extending the operation set is
  a separate later step

Single-shot, stack-contained effects (throw, state, finite nondet, reader)
are exactly monadic and fit BangDo. They do not need a real algebraic-effect
runtime.

## Async is a separate hole

The dividing line: does the continuation need to be held *outside* the VM
stack? `async` does (suspend, hand to an event loop, resume later), so it is
not monad-shaped and BangDo does not cover it.

- add a new `CoAction::Await(WaitHandle)` in `backend/src/vm/mod.rs:47`
- `NativeApi::emit` (`coroutine.rs:626`) is the hook native functions use to
  suspend the current coroutine and register it with a reactor
- scheduler main loop (`vm/mod.rs:282`): run ready coroutines, poll the
  reactor for ready handles, wake suspended coroutines writing results back
  to their `ret_slot`, block on the reactor when nothing is ready
- reactor: `mio` (IOCP/epoll/kqueue), used only for event notification, not
  as a runtime
- first primitive: timer/`sleep` (no platform IO), then file, then network

## Effects system

Effects stay a static analysis layer; the runtime does not consult them.

Groundwork first (the analysis is only as good as its inputs):

1. **Label builtins completely.** Many builtins lack `@effects` and precise
   return types. `io.open` is `returns(vararg)` (`backend/src/builtin/io.rs:240`),
   so `local f = io.open()` is `any` — every userdata mechanism is inert on
   the most common file handle. Compare `regex.compile`'s
   `returns(userdata(CompiledRegex))` (`builtin/regex.rs:139`). Mark builtin
   effects and return types across the stdlib.
2. **Fix inference propagation.** Effects are lost across `require`, generics
   and object methods. Make propagation reliable.
3. **diverge is undecidable** (the user's "NP" point): do not attempt precise
   inference. Emit conservative warnings for obvious cases (`while true`
   without break, builtins marked `@effects(diverge)` like `os.exit`), warning
   not error, never blocking compilation.

Then the type-system work (shared with the Zig-style interface thread):

4. **Parameterized effects — atoms stay fixed.** The six atoms (`Effect`,
   `shared/src/effects.rs:5-14`: Mutable, External, Throw, Diverge, Nondet,
   Control) are the stable, atomic building blocks. They do not change and no
   new atoms are added. What is missing is parameters *within* an atom: an
   effect can carry a finer sub-category or a bool flag (e.g. `external` with
   `io`/`net`, `nondet` with a "bounded" flag). `EffectSet { yes: u8, no: u8 }`
   (`:58-62`) is a pure bitflag with nowhere to hold such data, so extend it
   with a side table of parameters keyed by the atom — keeping the bitflag and
   the six atoms exactly as they are. Denial/permission logic keeps working on
   the atoms; parameters refine them without changing their identity.
5. **Effects in the type system / effect polymorphism**: effects currently
   only sit on `FunctionType.effects`; higher-order functions cannot abstract
   over effects. This is the same work as structured interfaces
   (step "shared member provider" below).
6. **Handlers**: single-shot effects discharge through BangDo handlers;
   async does not (it goes through the Await hole).

## Operations: metamethod form, continuation-dependent dispatch

An effect in koka is a named set of *operations* (`throw` has `throw(e)`;
`state` has `get`/`put`), and a handler handles an effect by implementing its
operations. The effect↔handler link is therefore by operation name. Duka gets
the same link for free from the unified userdata's `mt`:

- an **effect** is a userdata whose `mt` declares its operations
- a **handler** is a userdata whose `mt` implements those operations
- at the type level a `typefn` entry in `mt` runs during type evaluation —
  exactly the `UnitMT.__mul` mechanism (`builtin.duka:204-208`,
  `eval.rs:2810-2866`) — so effect discharge can be *computed* there

So metamethod is the right **representation** of an operation (and of its type
level behavior). But representation is not dispatch. A metamethod call binds
its receiver statically (`obj:__throw(e)`), which cannot find "the nearest
handler" the way koka's dynamic operation dispatch does. Which dispatch is
needed depends on the continuation:

- **single-shot / monadic (the BangDo route):** the handler is fixed at the
  BangDo context; there is no dynamic "nearest handler" search. The effect is
  propagated by types (`@effects`) and discharged at the `__bind` thunk
  boundary. Metamethod supplies the operation's name and implementation shape;
  no runtime handler stack is needed.
- **async / multi-shot:** the continuation must be captured and resumed (held
  by the reactor / invoked more than once), which a plain method call cannot
  express. This needs a runtime handler stack plus `CoAction::Perform` (the
  same hole as `Await`): an operation call reads the top handler, calls it via
  `protected_call`, and hands it the continuation.

So it is not "all metamethod" and not "all handler stack": metamethod is the
uniform *form*, single-shot effects dispatch statically through BangDo, and
only async/multi-shot use the runtime handler stack. This matches the earlier
decision (single-shot → BangDo, async → hole).

### How a handler is implemented (concrete)

A handler is a userdata whose `mt` holds the operation implementations — the
same `Ty::UserData{name, mt}`, no new structure.

**Single-shot: the continuation is the ordinary call stack, never captured.**
`desugar_bang_do` (`visitors.rs:1217`) turns `X! do ... end` into calls on the
context (`__bind` etc.). An operation inside the body is just a method call on
that statically-known context:

```
throw(e) =>
  1. take the BangDo context (statically known — X), read its mt
  2. protected_call (`coroutine.rs:2579`) the __throw entry
  3. the method's return IS the single resume:
     - normal return  -> value is the operation's result, execution continues
     - short-circuit  -> __bind ends the do block, no resume
```

Both pieces already exist: the desugarer and `protected_call`. Zero VM change.
There is no continuation object and no `CoState` copy — the continuation is the
live `frames`/`stack`, so resume is just "the call returns".

**Async: the continuation must be explicit because the stack unwinds while
waiting.**
```
await(handle) =>
  1. find the async handler from the coroutine's handler stack
  2. emit CoAction::Await(handle) (new variant in `vm/mod.rs:47`)
  3. scheduler (`vm/mod.rs:282`) sets the coroutine Suspended and parks its
     CoState (the continuation) on the reactor's wait handle
  4. reactor.poll() ready -> write result to ret_slot, status Ready, resume
```
The continuation here is the whole parked `CoState` (`coroutine.rs:191-211`),
stored once and resumed once — O(1), no copy, so no upvalue deep-copy.

**Handler stack location:** single-shot needs none (context is static).
For dynamic operations, add a `Vec<RuntimeValue>` of handler userdata to
`CoState`; push on entering `X! do`, pop on exit; an operation reads the top.

### Feature gate (the language feature system, not cargo)

Effects are gated by Duka's own language feature system in `shared/src/features.rs`,
not by a cargo feature. A project opts in with `[kao] features = ["effects"]`
(or whatever the config key is); builtins declare `@feature(effects)` and the
analyzer and runtime both consult `features::is_enabled` (`features.rs:80`) /
`builtin_available` (`:89`) so a feature the project turns off is absent in
both places, not just one. Note `effects` is already used as a feature name by
the effect type-functions (`frontend/analyzer/builtin/mod.rs:1101+`) but is not
yet listed in `FEATURES` (`features.rs:24-70`) — register it there when gating
the rest.

Gate the effect analysis, the BangDo desugar/operation hooks, `CoAction::Await`
and the reactor on `features::is_enabled("effects", cfg)` at analysis time and
the matching registration path at runtime. When off, `@effects` annotations are
inert, operation calls are unavailable, and the VM behaves exactly as today.
This is a project-level, semantic opt-in — a source file compiled without the
feature simply cannot use effects — rather than a compile-time Rust switch.

## How BangDo discharges effects

This is currently absent: `desugar_bang_do` (`visitors.rs:1217`) runs before
`TypeChecker`, so the checker never sees the BangDo node — only the resulting
`Do` plus `__bind` / `__return` calls. The six bang builtins
(`core.rs:53-129`) carry no `@effects` at all. So a `Result! do ... end`
neither carries nor discharges any effect today.

Which effects a handler can discharge depends on whether the continuation is
stack-contained:

| effect | handler can discharge? |
|---|---|
| `throw`, `state`, finite `nondet`, `reader` | yes — monadic, stack-contained |
| `mutable` | no — a capability, not an event; report/permission, not eliminated |
| `diverge` | no — warning only |
| `external` (sync) | yes; (async) no — goes through Await |
| `async` | no — continuation is held by the reactor |
| `control` | no — VM-level non-local jump |

Mechanism (both stages are implemented together):

**Stage 1 — propagate.** Give the six bang builtins (`__bind`, `__return`,
`__zero`, `__while`, `__forin`, `__combine`) appropriate `@effects` so an
effect inside a BangDo body is not silently dropped at the desugared calls.
Without this, effect flow through a do-block is broken even before discharge.

**Stage 2 — discharge at the thunk boundary, not by deleting afterwards.**
This is the crucial detail. The collector chain is:

1. each function body pushes an `EffectSet` onto `eff_collect`
   (`typechecker.rs:3397-3405`, root from `effect_root`)
2. a call merges the callee's effects into the current body with
   `merge_callee_fn_effects` (`:2018`, `set.with(atom)` at `:2027`)
3. on body exit the collector is popped into `collected_effects[body_span]`
   (`:3414`) and merged into the signature by `resolve_effects` (`:2066`)

`desugar_bang_do` wraps the body statements in **thunk closures**
(`visitors.rs:1221-1558`, the `rets`/`tails` continuations). A thunk is a normal
function body and therefore already has its **own** `eff_collect` frame — so
effect collection already breaks at the BangDo boundary. The only path by which
an effect climbs back out is `__bind` / `__combine` *calling* that thunk:
`merge_callee_fn_effects` would fold the thunk's effects into the enclosing
function.

So discharge happens **there**: when typing the `__bind`/`__combine` calls,
their continuation thunk's effects are intercepted before being merged. For
each atom the handler declares it handles (declared in the context `Bang<T>`'s
metatable — see "Operations" below for how that declaration is expressed),
that atom is dropped; the remaining atoms merge normally. Nothing is "deleted
later" from a signature — the effect simply never propagates out of the
handler region:

```
function f(): R!throw ... end
Result! do  f()  end        -- Result's mt declares handles(throw)
        => f()'s throw lands in the thunk's collector, is dropped at __bind,
           so the enclosing body never records `throw`
```

Only declared atoms are dropped; the rest still propagate. `async` never
reaches this rule — its continuation is held by the reactor, not a thunk
called by `__bind`.

`desugar_bang_do` leaves a marker on the generated `Do` node naming the
context's `Bang<T>` type, so the checker knows which handler's metatable to
read. The pipeline order stays intact (desugar before TypeChecker); the marker
and the special `__bind`/`__combine` typing are the only new pieces.

## Shared member provider (the cross-cutting prerequisite)

Today member resolution is split into unrelated branches:

- object: `typechecker.rs:4032-4096` (`class_member_owner`, `find_method`)
- userdata: `typechecker.rs:4073-4083` (`env.userdata_types.get`)
- type table: `Type::field` at `dtype.rs:1796-1812`

And LSP has no `userdata_members` helper at all: `record_members`
(`convert.rs:663-689`) ignores `Type::UserData`, so userdata member completion
returns nothing; hover only ever prints `f: File`, and builtin userdata hover
lists method names with no signatures (`docs.rs:400-413`).

Extract one **member provider** over a type's structure (fields + methods,
static vs instance) and make both the checker and LSP consume it. This is the
prerequisite for structured interfaces, for Bang/Stream capability checks,
and for fixing userdata LSP in one place.

Userdata LSP fixes (independent, low risk, do first):

- annotate `io.open` as `returns(userdata(File))`
- add `userdata_members(ud_name)` reading `analysis.scope.userdata_types`;
  use it in completion (`backend.rs:1836`) and hover
- let `Type::field` / `path_resolved` see through userdata
- record spans for userdata methods to enable goto-def

## LSP: virtual-file goto and inlay hints for attributes/effects

The LSP already has a virtual-file pipeline (`lsp/src/declared.rs`):
builtin metadata is rendered into synthetic Duka declaration text under the
`duka-virtual` scheme (`declared.rs:15`), keyed by a `name -> (uri, line)` table
(`locate`, `:461`). The extension serves the text through a custom request
(`client.js:32-42`, `main.rs:25-29`);goto lands by returning a `Location` whose
`uri` is the virtual one (`backend.rs:1075-1086`). Metadata is compiled into the
binary, so this works on a user machine with no Rust source present — goto must
use this route, never a fixed line in `shared/src/*.rs`.

Three additions, all LSP-only (no compiler changes):

1. **Virtual-file goto for attributes and effects.** Add two generated files,
   `attributes.duka` and `effects.duka`, to `declared.rs::FILES` (`:374`):
   iterate `duka_lib::duka_shared::attributes::ATTRIBUTES` (`attributes.rs:480`)
   and `EFFECT_ATOMS` (`effects.rs:16`), each written on its own line via the
   existing `Writer` (`:45-114`). Use **namespaced keys** in `line_of` —
   `@<name>` for attributes, `effect:<name>` for effects — so a user variable
   named `throw` or `effects` is not hijacked. In `goto_definition_body`
   (`backend.rs:1068-1087`), before the generic `declared::locate` call: if the
   previous token is `TokenKind::At`, look up `@name`; if the ident is inside
   an `@effects(...)` group and `Effect::parse(name).is_some()`, look up
   `effect:name`. Extract the context check into a pure helper and unit-test it
   in `declared.rs`, following `a_builtin_member_is_found_by_the_path_it_is_written_with`
   (`backend.rs:7448`). No extension change needed: the content provider is
   registered for the whole `duka-virtual` scheme.

2. **Inlay hints for effects at call sites** (`backend.rs:428-653`,
   `inlay_hints_for`). Show the callee's effects after the call:

     ```duka
     reads()   @effects(external)      -- hint after the closing paren
     ```

   Reuse the parameter-name hint's call scan (Ident + optional `.<T>` + LParen +
   depth walk, `:506-628`); resolve the callee exactly as `hover_body` does
   (`backend.rs:1358-1370` plus member/builtin paths); take
   `as_function(symbol.ty).effects` (`backend.rs:3211`) or the builtin
   signature's effects; format with `docs::effects_suffix` (`docs.rs:295`);
   skip the empty set. Position at the closing `)`'s `.end` via
   `LineIndex::position`; `kind: TYPE`, `padding_left: true`, no resolve. Show
   **declared** effects only — a per-call "what this call actually triggered"
   table would need new typechecker metadata (`effects` are collected by body
   span, `typechecker.rs:3414`, not per call) and is not worth it yet. Add pure
   tests via `analyze()` + `inlay_hints_for` (pattern at `backend.rs:4691`): a
   `@effects(external)` call produces the hint, a quiet function does not.

3. **Hover for effect atoms.** Currently `throw` in `@effects(deny(throw))`
   gets only attribute colour and a generic hover. After the attribute-hover
   branch (`backend.rs:1244-1248`), detect an effect-atom context and render an
   effect card (short prose, name, which atoms exist). Reuses `Effect::name()`
   and the `docs` renderer; complements (1) and (2) on the same metadata.

## Implementation order

Everything from step 5 on (the full effect system — analysis, BangDo discharge,
operation dispatch, async) is behind the opt-in Duka language feature `effects`
(`shared/src/features.rs`), not a cargo feature; steps 1–4 are not gated. Order
within the gated part: inference first (it is what makes the system usable),
then discharge, then operation dispatch, then async.

1. Userdata LSP + precise builtin annotations (independent bug fixes, no
   dependencies — do first).
2. `Ty::UserData` gains `mt: Option<Box<Ty<L>>>`; value-world projection keeps
   the real payload external. Verify unit still works and becomes simpler.
3. `@view` generic type constructor (`bang<T>`, `stream<T>`) and the
   `{ ... }` presentation rule in hints/formatter.
4. Shared member provider; route checker and LSP through it.
5. Effect annotation completeness, inference fixes, diverge warnings.
6. Effect parameterization + structured interfaces + effect polymorphism.
7. BangDo static validation via `Bang<T>` handler type.
8. Async: `CoAction::Await` + reactor + timer, then file, then network.

## Key files

- `shared/src/dtype.rs` — `Ty<L>`, `UserData`, `Table`, `TypeTable`, `Brand`
- `shared/src/effects.rs` — `Effect`, `EffectSet`
- `frontend/src/analyzer/tyval.rs` — `TypeLeaf`, `TypeContext`, `TypeValue`,
  collapse/lift
- `frontend/src/analyzer/eval.rs` — `try_metamethod`, `closure_of_value`,
  `call_rust`, `to_type`
- `frontend/src/analyzer/visitors.rs` — `desugar_bang_do`
- `frontend/src/analyzer/typechecker.rs` — `member_type`, `member_call`,
  effect propagation
- `frontend/src/analyzer/mod.rs` — `userdata_types`, `type_values`
- `backend/src/builtin/core.rs` — `@inline(fake)`, result protocol, bang
  builtins
- `backend/src/builtin/io.rs` — file/stream userdata, missing annotations
- `backend/src/value.rs` — value-world `UserData { payload, metatable }`
- `backend/src/vm/mod.rs` / `coroutine.rs` — scheduler, `CoAction`, `NativeApi`
- `lsp/src/backend.rs`, `lsp/src/docs.rs`, `lsp/src/convert.rs` — completion,
  hover, member rendering
