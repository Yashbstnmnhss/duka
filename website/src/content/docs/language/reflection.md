---
title: Static reflection
description: Inspect a Duka type at compile time with reflect.of.
---

`reflect.of.<T>()` describes a type as a table literal during compilation. It
does not inspect a runtime value or add a runtime reflection call.

```duka
type Point = { x: float, y: float }

local info = reflect.of.<Point>()
print(info.kind)       -- "record"
print(info.fields.x.kind) -- "float"
```

The call takes exactly one type argument and no value arguments. Its result has
the same fields for every type:

| Field | Contents |
| --- | --- |
| `kind` | A string naming the type kind, such as `"int"`, `"record"`, `"enum"`, `"union"`, or `"function"`. |
| `nilable` | Whether the type accepts `nil`. |
| `args` | Descriptions of component types. For a table, this contains its key and value types when known; for a function, its parameter types followed by its return types. |
| `fields` | A table mapping record field names to their type descriptions. |
| `variants` | Enum variant names when reflecting a specific enum variant; otherwise an empty array. |
| `marks` | Labels and pattern marks attached to the type. |
| `value` | The value of a literal type; `nil` for types without a literal value. |

For example, literal types preserve their value and nilability is reported
separately:

```duka
type Port = 8080
local port_info = reflect.of.<Port>()
assert(port_info.kind == "literal")
assert(port_info.value == 8080)

local maybe_info = reflect.of.<string?>()
assert(maybe_info.kind == "string")
assert(maybe_info.nilable)
```

Nested component types use the same description shape. For example, union
members and array element types appear in `args`, while record member types
appear under `fields`. `fields`, `args`, `variants`, and `marks` are present
even when empty.

Descriptions are bounded to avoid unbounded expansion of recursive types;
components deeper than the supported nesting limit are represented as
`"never"`.

The builtin is gated by the `type-reflect` feature. See [Config](config/) for
project feature settings.
