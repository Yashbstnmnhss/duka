# string


<a id="string"></a>

## Contents

[find](#find)

[reverse](#reverse)

[lower](#lower)

[upper](#upper)

[repeat](#repeat)

[trim](#trim)

[trim_start](#trim_start)

[trim_end](#trim_end)

[len](#len)

[substr](#substr)

[slice](#slice)

[split](#split)

[concat](#concat)

[builder](#builder)

[Builder](#builder)

## Members

<a id="find"></a>

### `find(s: string, sub: string, from: int = 0) -> int | nil`

> Finds a substring in string (from given start index), returns its start index or nil when not found

#### Params

| Name | Type | VarArg? | Optional? | Default | Doc |
| :--- | :--- | :--- | :--- | :--- | :--- |
| `s` | `string` | *false* | *false* | *required* | - |
| `sub` | `string` | *false* | *false* | *required* | - |
| `from` | `int` | *false* | *true* | `0` | - |

#### Returns

`int | nil`<br/>

| Index | Type |
| :--- | :--- |
| 0 | `int | nil` |

<a id="reverse"></a>

### `reverse(s: string) -> string`

> Reverses string

#### Params

| Name | Type | VarArg? | Optional? | Default | Doc |
| :--- | :--- | :--- | :--- | :--- | :--- |
| `s` | `string` | *false* | *false* | *required* | - |

#### Returns

`string`<br/>

| Index | Type |
| :--- | :--- |
| 0 | `string` |

<a id="lower"></a>

### `lower(s: string) -> string`

> Return a string with all ASCII characters in lowercase

#### Params

| Name | Type | VarArg? | Optional? | Default | Doc |
| :--- | :--- | :--- | :--- | :--- | :--- |
| `s` | `string` | *false* | *false* | *required* | - |

#### Returns

`string`<br/>

| Index | Type |
| :--- | :--- |
| 0 | `string` |

<a id="upper"></a>

### `upper(s: string) -> string`

> Return a string with all ASCII characters in uppercase

#### Params

| Name | Type | VarArg? | Optional? | Default | Doc |
| :--- | :--- | :--- | :--- | :--- | :--- |
| `s` | `string` | *false* | *false* | *required* | - |

#### Returns

`string`<br/>

| Index | Type |
| :--- | :--- |
| 0 | `string` |

<a id="repeat"></a>

### `repeat(s: string, n: int, sep: string = "") -> string`

> Repeat s n times, separated by sep

#### Params

| Name | Type | VarArg? | Optional? | Default | Doc |
| :--- | :--- | :--- | :--- | :--- | :--- |
| `s` | `string` | *false* | *false* | *required* | - |
| `n` | `int` | *false* | *false* | *required* | - |
| `sep` | `string` | *false* | *true* | `""` | - |

#### Returns

`string`<br/>

| Index | Type |
| :--- | :--- |
| 0 | `string` |

<a id="trim"></a>

### `trim(s: string) -> string`

> Removes whitespace from both ends of this string and returns a new string, without modifying the original string

#### Params

| Name | Type | VarArg? | Optional? | Default | Doc |
| :--- | :--- | :--- | :--- | :--- | :--- |
| `s` | `string` | *false* | *false* | *required* | - |

#### Returns

`string`<br/>

| Index | Type |
| :--- | :--- |
| 0 | `string` |

<a id="trim_start"></a>

### `trim_start(s: string) -> string`

> Removes whitespace from start of this string and returns a new string, without modifying the original string

#### Params

| Name | Type | VarArg? | Optional? | Default | Doc |
| :--- | :--- | :--- | :--- | :--- | :--- |
| `s` | `string` | *false* | *false* | *required* | - |

#### Returns

`string`<br/>

| Index | Type |
| :--- | :--- |
| 0 | `string` |

<a id="trim_end"></a>

### `trim_end(s: string) -> string`

> Removes whitespace from end of this string and returns a new string, without modifying the original string

#### Params

| Name | Type | VarArg? | Optional? | Default | Doc |
| :--- | :--- | :--- | :--- | :--- | :--- |
| `s` | `string` | *false* | *false* | *required* | - |

#### Returns

`string`<br/>

| Index | Type |
| :--- | :--- |
| 0 | `string` |

<a id="len"></a>

### `len(s: string) -> int`

> Get length of string based on characters instead of bytes

#### Params

| Name | Type | VarArg? | Optional? | Default | Doc |
| :--- | :--- | :--- | :--- | :--- | :--- |
| `s` | `string` | *false* | *false* | *required* | - |

#### Returns

`int`<br/>

| Index | Type |
| :--- | :--- |
| 0 | `int` |

<a id="substr"></a>

### `substr(s: string, start: int, count: int = - 1) -> string`

> Returns a portion of this string, starting at the specified index and extending for a given number of characters afterwards

#### Params

| Name | Type | VarArg? | Optional? | Default | Doc |
| :--- | :--- | :--- | :--- | :--- | :--- |
| `s` | `string` | *false* | *false* | *required* | - |
| `start` | `int` | *false* | *false* | *required* | - |
| `count` | `int` | *false* | *true* | `- 1` | - |

#### Returns

`string`<br/>

| Index | Type |
| :--- | :--- |
| 0 | `string` |

<a id="slice"></a>

### `slice(s: string, start: int, end: int = #s) -> string`

> Extracts a section [start, end) of this string and returns it as a new string, without modifying the original string

#### Params

| Name | Type | VarArg? | Optional? | Default | Doc |
| :--- | :--- | :--- | :--- | :--- | :--- |
| `s` | `string` | *false* | *false* | *required* | - |
| `start` | `int` | *false* | *false* | *required* | - |
| `end` | `int` | *false* | *true* | `#s` | - |

#### Returns

`string`<br/>

| Index | Type |
| :--- | :--- |
| 0 | `string` |

<a id="split"></a>

### `split(s: string, sep: string = " ") -> array<string>`

> Splits string s by sep

#### Params

| Name | Type | VarArg? | Optional? | Default | Doc |
| :--- | :--- | :--- | :--- | :--- | :--- |
| `s` | `string` | *false* | *false* | *required* | - |
| `sep` | `string` | *false* | *true* | `" "` | - |

#### Returns

`array<string>`<br/>

| Index | Type |
| :--- | :--- |
| 0 | `array<string>` |

<a id="concat"></a>

### `concat(...vals: any) -> string`

> Concat all arguments into one string

#### Params

| Name | Type | VarArg? | Optional? | Default | Doc |
| :--- | :--- | :--- | :--- | :--- | :--- |
| `...vals` | `any` | *true* | *false* | - | - |

#### Returns

`string`<br/>

| Index | Type |
| :--- | :--- |
| 0 | `string` |

<a id="builder"></a>

### `builder() -> userdata`

> Create a builder

#### Returns

`userdata`<br/>

| Index | Type |
| :--- | :--- |
| 0 | `userdata` |

<a id="builder"></a>

### UserData `Builder:Builder`

> String builder

#### Methods

<a id="len"></a>

#### `len(self: userdata) -> int`

> Returns the current character length of the builder.

#### Params

| Name | Type | VarArg? | Optional? | Default | Doc |
| :--- | :--- | :--- | :--- | :--- | :--- |
| `self` | `userdata` | *false* | *false* | *required* | Builder |

#### Returns

`int`<br/>

| Index | Type |
| :--- | :--- |
| 0 | `int` |

<a id="tostring"></a>

#### `tostring(self: userdata) -> int`

> **Clone** a result from this builder.

#### Params

| Name | Type | VarArg? | Optional? | Default | Doc |
| :--- | :--- | :--- | :--- | :--- | :--- |
| `self` | `userdata` | *false* | *false* | *required* | Builder |

#### Returns

`int`<br/>

| Index | Type |
| :--- | :--- |
| 0 | `int` |

<a id="append"></a>

#### `append(self: userdata, ...vals: any)`

> Appends each value to the builder. Returns self for chaining.

#### Params

| Name | Type | VarArg? | Optional? | Default | Doc |
| :--- | :--- | :--- | :--- | :--- | :--- |
| `self` | `userdata` | *false* | *false* | *required* | Builder |
| `...vals` | `any` | *true* | *false* | - | - |

<a id="write"></a>

#### `write(self: userdata, ...vals: any)`

> Alias of `append`. Appends each value to the builder. Returns self for chaining.

#### Params

| Name | Type | VarArg? | Optional? | Default | Doc |
| :--- | :--- | :--- | :--- | :--- | :--- |
| `self` | `userdata` | *false* | *false* | *required* | Builder |
| `...vals` | `any` | *true* | *false* | - | - |

<a id="build"></a>

#### `build(self: userdata) -> string`

> Returns the built string and CLEARS the builder. Zero-copy (takes the underlying buffer).

#### Params

| Name | Type | VarArg? | Optional? | Default | Doc |
| :--- | :--- | :--- | :--- | :--- | :--- |
| `self` | `userdata` | *false* | *false* | *required* | Builder |

#### Returns

`string`<br/>

| Index | Type |
| :--- | :--- |
| 0 | `string` |

<a id="to_string"></a>

#### `to_string(self: userdata) -> string`

> Returns a copy of the current content WITHOUT clearing the builder.

#### Params

| Name | Type | VarArg? | Optional? | Default | Doc |
| :--- | :--- | :--- | :--- | :--- | :--- |
| `self` | `userdata` | *false* | *false* | *required* | Builder |

#### Returns

`string`<br/>

| Index | Type |
| :--- | :--- |
| 0 | `string` |

<a id="is_empty"></a>

#### `is_empty(self: userdata) -> bool`

> Returns true if the builder contains no bytes.

#### Params

| Name | Type | VarArg? | Optional? | Default | Doc |
| :--- | :--- | :--- | :--- | :--- | :--- |
| `self` | `userdata` | *false* | *false* | *required* | Builder |

#### Returns

`bool`<br/>

| Index | Type |
| :--- | :--- |
| 0 | `bool` |

<a id="clear"></a>

#### `clear(self: userdata)`

> Clears the builder's content, keeping its allocated capacity.

#### Params

| Name | Type | VarArg? | Optional? | Default | Doc |
| :--- | :--- | :--- | :--- | :--- | :--- |
| `self` | `userdata` | *false* | *false* | *required* | Builder |

<a id="reserve"></a>

#### `reserve(self: userdata, n: int)`

> Reserves capacity for at least `n` more bytes to avoid reallocations.

#### Params

| Name | Type | VarArg? | Optional? | Default | Doc |
| :--- | :--- | :--- | :--- | :--- | :--- |
| `self` | `userdata` | *false* | *false* | *required* | Builder |
| `n` | `int` | *false* | *false* | *required* | - |

#### Example

```lua
local b = string.builder()
for i = 1, 1000 do
    b:append(i, ",")
end
local s = b:build()  -- "1,2,3,...,1000,"
```

