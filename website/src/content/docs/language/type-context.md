---
title: Type context
description: The second context, where types are values.
---

## Two contexts

- **type-context**: statements & expressions that start with the `type` keyword
- **value-context**: normal code

In type-context types are treated as values (at compile time). Everything is
**erased** before compiling into bytecode.

```duka
type Value = int

type function Nullable(who)
    return who | nil
end

type ValueWithNil = Nullable(Value) -- int|nil
```

A type function is like TypeScript's util type, one argument, returns a type.

:::note
Generics `<...>` are not allowed in duka's type aliases because in type-context types are first-class values, so "type arguments" are defined in `(...)` for "type functions" like values in value-context. So if you need a type alias with generic, use type function instead.

However, there exists a little difference between type aliases with generics and type functions: normal type functions are opaque, while type aliases are transparent. To reach the same effects, you can use **inline type function** to define a type function which isn't a black box anymore.

```duka
type function List(T) = [T, List(T)?]
```

:::

## Brackets in a type position

Each bracket means one thing, everywhere a type is written:

- `<>` applies a generic: `array<int>`, `table<string, int>`, `MyGeneric<T>`.
  `<>` is not limited to built-in containers. A `<` is read as generic
  application when a matching `>` closes it; otherwise it stays a comparison,
  as in `if pat < #values then`.
- `()` calls a type function and computes a type: `Nullable(int)`,
  `Keys(Point)`. A parenthesized expression can be used wherever a type
  expression is expected.
- `[]` is a tuple/list of types: `[int, string]`. A `...X` inside it expands a
  tuple's members into slots, an array's element type into a tail, and any
  other type into zero or more of that type (`[int, ...int]`). A bare `...`
  leaves the tail unchecked.
- `{}` is a record (a type table): `{ x: int, y: string }`. Fields keep their
  names and can be read back with `Keys(T)`.
- `&` attaches a pattern to a type: `type Port = int & (> 0 and <= 65535)`.
  The left side is the base type, the right side is a predicate over values of
  that type; `and`, `or`, `not`, ranges and the named pattern constructors are
  available there.

`...X` follows the same rules in a tuple, a parameter list and a return list:
X is a type expression, and a builtin type name such as `...int` means zero or
more of that type.

## Parameter kinds

A parameter of a type function is a type, and it may say which **kinds** it takes. Written with no kind, it takes any type.

```duka
type function First(t: type array): type array
    return t
end

type function OnlyInt(t: int)        -- a subtype of int
    return int
end

type function Literal(n: const int)  -- a literal int
    return n
end
```

- `type` takes any type, the way `any` takes any value.
- A bare type (`int`, `MyAlias`, `array<int>`) is a **subset bound**: the argument must be a subtype of it.
- `const` asks for a literal type, `const int` for a literal of that base.
- `type <shape>` asks for a shape: `object`, `array` (or `list`), `table`, `record`, `tuple`, `union` or `pattern`, with optional slot kinds like `type array<type fn>`.
- `type fn(...)` asks for a type function.
- `K1 | K2` takes either kind.

A parameter whose argument is not decided yet -- `any`, `unknown`, a type variable -- passes every kind; only a decided argument that does not fit is refused.

The return annotation takes the same spellings, and then the result is checked against it: `: type array` refuses a function that answers `int`, while `: type` accepts anything. A plain type written there (`: int`) is only a signature, shown by the language server but not enforced.

See [kinds](./types.md#kinds) for the whole list and the examples.

### Default values

A trailing parameter can have a default type, written the same way as a
[generic default](../types.md#generics). It is used when the caller leaves that
argument out:

```duka
type function WithName(t: type, name: type = string)
    return name
end

type A = WithName(int)        -- string
type B = WithName(int, int)   -- int
```

A default may refer to earlier parameters (`type function Wrap(t: type, inner: type = t?)`),
and defaults must form a contiguous suffix: a required parameter cannot follow one
with a default. The default is a type expression, resolved when the type function is
applied — not a runtime value.

## Interaction between the two contexts

- type-context -> value-context: by [annotation](/language/types/#annotations) for checking proposal, or by `reify.<type_expr>()` for reification proposal.
- value-context -> type-context: by `type(expr)`

```duka
local a = 0
type B = type(a) -- int
```

```duka
type Num = 123
local b = reify.<Num>() -- b = 123
```

When `reify` gets a literal type, it will turn the type into value directly. When it gets a complex or type with patterns, `reify` will generate a **validator** function for given type.

```duka
type Union = 0 | 1
local is_zero_or_one = reify.<Union>() -- function(any) -> bool
```

## Expressions

Almost the same as value-context, with a few specials. An anonymous type
function is `type function() ... end` or `type fn() ...`, which is what enables
**HKT** (higher kinded types).

:::note
`type function` and `function type` are two different things, the former is a callable type in type context, while the latter is an exact type representing a function signature.
:::

## Statements

Only `for` (numeric & generic), `while`, `if`, `match` and variable definitions
& assignments are allowed here.

:::caution[Known Issues]
`break` and `continue` with **label** are not supported yet in type-context.
:::

:::note
Unlike functions in value-context, functions in type-context cannot return multiple values directly like `type fn() -> (A, B, C)`.

However, you can still use `Tuple` (like `[int, string]`) to simulate it, that's how `return` and `break` with multiple expressions work in type-context.
:::

### Loops

A loop runs at most 1000 times.

### Match

`match` in type-context has one more pattern — **TypePattern**, which infers a
type from a shape:

```duka
type A = array<int>

type function InferItem(who)
    return match who then
        array(local U) -> U;
    else
        return never
    end
end

type B = InferItem(A) -- int
```

That works for user-defined type functions too:

```duka
type function C(a)
    if a == int then
        return string
    else
        return a
    end
end

type function Infer(who)
    return match who then
        C(local U) -> U;
    else
        return never
    end
end

type D = C(int)  -- string
type A = Infer(D) -- int
type B = Infer(string) -- never
```

For basic types the infer system just takes the generic arguments. For
user-defined ones it **looks up** a cache table by the given type's hidden tag
and the pattern name.

Other supported patterns: constant, compound, guard, not, bind.

## Concepts

Concepts are type function whose result will be interpreted as boolean value to get `true` or `false`. A normal type function can be used as a concept, depend on its return value's [truthiness](../expressions#truthiness).

You can mark a type function by `@concept` attribute.

### `where`

Concept type function can be applied in `where` clause. It will try to call this type function and pass the type checking if all concepts returned `true` in truthiness. See [here](../functions#parameters--returns)

### `provide`

The pseudo function `provide(...)` can attach a constraint to a type parameter in current type function, similar to `ensure ...` return annotation in value-context function.

```duka
@concept
type function Abc(t)
    provide(NonNil(t))
end
```

By providing concepts as constraints to certain type parameter, the type checker will memorize them and provide a better checking for type correctness.

If you want to let a concept returns reason message when it failed, you can call pseudo function `fail(...)` in it.

```duka
@concept
type function Integral(t)
    if t == int or t == float then return true end
    fail("Only accepts int or float")
end
```

You can return values from concepts when it succeed, and use `match` clause with destructuring in where clauses side to get its results (if succeed).

```duka
function add<T>(who: T, other: T): R
    where match [O, R] = Addable(T),
          require SameAs(T, O)
    --...
end
```

## See also

- [types](../types) - which are seen as literals in type context
- [type-context](../reference/type-context/) — the standard library side for type context

```

```
