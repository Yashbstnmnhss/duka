---
title: Types
description: Annotations, nilable, unions, generics, labels, units and patterns.
---

Duka has a type system based on annotations, a **compile-time** system instead
of a checker in runtime.

## Annotations

```duka
local a: int = 1
function b(c: string): bool
    return false
end
```

You use it by adding a `:`.

An annotation is resolved in the type context, independently of runtime
expression evaluation:

```duka
type UserId = int

local id: UserId = 1
function identity<T>(value: T): T
    return value
end
```

The exact syntax of the annotation determines the shape: brackets create
tuples or array types, braces create record types, parentheses call type
functions, and `<...>` applies generic types.

## Type aliases

Use `type Name = ...` to introduce a type alias:

```duka
type MaybeInt = int?
type Point = { x: int, y: int }
type function Pair(T) = [T, T]
```

Aliases can name unions, records, tuples, objects, enums and other aliases.
They are compile-time names and do not create a runtime value.

Generic aliases apply arguments when they are referenced:

```duka
type function NonEmpty(T) = [T, ...T]
local pair: Pair(int) = [1, 2]
```

## Union type

Make one with `|`. `any` cannot sit in a union, the whole thing collapses into
a single `any`.

```duka
local a: int | string = 0
```

## Intersection type

Almost used with table-like types, it takes intersection of two given types.

```duka {3}
type A = { b: bool }
type B = { a: int }
type C = A & B -- { a: int, b: bool }
```

## Basic types

Types have many aliases:

| type      | aliases          | note                                |
| --------- | ---------------- | ----------------------------------- |
| `int`     | `integer`        |                                     |
| `float`   | `num`, `number`  | accepts `int`                       |
| `string`  | `str`            |                                     |
| `bool`    | `boolean`        |                                     |
| `table`   |                  | accepts `object`                    |
| `array`   | `list`           | `[]`                                |
| `func`    | `function`, `fn` |                                     |
| `nil`     |                  | only `nil` itself                   |
| `any`     |                  | accepts all, and is accepted by all |
| `unknown` |                  | accepts all, gives back nothing     |
| `never`   |                  | accepts nothing                     |

## `any` and `unknown`

`any` is dynamic: it stands in both directions, so a value of type `any` can be
used as anything.

`unknown` is the top type: every value is one, but nothing comes out of it
without naming it first.

```duka {4,7}
local a: any = 1
local b: int = a -- Ok

local c: unknown = 1
local d: int = c -- TypeMismatchErr
local e: int = as.<int>(c) -- Ok
```

## Special types

There are two special types both used in type-context and value-context.

- `Record`: `{ a: bool }`
  A table-like type.
    - In value-context: a table with its fields' type exactly known
    - In type-context: acts as a table **value** like what in value-context
- `Tuple`: `[string, int, ...]`
    - In value-context: an array with its items' type exactly known.
      And when the last item is `...`, it will skip checking elements after that, while when it is `...type`, it requires types of the rest elements(0 or more) all be the given `type` here.
    - In type-context: acts as an array **value** like what in value-context

## `...` in types

- In generics: `...` prefix means a vararg generic `...Ts`, it will collect all types from `f<int, float, string>()` and become a type tuple `[int, float, string]`
- In function: `...` represents **vararg** in arguments position or **multiple returns** in return annotation.
    - `...X` reads X as a type expression. A plain type such as `...int` means zero or more of that type as the open tail; a where-bound pack such as `...T` is expanded from the tuple it bound to.
    - With `...Ts` vararg generic, you can bound `...` with `...: Ts`, then types for `...` will be collected into `Ts`, and `Ts` becomes a type tuple.
    - **For return annotation**: you can expand a type tuple as current function's multiple return types
    ```duka {2}
    type A = [int, string, float, ...]
    function f(): ...A -- f() -> int, string, float, ...
    ```
    It is very useful when you need to build types of return values dynamically
