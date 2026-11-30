---
title: Enums
description: enum and variants
---

Enums are table-based declarations with a checked enum type. Duka supports
four forms:

- ADT enum: named variants carrying zero or more payload values;
- Primary constants enum: a table of named scalar constants;
- Compound constants enum: a named set of typed field values;
- Bit flags enum: a primary constants enum whose values are powers of two.

All variants of an enum are declared between `enum ... end`.

## ADT enum

An ADT enum declares variants as types and as constructor functions.

```duka
enum Result<T>
    Ok(T)
    Err(string)
    Unit -- without values
end

local res = Result.Ok(123)
```

`Ok(T)` declares a variant whose payload is one value of type `T`.
`Err(string)` declares a string payload. A variant with no payload, such as
`Unit`, is a singleton-like enum variant.

Positional payloads can contain several types:

```duka
enum Message
    Move(int, int)
    Text(string)
    Quit
end

local a = Message.Move(10, 20)
local b = Message.Text("hello")
local c = Message.Quit
```

Named payload fields use braces:

```duka
enum Event
    Click { x: int, y: int }
end

local event = Event.Click({ x = 10, y = 20 })
```

The braces in `Event.Click(...)` describe the payload fields; the table passed
at runtime supplies their values.

An ADT enum can be destructured in `local`, `if`, `while` and `match`:

```duka
local Result.Ok(val) = res else
    -- ...
end
```

For a positional payload, one binding reads one payload position. Named
payload fields can also be read with table destructuring.

In `match`, use the variant name and bind its payload:

```duka
match res then
    Result.Ok(local value) -> print(value)
    Result.Err(local message) -> print(message)
    Result.Unit -> print("done")
else
    never
end
```

An ADT enum value has the enum type `Result<T>`. A specific variant can be
named with `Result.Ok`:

```duka
local ok: Result.Ok = Result.Ok(123)
```

## Primary constants enum

Add a representation type after the enum name to create scalar constants:

```duka
enum Abc: int
    A = 1
    B = 2
    C = 3
end
```

Variants without `= value` receive sequential integer values. The representation
must currently be a scalar type:

```duka
enum State: int
    Idle
    Running
    Stopped
end

State.Idle   -- 0
State.Running -- 1
State.Stopped -- 2
```

A primary constants enum is a table-like value declaration, not an enum type
for annotations. To name the table's value type, use the represented type, such
as `int`, rather than `Abc`.

Explicit values can be expressions:

```duka
enum Level: int
    Low = 1
    Medium = 2
    High = 10
end
```

Variant payload parameters are not allowed in a primary constants enum.

## Compound constants enum

```duka
enum Color(r: int = 255, g: int = 255, b: int = 255)
    Red(255, 0, 0)
    Green(0, 255, 0)
    Blue(0, 0, 255)
end
```

Give the enum an explicit parameter list to make it compound/object-like:

```duka
enum Person(first: string, last: string)
    Ada("Ada", "Lovelace")
    Grace("Grace", "Hopper")
end
```

The parser and type checker treat this form as an enum with a generated
object-shaped payload. It can be referred to by the enum name as a type:

```duka
local ada: Person = Person.Ada("Ada", "Lovelace")
ada.first -- "Ada"
ada.last  -- "Lovelace"
```

Each variant argument list creates the fields in the order declared by the enum
parameter list.

## Bit flags enum

`@flags` makes a primary constants enum use a distinct power-of-two value for
each variant:

```duka
@flags
enum Mode
    Read
    Write
    Edit
end

local flags: Mode = Mode.Read | Mode.Write

if flags.has(Mode.Edit) then
    -- ...
end
```

Only primary constants enum can be defined with `@flags`.

The generated `Mode.has(flag)` test checks whether all bits in `flag` are set:

```duka
local mode: Mode = Mode.Read | Mode.Write

mode.has(Mode.Read)  -- true
mode.has(Mode.Edit)  -- false
```

`@flags` variants cannot declare explicit values and cannot carry payload
parameters.

## Generic enums

Enums support type parameters between the name and the representation or
parameter list:

```duka
enum Option<T>
    Some(T)
    None
end

local number: Option<int> = Option.Some(1)
local text: Option<string> = Option.Some("hello")
```

Generic calls and type names follow the normal generic rules. In an expression,
use the dot form when `<` might otherwise be parsed as a comparison:

```duka
Option.<int>.Some(1)
```

## Enum, object and union

The three declarations express different shapes:

| Declaration | Main purpose | Can be used as a type |
| --- | --- | --- |
| `object` | mutable/class-like values with methods | Yes |
| ADT `enum` | mutually exclusive variant values | Yes |
| primary constants `enum` | scalar constants in a table | No |
| compound constants `enum` | named enum instances with fields | Yes |

Enums are often combined with unions and `match`:

```duka
enum State
    Ready
    Working(int)
    Failed(string)
end

function describe(state: State): string
    return match state then
        State.Ready -> "ready"
        State.Working(local progress) -> "working: " .. progress
        State.Failed(local message) -> "failed: " .. message
    else
        "unknown"
    end
end
```

See [Match](/language/match/) and [Types](/language/types/#enum-type).
