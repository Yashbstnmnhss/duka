# io


<a id="io"></a>

> File and stream I/O

```lua
local ok, f = io.open("a.txt", "w")
if ok then 
    f:write("hello") 
end
```

Flags: `@feature(platform)`

## Contents

[open](#open)

[tmp_file](#tmp_file)

[iotype](#iotype)

[IOOut](#ioout)

[IOIn](#ioin)

[File](#file)

[stdout](#stdout)

[stderr](#stderr)

[stdin](#stdin)

## Members

<a id="open"></a>

### `open(path: string, mode: string = "r") -> bool, userdata File`

> Opens the file `path` with `mode` ("r", "w", "a", "r+", "w+", "a+", optionally with a "b" suffix)

Flags: `@returns(result), @effects(external, io)`

#### Params

| Name | Type | VarArg? | Optional? | Default | Doc |
| :--- | :--- | :--- | :--- | :--- | :--- |
| `path` | `string` | *false* | *false* | *required* | - |
| `mode` | `string` | *false* | *true* | `"r"` | - |

#### Returns

`bool, userdata File`<br/>

| Index | Type |
| :--- | :--- |
| 0 | `bool` |
| 1 | `userdata File` |

<a id="tmp_file"></a>

### `tmp_file() -> ...`

> Creates and opens a unique temporary file for reading and writing

Flags: `@returns(result), @effects(external)`

#### Returns

`...`<br/>

| Index | Type |
| :--- | :--- |
| - | `...` |

<a id="iotype"></a>

### `iotype(v: any) -> FileType | nil`

> Returns "file" if `v` is an open file handle, "closed file" if it is closed, otherwise nil

#### Params

| Name | Type | VarArg? | Optional? | Default | Doc |
| :--- | :--- | :--- | :--- | :--- | :--- |
| `v` | `any` | *false* | *false* | *required* | - |

#### Returns

`FileType | nil`<br/>

| Index | Type |
| :--- | :--- |
| 0 | `FileType | nil` |

<a id="ioout"></a>

### UserData `IOOut:IOOut`

#### Methods

<a id="write"></a>

#### `write(self: userdata IOOut, ...vals: any) -> ...`

> Write content to this stream; nil is written as "nil". Returns [true, count] on success, [false, msg] on error

Flags: `@returns(result), @effects(external)`

#### Params

| Name | Type | VarArg? | Optional? | Default | Doc |
| :--- | :--- | :--- | :--- | :--- | :--- |
| `self` | `userdata IOOut` | *false* | *false* | *required* | IOOut |
| `...vals` | `any` | *true* | *false* | - | - |

#### Returns

`...`<br/>

| Index | Type |
| :--- | :--- |
| - | `...` |

<a id="flush"></a>

#### `flush(self: userdata IOOut) -> ...`

> Flush content to this stream

Flags: `@returns(result), @effects(external)`

#### Params

| Name | Type | VarArg? | Optional? | Default | Doc |
| :--- | :--- | :--- | :--- | :--- | :--- |
| `self` | `userdata IOOut` | *false* | *false* | *required* | IOOut |

#### Returns

`...`<br/>

| Index | Type |
| :--- | :--- |
| - | `...` |

<a id="ioin"></a>

### UserData `IOIn:IOIn`

#### Methods

<a id="read"></a>

#### `read(self: userdata IOIn, ...what: any) -> ...`

> Reads from standard input. With no argument reads one line; with an integer reads that many bytes; with a string uses a format: "a" reads all, "l"/"L" reads a line, "n" reads a number. Returns [true, data] on success, [true, nil] at end of input, [false, msg] on error

Flags: `@returns(result), @effects(external)`

#### Params

| Name | Type | VarArg? | Optional? | Default | Doc |
| :--- | :--- | :--- | :--- | :--- | :--- |
| `self` | `userdata IOIn` | *false* | *false* | *required* | IOIn |
| `...what` | `any` | *true* | *false* | - | - |

#### Returns

`...`<br/>

| Index | Type |
| :--- | :--- |
| - | `...` |

<a id="lines"></a>

#### `lines(self: userdata IOIn) -> ...`

> Returns an iterator that yields one line from standard input per iteration

Flags: `@returns(result), @effects(external)`

#### Params

| Name | Type | VarArg? | Optional? | Default | Doc |
| :--- | :--- | :--- | :--- | :--- | :--- |
| `self` | `userdata IOIn` | *false* | *false* | *required* | IOIn |

#### Returns

`...`<br/>

| Index | Type |
| :--- | :--- |
| - | `...` |

<a id="file"></a>

### UserData `File:File`

> An open file handle

#### Methods

<a id="close"></a>

#### `close(self: userdata File) -> ...`

> Closes the file

Flags: `@returns(result), @effects(external)`

#### Params

| Name | Type | VarArg? | Optional? | Default | Doc |
| :--- | :--- | :--- | :--- | :--- | :--- |
| `self` | `userdata File` | *false* | *false* | *required* | File |

#### Returns

`...`<br/>

| Index | Type |
| :--- | :--- |
| - | `...` |

<a id="is_open"></a>

#### `is_open(self: userdata) -> bool`

> Returns whether the file handle is still open

#### Params

| Name | Type | VarArg? | Optional? | Default | Doc |
| :--- | :--- | :--- | :--- | :--- | :--- |
| `self` | `userdata` | *false* | *false* | *required* | File |

#### Returns

`bool`<br/>

| Index | Type |
| :--- | :--- |
| 0 | `bool` |

<a id="read"></a>

#### `read(self: userdata File, ...what: any) -> ...`

> Reads from the file. With no argument reads one line; with an integer reads that many bytes; with a string uses a format: "a" reads all, "l"/"L" reads a line, "n" reads a number. Returns [true, data] on success, [true, nil] at end of file, [false, msg] on error

Flags: `@returns(result), @effects(external)`

#### Params

| Name | Type | VarArg? | Optional? | Default | Doc |
| :--- | :--- | :--- | :--- | :--- | :--- |
| `self` | `userdata File` | *false* | *false* | *required* | File |
| `...what` | `any` | *true* | *false* | - | - |

#### Returns

`...`<br/>

| Index | Type |
| :--- | :--- |
| - | `...` |

<a id="write"></a>

#### `write(self: userdata File, ...data: any) -> ...`

> Writes each argument as a string to the file; nil is written as "nil". Returns [true, count] on success, [false, msg] on error

Flags: `@returns(result), @effects(external)`

#### Params

| Name | Type | VarArg? | Optional? | Default | Doc |
| :--- | :--- | :--- | :--- | :--- | :--- |
| `self` | `userdata File` | *false* | *false* | *required* | File |
| `...data` | `any` | *true* | *false* | - | - |

#### Returns

`...`<br/>

| Index | Type |
| :--- | :--- |
| - | `...` |

<a id="seek"></a>

#### `seek(self: userdata File, whence: "cur" | "set" | "end" = "cur", offset: int = 0) -> ...`

> Sets and gets the file position; `whence` is "set", "cur" or "end". Returns [true, pos] on success, [false, msg] on error

Flags: `@returns(result), @effects(external)`

#### Params

| Name | Type | VarArg? | Optional? | Default | Doc |
| :--- | :--- | :--- | :--- | :--- | :--- |
| `self` | `userdata File` | *false* | *false* | *required* | File |
| `whence` | `"cur" | "set" | "end"` | *false* | *true* | `"cur"` | - |
| `offset` | `int` | *false* | *true* | `0` | - |

#### Returns

`...`<br/>

| Index | Type |
| :--- | :--- |
| - | `...` |

<a id="flush"></a>

#### `flush(self: userdata File) -> ...`

> Flushes any buffered data to the file

Flags: `@returns(result), @effects(external)`

#### Params

| Name | Type | VarArg? | Optional? | Default | Doc |
| :--- | :--- | :--- | :--- | :--- | :--- |
| `self` | `userdata File` | *false* | *false* | *required* | File |

#### Returns

`...`<br/>

| Index | Type |
| :--- | :--- |
| - | `...` |

<a id="lines"></a>

#### `lines(self: userdata) -> ...`

> Returns an iterator that yields one line per iteration

Flags: `@returns(iterator), @effects(external)`

#### Params

| Name | Type | VarArg? | Optional? | Default | Doc |
| :--- | :--- | :--- | :--- | :--- | :--- |
| `self` | `userdata` | *false* | *false* | *required* | File |

#### Returns

`...`<br/>

| Index | Type |
| :--- | :--- |
| - | `...` |

#### Example

```lua
local f = io.open("a.txt")
```

<a id="stdout"></a>

### Static `stdout`(IOOut)

> Standard stream for output

[See here](#ioout)

<a id="stderr"></a>

### Static `stderr`(IOOut)

> Standard stream for error output

[See here](#ioout)

<a id="stdin"></a>

### Static `stdin`(IOIn)

> Standard stream for input

[See here](#ioin)