- In type tuple:
    - `...type`: Requires rest elements be the exact `type`, zero or more.
    - `...`: Same as `...any`, skip checking the rest elements.

## Closure in type-context

Functions are first-class objects in value-context, also type functions in type-context.

You can directly pass a type function as a **type fn** type. `type fn() ... end` is used to define a lambda function (closure) in type-context like `fn` in value-context.

:::tips
All type function collapse into `any` when passed in value-context
:::

## With `Metatable`

`object`, `table` and `Record` (table-like type) supports to carry on its metatable's type.
Two built-in type functions `WithMetatable` `GetMetatable` provide ability to fetch or modify metatable's type for given table-like type. And built-in functions like `set_metatable` use them as return value's type.

```duka {5}
local b = {
    __len = function() return true end
}
local a = set_metatable({}, b)
-- Now a is "{} + metatable { __len: function() -> bool }"
local c: bool = #a
```

**For type-context**: you can use metamethod in type-context when a metamethod with `type fn` type is defined in that type table, evaluator will call it automatically like runtime-behaviour in type-context.

## Type modifiers

### Immutability

All types are mutable by default, but with `Readonly`, `ShallowReadonly` and `Mutable` type functions, you can change the immutability (or mutability) of a type. Here are the differnces:

- `int`: default, mutable.
- `readonly int`: created by `Readonly(int)` or `ShallowReadonly`, immutable. Former protects the type deeply (like for object itself and its properties), while latter only protects shallowly the type itself without its children.
- `mutable int`: created by `Readonly(int)`, this is useful in parameter of a function, where you require the parameter must be able to change.

### Nilability

- With `default_nonnilable = true`, all values are nonnilable in default. Write
  `type?` to mark one nilable, same as `type | nil`. Type function `Optional`.
- With `default_nonnilable = false`, everything accepts `nil` in default. Write
  `type!` to mark one nonnilable. Type function `NonNil`.

`default_nonnilable` is **true** by default.

```duka del={2}
-- default_nonnilable = true
local a: int = nil -- TypeMismatchErr
local b: int? = nil -- Ok
```

```duka del={3}
-- default_nonnilable = false
local a: int = nil -- Ok
local b: int! = nil -- TypeMismatchErr
```

### Markers

#### With `Nominal`

An nominal is a name a type carries. `Nominals.With(T, "name")` puts one on any type.

```duka del={3}
type UserId = Nominals.With(int, "user")
local a: UserId = as.<UserId>(1) -- Ok
local b: UserId = 1              -- TypeMismatchErr
```

The rendered type writes the name after the type, `int ::user::`, which is what
the language server shows and what a diagnostic prints.

- A labelled value **is** its base: `local n: int = a` is fine.
- A plain value is **not** labelled: `local u: UserId = n` is refused.
- A literal is not read as a label either. `as` is the only way to make one.

A label has no algebra: `a + a` is another `UserId`, but `a * a` is a type
error, because an id is not a quantity. If you want multiplication, you want a
unit.

#### With `Unit`

A unit is a type table: `Unit("m/s^2")` parses the text into a **unit type-context userdata**,
and `WithUnit(T, U)` puts that unit on a number. Only `int` and `float` can wear one.

```duka {1,2}
type Speed = WithUnit(float, Unit("m/s"))
type Accel = WithUnit(float, Unit("m/s^2"))
```

`Unit("...")` parses the text into a unit value, and the operators that combine
units apply to it directly, so the algebra can also be written as a type:

```duka
type Meter = Unit("m")
type Second = Unit("s")
type Speed = WithUnit(float, (Meter / Second))
type Area = WithUnit(float, (Meter ^ 2))
```

Its arithmetics are the ones dimensional analysis gives:

| operation  | rule                                                      |
| ---------- | --------------------------------------------------------- |
| `+ - % //` | both sides share the unit, the result keeps it            |
| `*` `/`    | units combine: `m * s` is `m·s`, `m / m` is dimensionless |
| `^ n`      | `n` is a constant whole number, the exponents multiply    |
| `sqrt`     | the exponents halve, an odd one is refused                |

