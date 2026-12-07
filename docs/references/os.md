# os


<a id="os"></a>

> Provide some functions interacting with OS

Flags: `@feature(platform)`

## Contents

[execute](#execute)

[exit](#exit)

[remove](#remove)

[rename](#rename)

[get_env](#get_env)

[clock](#clock)

[sleep](#sleep)

[time](#time)

[date](#date)

## Members

<a id="execute"></a>

### `execute(cmd: string) -> bool, int | nil, string | nil, string | nil`

> Run a process with command, depends on platform

Flags: `@returns(result), @effects(external)`

#### Params

| Name | Type | VarArg? | Optional? | Default | Doc |
| :--- | :--- | :--- | :--- | :--- | :--- |
| `cmd` | `string` | *false* | *false* | *required* | - |

#### Returns

`bool, int | nil, string | nil, string | nil`<br/>

| Index | Type |
| :--- | :--- |
| 0 | `bool` |
| 1 | `int | nil` |
| 2 | `string | nil` |
| 3 | `string | nil` |

<a id="exit"></a>

### `exit(code: int = 0)`

> Terminates program with exit code (default = 0)

Flags: `@returns(exit), @effects(control, diverge)`

#### Params

| Name | Type | VarArg? | Optional? | Default | Doc |
| :--- | :--- | :--- | :--- | :--- | :--- |
| `code` | `int` | *false* | *true* | `0` | - |

<a id="remove"></a>

### `remove(path: string) -> ...`

> Removes a file or an **empty** directory from the filesystem

Flags: `@returns(result), @effects(external)`

#### Params

| Name | Type | VarArg? | Optional? | Default | Doc |
| :--- | :--- | :--- | :--- | :--- | :--- |
| `path` | `string` | *false* | *false* | *required* | - |

#### Returns

`...`<br/>

| Index | Type |
| :--- | :--- |
| - | `...` |

<a id="rename"></a>

### `rename(path: string, name: string) -> ...`

> Renames a file or directory to a new name, replacing the original file if `name` already exists

Flags: `@returns(result), @effects(external)`

#### Params

| Name | Type | VarArg? | Optional? | Default | Doc |
| :--- | :--- | :--- | :--- | :--- | :--- |
| `path` | `string` | *false* | *false* | *required* | - |
| `name` | `string` | *false* | *false* | *required* | - |

#### Returns

`...`<br/>

| Index | Type |
| :--- | :--- |
| - | `...` |

<a id="get_env"></a>

### `get_env(name: string) -> string | nil`

> Fetches the environment variable `name` from the current process

Flags: `@effects(external)`

#### Params

| Name | Type | VarArg? | Optional? | Default | Doc |
| :--- | :--- | :--- | :--- | :--- | :--- |
| `name` | `string` | *false* | *false* | *required* | - |

#### Returns

`string | nil`<br/>

| Index | Type |
| :--- | :--- |
| 0 | `string | nil` |

<a id="clock"></a>

### `clock() -> float | nil`

> Get seconds from this program's start time, returns nil if not available

Flags: `@effects(nondet)`

#### Returns

`float | nil`<br/>

| Index | Type |
| :--- | :--- |
| 0 | `float | nil` |

<a id="sleep"></a>

### `sleep(ms: int)`

> Suspend the current coroutine for `ms` milliseconds, then resume

Flags: `@effects(external)`

#### Params

| Name | Type | VarArg? | Optional? | Default | Doc |
| :--- | :--- | :--- | :--- | :--- | :--- |
| `ms` | `int` | *false* | *false* | *required* | - |

<a id="time"></a>

### `time() -> int`

> Get current timestamp from the UNIX epoch, throws if system time is before epoch

Flags: `@effects(nondet)`

#### Returns

`int`<br/>

| Index | Type |
| :--- | :--- |
| 0 | `int` |

<a id="date"></a>

### `date() -> DateTime`

> Get formatted current date string, throws if system time is before epoch

Flags: `@effects(nondet)`

#### Returns

`DateTime`<br/>

| Index | Type |
| :--- | :--- |
| 0 | `DateTime` |

