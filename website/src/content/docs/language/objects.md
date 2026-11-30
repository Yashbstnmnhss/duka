---
title: Objects
description: object, extends, methods and metamethods.
---

`object` provides a class-like declaration over Lua tables and metatables. An
object is also a value with a checked object type, and `object` declarations
can therefore carry properties, instance methods, static methods and generics.

## Declaration

```duka
object Counter
    count: int = 0

    function init(start: int)
        self.count = start
    end

    function :inc()
        self.count = self.count + 1
    end

    function make()
        return 42
    end

    function __tostring()
        return "Counter(" .. to_string(self.count) .. ")"
    end
end

local c = Counter.new(5) -- creates an instance, then calls :init
c:inc()
Counter.make()           -- static call
```

The basic grammar is:

```duka
object <name><<type parameters>>(<header properties>)?
    extends <base>(<base arguments>)?
    <body declarations>
end
```

The `extends` clause belongs after the optional header property list and
generic parameters. Its exact declaration shape is:

```duka
object Point(x: int, y: int = 0)
end

object NamedPoint(name: string) extends Point(10)
    label: string = name
end
```

Properties in the header are also instance fields. A header property without a
default receives `nil` when no value is supplied. The header form above is
equivalent to declaring the same fields in the object body.

## Properties

```duka
object Example
    name: string = "unnamed"
    count: int

    [make_key()] = "computed"
    ["fixed"]: string = "value"
end
```

Inside an object declaration:

- `name: Type = value` declares a named property.
- `name: Type` declares a property whose default is `nil`.
- `[expression]: Type = value` declares a computed property.
- The header `object Name(a: int, b: int = 1)` is shorthand for named
  properties.

Properties are copied onto the instance. A property declared on the class is
also available as a default in the metatable chain.

## Instance and static methods

Use `function :name(...)` for an instance method. Duka adds `self` as the
receiver and a colon call is the usual way to invoke it:

```duka
object Greeter
    function :hello(name: string)
        return "Hello, " .. name
    end
end

local g = Greeter.new()
g:hello("Duka")
```

Use `function name(...)` for a static method:

```duka
object Math
    function square(x: int): int
        return x * x
    end
end

local n = Math.square(9)
```

The special name `init` and names beginning with `__` are instance operations.
An `init` method is called by the generated or custom `new` factory.
Metamethod names beginning with `__` receive the instance method receiver even
when they are written without a colon in the declaration.

## Construction

If a declaration has no user-written `init`, Duka generates one:

- For a plain object, the generated `init` accepts no explicit arguments unless
  the declaration has a generic or a base-argument form that requires one.
- For a data object, the generated `init` takes named properties as parameters.
- Properties with defaults are assigned when the corresponding argument is
  `nil`.

The generated `new` factory creates a table, sets the object metatable on it,
calls `:init(...)`, and returns the instance:

```duka
object Point(x: int, y: int = 0)
end

local p = Point.new(3)
-- p.x == 3
-- p.y == 0
```

You can define `function init(...)` to control instance initialization:

```duka
object Counter
    count: int = 0

    function init(start: int)
        self.count = start
    end
end
```

You can define `function new(...)` for a custom static factory. When `new` is
declared, Duka does not generate the standard factory.

## Inheritance

`extends` declares a base object. It uses the base object's metatable at class
level and can pass arguments to the base constructor:

```duka
object Animal(name: string)
end

object Dog(name: string) extends Animal(name)
    function :bark()
        return "woof"
    end
end
```

When Duka generates `init`, it calls the base `init` before assigning the
derived object's own properties. The base call is written with `baseArgs`:

```duka
object A
    x: int = 0
end

object B(y: int) extends A
    z: int = 0
end
```

If the derived object declares `init` itself, Duka does not automatically
generate the base call. Call the base explicitly when needed:

```duka
object B(y: int) extends A
    z: int = 0

    function init(y: int, z: int)
        super:init(y)
        self.z = z
    end
end
```

Inheritance is currently resolved within the same source file. A module cannot
use `extends` with a class imported from another module. Class identity also
includes the declaring module, so `m1.Point` and `m2.Point` are different types
even when both declare a class named `Point`.

## Extends

Use `super` inside an inherited object's instance method or constructor to
address the base class:

```duka
object Base
    function :describe()
        return "base"
    end
end

object Derived extends Base
    function :describe()
        return super:describe() .. " + derived"
    end
end
```

## Metamethods

Metamethod declarations use their Lua-style `__` names:

```duka
object Pair
    left: int
    right: int

    function __eq(other)
        return self.left == other.left and self.right == other.right
    end

    function __tostring()
        return "(" .. to_string(self.left) .. ", " .. to_string(self.right) .. ")"
    end
end
```

Common special names include `__eq`, `__tostring`, `__len`, `__index`,
`__newindex`, and arithmetic/metatable names. Metamethod declarations are
instance operations even though they are written inside the object body.

Use `instanceof(value, ObjectName)` to test whether a runtime value is an
instance of an object:

```duka
local p = Point.new(3)
instanceof(p, Point) -- true
```

## Across `require`

A class crosses a `require` as itself rather than as `any`:

```duka
-- m.duka
export object Point
    x: int
    function :len() return self.x end
end

-- elsewhere
local m = require("m")
local p = m.Point.new(7)                        -- a `Point`
local n: int = p.x                              -- checked against the field
local q: RequireType("m").Point = m.Point.new(1)
local bad: string = p.x                         -- an error
```

## `@data`

```duka
@data(frozen = true)
object Point(x: int, y: int = 0)
end
```

`@data` generates:

- `init` from named properties;
- `__eq` to compare every property;
- `__tostring` to render the object and its properties.

`frozen = true` also generates a `__newindex` that refuses assignments to
fields already set. It does not make a mutable nested value immutable.

`@data(frozen = false)` uses the same generated methods but allows normal
property assignment.

## Generics

An object can declare type parameters after its name:

```duka
object Box<T>
    value: T
end

local numbers: Box<int> = Box.new(1)
local text: Box<string> = Box.new("hello")
```

Generic calls and generic object types follow the normal generic syntax. In
an expression, write `Box.<int>.new(1)` where ambiguity with comparison syntax
requires the dot form.

See [Types](/language/types/#object-type) and
[Attributes](/language/attributes/).