A dimensionless result is the same type as carrying no label at all, so
`(m/s) / (m/s)` is a plain `float` and so is `speed ^ 0`.

A **literal** is dimensionless, so it can initialize a unit: `1.0` written where
`m` is wanted is `1.0 m`. A variable cannot: `local n = as.<float>(1.0)` stays
`float`, and passing it to a `Speed` parameter needs `as.<Speed>`.

```duka
local v: Speed = 1.0         -- Ok, a literal
local w = as.<Speed>(2.0) ^ 2 -- float <m^2/s^2>
```

An exponent that is not a constant is refused **when the base carries a unit**:
the result's unit would be `u^n`, and `n` is not known. Take the label off with
`as.<float>` first if that is what you meant. An exponent that carries a unit is
refused too — `m/s` to the power of `m/s` is not a quantity.

:::caution[Whole exponents only]
The unit group has integer exponents, so `m ^ 0.5` has no spelling. Use `sqrt`
for the half power; it is the same operation with a written-down rule.
:::

`abs`, `floor`, `ceil`, `round`, `clamp`, `min`, `max` and `sum` keep the unit
they were handed. String, json and io builtins do not know about units: they
read a labelled value as its base.

#### With `Pattern`

A pattern is a value constraint carried by a type. Write it after `& where()`:
`int & where(> 0 and <= 65535)` is the type of an integer in that range. `&` takes intersection of them. A pattern travels with the type and
is only read when a value meets it.

```duka
type Port = int & where(> 0 and <= 65535)
type Mail = string & where(regex("[^@]+@[^@]+"))
```

Inside the pattern you can use comparisons (`>`, `>=`, `<`, `<=`, `==`, `~=`),
ranges (`1..10`, `1..=10`), `and`, `or`, `not`, and the named constructors below.
For string, you need add a `len` or `#` before comparison operators like `where(# > 5)` when you want to apply number patterns on the length of string.

Like unit, pattern can also be defined independently as a type-context userdata.

```duka
type Pat = where(1..=10)
type Applied = int & Pat
```

There are three kinds:

| family             | constructors                                                                                                                                       |
| ------------------ | -------------------------------------------------------------------------------------------------------------------------------------------------- |
| number             | `gt, >`, `ge, >=`, `lt, <`, `le, <=`, `eq, =, (no operator)`, `ne ~=`, `0..exclusive`, `0..=inclusive`                                             |
| text               | `has`, `starts`, `ends`, `regex`, `len_gt, # >, len >`, `len_ge, # >=, len >=`, `len_lt, # <, len <`, `len_ge, # <=, len <=`, `len_eq, # =, len =` |
| array & tuple      | `forall(patterns)` (`∀`) `exists(patterns)` (`∃`)                                                                                                  |
| _all of the above_ | `a and b`, `a or b`, `not a`                                                                                                                       |

```duka {1,2} del={8}
type Port = int & where(0..65536)
type Mail = Patterns.HasPat(string, "@")

function open(p: Port): int
    return 1
end

open(70000) -- TypeMismatchErr: Expected int ∈[0, 65536), but got int
```

A pattern is checked when the value is known at compile time:

- a literal that does not satisfy it is an error;
- a value nobody wrote down — a variable, a call — is let through;
- nothing happens at runtime.

A label and a pattern compose, and the label is outside:

```duka
type Port = WithBrand(int & where(0, 65536), "port") --int ∈[0, 65536) ::port::
```

##### Affinity

## Function type

```duka
function(bool)                      -- no return
function() -> int                   -- one return value
function(...) -> ...                -- dynamic return
function(int, string, ...) -> (int, bool)  -- tuple return
```

The validation is not strict. `...`(or `...any`) isn't checked, and the parameter list may
be longer or shorter — only the **common part** is validated, See `...` section.

```duka
func(int, ...) <=> func(int, bool, string) -- OK
fn(int) <=> fn(int, bool, ...)             -- OK
```

