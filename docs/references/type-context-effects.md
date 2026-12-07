# type-context.Effects


<a id="effects"></a>

> Effects module

## Contents

[Get](#get)

[Merge](#merge)

[Set](#set)

[Has](#has)

[With](#with)

[Without](#without)

## Members

<a id="get"></a>

### type function `Get`(F: function)

> The effects a function type carries, as a table of `true` for held and `false` for denied

Flags: `@feature(effects)`

<a id="merge"></a>

### type function `Merge`(F: function, policy: type)

> Fold an effects table into a function type's own effects

Flags: `@feature(effects)`

<a id="set"></a>

### type function `Set`(F: function, policy: type)

> Give a function type exactly the effects a table describes, nil or an empty table takes them off

Flags: `@feature(effects)`

<a id="has"></a>

### type function `Has`(F: function, policy: type)

> Whether a function type has the effects a policy asks for: `true` one it must hold, `false` one it must not hold, one left out is not looked at

Flags: `@feature(effects)`

<a id="with"></a>

### type function `With`(F: function, effect: string)

> Give a function type one effect, taking it off the ones it denies

Flags: `@feature(effects)`

<a id="without"></a>

### type function `Without`(F: function, effect: string)

> Deny a function type one effect, taking it off the ones it holds

Flags: `@feature(effects)`

