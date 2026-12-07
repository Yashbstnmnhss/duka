# reflect


<a id="reflect"></a>

> Static reflection and debug library for duka.

Flags: `@features(type-reflect)`

## Contents

[of](#of)

## Members

<a id="of"></a>

### `of() -> any`

> The structure of a type, as a value known at compile time

Flags: `@inline(rewritten), @features(type-reflect)`

#### Returns

`any`<br/>

| Index | Type |
| :--- | :--- |
| 0 | `any` |

#### Example

```lua
local info = reflect.of.<{ a: int }>()
```