## Object type

```duka
object A extends B
    ...
end
```

```duka
local instance: A = A.new() -- type is object
local parent: B = instance  -- upcast
```

To clarify a object type when there is an ambiguity, you can use `object Name<...>` to implicitly refer a object type `Name` with its generics (if given)

The kind of object type is `type object`.

See [objects](../objects).

## Enum type

For example, an ADT enum named `A` with two variants

```duka
enum A
    Ok(int)
    Err(string)
end
```

```duka
local variant: A = A.Ok(1)
```

To clarify an enum type when there is an ambiguity, you can use `enum Name<...>` to implicityly refer an enum type `Name` with its generics (if given)

The kind of enum type is `type enum`.

### Specific variant type

You can use a **specific type** for an ADT enum:

```duka
enum A
    Ok(int)
    Err(string)
end

local specific_ok: A.Ok = A.Ok(1)

local A.Ok(val) = specific_ok -- No `else` here
```

See [enums](../enums).

## `Self` type

Inside an object declaration or a table type (a record `{ ... }`), `Self`
names the type that encloses the annotation: the class for an object, the table
for a record. It is a type, not a value.

```duka
type Node = { value: int, next: Self? }

object Counter
    next: Self? = nil
    function :same(other: Self): bool
        return other == self
    end
    function create(): Self
        return Counter.new()
    end
end
```

- The **innermost** enclosing object or table wins: a table nested in another
  table has its own `Self`.
- In a table, `Self` makes the table recursive. A table whose field mentions
  `Self` is a recursive type, so `Node` above is a linked list.
- A function whose first parameter is `Self` is a method: `t:run()` hands it the
  table as the receiver, while `t.run(t)` passes it explicitly.
- `Self` is only a type; `Self.new()` is not supported.
- A direct reference by the type's own name is **not** a self-reference:
  `type A = { x: A }` is reported as referring to itself. Write `Self`
  instead; an explicit `rec` for a directly recursive name is not implemented
  yet.
- In an object, `Self` is the class that **declares** the member or method, not
  a derived class, and it carries the class's type arguments (`Box<int>`).

## Recursive type

A type refers itself is a recursive type.

```duka
type function List(T) = [T, Optional(List(T))]
```

## As

- [`as`](../reference/core)
  Convert into another type without any checking
    ```duka
    local d: int = c |> as.<int>
    ```
    Multiple values are supported.
- [`as_const`](../reference/core)
  Prefer to convert into literal type if possible
    ```duka
    local d = 2 |> as_const -- d: 2
    ```

## Generic

```duka
function abc<T>() end
function abc2<T>(...) end -- automatically bound with the `...` vararg

local a: array<int> = [1,2,3]
local b: table<string, bool> = { c = true }
```

Both `<` and `>` are valid tokens in an expression, so a generic call in an
expression needs a `.` prefix:

```duka
abc.<int>()
A.<string>.static()
```

### `where`

A generic list may carry constraints:

```duka
function f<T>(x: T) where T: Point, require Sized(T), type V = T
```

- `U: Point` — a subtype bound, and the body is checked against it
- `require Sized(T)` — a concept, a type-level expression read for its truth. `nil` and
  `false` fail, everything else answers
- `type V = T` — a type-level binding, `type {A, B} = T` binds more than one
- `match ... = Concept(...)` - a concept with its results

The whole list is optional, each clause is checked on its own.

### Modes

There are two modes for generics: `Fixed` (by default) and `Pack` (like vararg).

```duka
function f<Single, ...Many>()
end

f.<int, string, bool>() -- Single = int; Many = [string, bool]
```

### Behavior

There are valid behaviors:

- By default: **invariant**, the exact same type.
- `out`: **covariant**, like `array<Dog>` accepts `array<Animal>`.
- `in`: **contravariant**, like `Func<Animal>` accepts `Func<Dog>`.
- `const`: prefers to be derived as **literal type**, like `1` is derived as `1 (literal type)` instead of `int`. See `as_const` built-in function.

