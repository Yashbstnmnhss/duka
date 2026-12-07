# ffi


<a id="ffi"></a>

> FFI (Foreign Function Interface)

```lua
ffi.cdef("int abs(int n);")
ffi.load("libc.so.6")
local ok, n = ffi.call("abs", -1)
```

Flags: `@feature(ffi)`

## Contents

[cdef](#cdef)

[refresh](#refresh)

[load](#load)

[close](#close)

[call](#call)

[get](#get)

[set](#set)

## Members

<a id="cdef"></a>

### `cdef(code: string) -> bool, ...`

> Declares the C types and functions a call reads, written the way a header writes them

Flags: `@returns(result), @effects(external, mutable)`

#### Params

| Name | Type | VarArg? | Optional? | Default | Doc |
| :--- | :--- | :--- | :--- | :--- | :--- |
| `code` | `string` | *false* | *false* | *required* | - |

#### Returns

`bool, ...`<br/>

| Index | Type |
| :--- | :--- |
| 0 | `bool` |
| - | `...` |

<a id="refresh"></a>

### `refresh() -> bool, ...`

> Looks the declared names up again, after a library was opened

Flags: `@returns(result), @effects(external, mutable)`

#### Returns

`bool, ...`<br/>

| Index | Type |
| :--- | :--- |
| 0 | `bool` |
| - | `...` |

<a id="load"></a>

### `load(path: string) -> bool, ...`

> Opens a shared library and returns the id a call can name it by

Flags: `@returns(result), @effects(external, mutable)`

#### Params

| Name | Type | VarArg? | Optional? | Default | Doc |
| :--- | :--- | :--- | :--- | :--- | :--- |
| `path` | `string` | *false* | *false* | *required* | - |

#### Returns

`bool, ...`<br/>

| Index | Type |
| :--- | :--- |
| 0 | `bool` |
| - | `...` |

<a id="close"></a>

### `close(id: int) -> bool, ...`

> Closes the library an id names, answering whether it was open

Flags: `@effects(external, mutable)`

#### Params

| Name | Type | VarArg? | Optional? | Default | Doc |
| :--- | :--- | :--- | :--- | :--- | :--- |
| `id` | `int` | *false* | *false* | *required* | - |

#### Returns

`bool, ...`<br/>

| Index | Type |
| :--- | :--- |
| 0 | `bool` |
| - | `...` |

<a id="call"></a>

### `call(name: string, ...args: any) -> bool, ...`

> Calls a declared C function with the given arguments

Flags: `@returns(result), @effects(external, nondet)`

#### Params

| Name | Type | VarArg? | Optional? | Default | Doc |
| :--- | :--- | :--- | :--- | :--- | :--- |
| `name` | `string` | *false* | *false* | *required* | - |
| `...args` | `any` | *true* | *false* | - | - |

#### Returns

`bool, ...`<br/>

| Index | Type |
| :--- | :--- |
| 0 | `bool` |
| - | `...` |

<a id="get"></a>

### `get(name: string) -> bool, ...`

> Reads a declared C variable

Flags: `@returns(result), @effects(external)`

#### Params

| Name | Type | VarArg? | Optional? | Default | Doc |
| :--- | :--- | :--- | :--- | :--- | :--- |
| `name` | `string` | *false* | *false* | *required* | - |

#### Returns

`bool, ...`<br/>

| Index | Type |
| :--- | :--- |
| 0 | `bool` |
| - | `...` |

<a id="set"></a>

### `set(name: string, value: any) -> bool, ...`

> Writes a declared C variable

Flags: `@returns(result), @effects(external, mutable)`

#### Params

| Name | Type | VarArg? | Optional? | Default | Doc |
| :--- | :--- | :--- | :--- | :--- | :--- |
| `name` | `string` | *false* | *false* | *required* | - |
| `value` | `any` | *false* | *false* | *required* | - |

#### Returns

`bool, ...`<br/>

| Index | Type |
| :--- | :--- |
| 0 | `bool` |
| - | `...` |