## Kinds

A kind is the "type of a type": it says which types a type argument may be. Kinds are written on `type function` parameters, which take types instead of values, and on its return annotation.

```duka
type function First(t: type array): type array
    return t
end

local x: First(array<int>) = [1, 2]
```

### The kinds

| kind            | written as                          | accepts                                           |
| --------------- | ----------------------------------- | ------------------------------------------------- |
| any type        | `type`                              | every type                                        |
| a type          | `int`, `MyAlias`, `array<int>`, ... | subtypes of it (a literal is its base's subtype)  |
| literal type    | `const`                             | only literal types                                |
| bounded literal | `const int`, `const string`, ...    | literal types of that base                        |
| a shape         | `type object`, `type array`, ...    | only that shape, optional slot kinds check inside |
| a type function | `type fn(...)`                      | only type functions                               |
| either          | `type array \| type record`         | any of the written kinds                          |

The shapes are `object`, `array` (or `list`), `table`, `record`, `tuple`, `union` and `pattern`:

```duka
type function OnlyArray(t: type array) return t end
type function OnlyRecord(t: type record) return t end
type function OnlyTuple(t: type tuple) return t end
```

A shape may name the kinds of its slots, checked recursively: `type array<type fn>` is an array whose element type is a type function. The element kinds are checked against every element of a tuple literal, so `type array<int>` accepts both `array<int>` and `[int]`. `type record` accepts records (`{ x: int }`), objects and tables alike -- all three carry fields.

A type function kind carries its signature **in kinds**, so a type family can take and return other families:

```duka
type function Apply(f: type fn(int) int) return f(int) end
local ok: Apply(type fn(x) x) = 1      -- Ok
local bad: Apply(type fn(x) string) = 1 -- the return kind does not match
```

A bare type is a **subset bound**, not an equality: `t: int` takes `int`, an integer literal type, and anything else that is a subtype of `int`. It is the same rule a value annotation uses.

### Checking

- An argument that is not decided -- `any`, `unknown`, a type variable, a type function that has not been applied yet -- passes every kind. Only an argument the checker knows is refused.
- A decided argument that does not fit is an error at the call site, with the kind in the message.

```duka del={6}
type function OnlyInt(t: int)
    return int
end

local a: OnlyInt(3) = 3         -- Ok, a literal is a subtype of int
local b: OnlyInt(string) = ""   -- TypeMismatchErr: argument `t` has invalid kind
```

Arithmetic inside a type function works on literal types. A parameter that will be used in arithmetic should be declared `const number` (or `const int`), so a caller passing a wide type is refused at the call rather than deep inside the body:

```duka
type function Inc(n: const number) return n + 1 end
type A = Inc(3)    -- 4
type B = Inc(int)  -- TypeMismatchErr: `int` is not a literal type
```

### Return kinds

The same spellings may be written after the colon, and then the result is checked against them. A return that is not written as a kind is only a signature: it is shown by the language server, not enforced.

```duka
type function AsArray(t: type): type array
    return t
end

type function Same(t: type): type
    return t
end
```

`AsArray(int)` is refused when it is applied (the result is `int`, not an array), while `Same` accepts any result because `type` is any kind. `const int` requires a literal result; `const` any literal.

### Rest parameter

`...` collects the remaining type arguments into a type tuple, so a function can be written over an unknown number of them:

```duka
type function Tuple(...ts): type tuple
    return ts
end
```

The name written after `...` names the tuple inside the body; a bare `...` keeps the position without naming it. The result of `Tuple(int, string)` is the type tuple `[int, string]`, which is why the return kind is `type tuple`.

:::tips
Kinds appear in the hover and completion text of a type function, so a reader sees `t: type array` instead of a row of `any`. Built-in type functions are described the same way: their declared parameter kinds are shown, not placeholders.
:::

## See also

- [Type context](/language/type-context/) — `type`, type functions, HKT
