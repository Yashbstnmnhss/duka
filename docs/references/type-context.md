# type-context


<a id="type-context"></a>

> Builtins for type-context

Flags: `@feature(type-context)`

## Modules

[Patterns](./type-context-patterns.md)

[Effects](./type-context-effects.md)

[Nominals](./type-context-nominals.md)

[Units](./type-context-units.md)

[Concepts](./type-context-concepts.md)

## Contents

[provide](#provide)

[fail](#fail)

[Error](#error)

[Assert](#assert)

[Stringify](#stringify)

[Union](#union)

[Unpack](#unpack)

[Elem](#elem)

[Keys](#keys)

[IsIterable](#isiterable)

[IsSubType](#issubtype)

[NonNil](#nonnil)

[Abstract](#abstract)

[In](#in)

[HasVarArg](#hasvararg)

[HasRetVarArg](#hasretvararg)

[BuildFunction](#buildfunction)

[Curry](#curry)

[Exclude](#exclude)

[EndsWith](#endswith)

[StartsWith](#startswith)

[Remove](#remove)

[AppendHead](#appendhead)

[Append](#append)

[Slice](#slice)

[Split](#split)

[Uppercase](#uppercase)

[Capitalize](#capitalize)

[Uncapitalize](#uncapitalize)

[Lowercase](#lowercase)

[Regex](#regex)

[NotIn](#notin)

[Has](#has)

[Any](#any)

[All](#all)

[IsTuple](#istuple)

[Not](#not)

[IsLoosely](#isloosely)

[Mutable](#mutable)

[Readonly](#readonly)

[ShallowReadonly](#shallowreadonly)

[GetMetatable](#getmetatable)

[WithMetatable](#withmetatable)

[KindOf](#kindof)

[Bang](#bang)

## Members

<a id="provide"></a>

### type function `provide`(what: type)

> Hand a type back while keeping the constraints its evaluation contributed

Flags: `@keywordish()`

<a id="fail"></a>

### type function `fail`(reason: type)

> Fail a concept goal with a reason

Flags: `@keywordish()`

<a id="error"></a>

### type function `Error`(A: type)

> Throw an error with a message

<a id="assert"></a>

### type function `Assert`(A: type, B: type)

> If A isn't true, throws an error with message B

<a id="stringify"></a>

### type function `Stringify`(T: type)

> Stringify a type

<a id="union"></a>

### type function `Union`(A: type)

> Pack types from type array into a union type

<a id="unpack"></a>

### type function `Unpack`(A: type)

> Unpack a union type

<a id="elem"></a>

### type function `Elem`(A: type)

> The element type of an array, table or tuple type

<a id="keys"></a>

### type function `Keys`(A: type)

> The keys of a record or table type as literal types

<a id="isiterable"></a>

### type function `IsIterable`(A: type)

> Whether A is an iterable type value

<a id="issubtype"></a>

### type function `IsSubType`(A: type, B: type)

> Whether B is a sub type of A

<a id="nonnil"></a>

### type function `NonNil`(T: type)

> A type with nil taken out of it

<a id="abstract"></a>

### type function `Abstract`(T: type)

> Get the super type of a type value in type context

<a id="in"></a>

### type function `In`(A: type, B: type)

> Whether A is in B

<a id="hasvararg"></a>

### type function `HasVarArg`(F: function)

> Whether the function type has var-arg parameter

<a id="hasretvararg"></a>

### type function `HasRetVarArg`(F: function)

> Whether the function type has var-arg returns

<a id="buildfunction"></a>

### type function `BuildFunction`(args: type, var_arg: const bool, rets: type, var_ret: const bool)

> Build a function type

<a id="curry"></a>

### type function `Curry`(F: function, Bound: type)

> Bind the leading parameters of F, leaving a function over the rest

<a id="exclude"></a>

### type function `Exclude`(A: type, B: type)

> Remove B in union or type array A

<a id="endswith"></a>

### type function `EndsWith`(A: const string, B: const string)

> Return true if literal string type A ends with B

<a id="startswith"></a>

### type function `StartsWith`(A: const string, B: const string)

> Return true if literal string type A starts with B

<a id="remove"></a>

### type function `Remove`(A: type, B: type)

> Remove an element in type tuple or type table by its index or key

<a id="appendhead"></a>

### type function `AppendHead`(A: type, B: type)

> Insert new element to the head of a type tuple or type table

<a id="append"></a>

### type function `Append`(A: type, B: type)

> Append new element to type tuple or type table

<a id="slice"></a>

### type function `Slice`(A: type, B: type)

> Slice string literal type A with start index B and optional end index C

<a id="split"></a>

### type function `Split`(A: type, B: type)

> Split string literal type A by separator string literal type B

<a id="uppercase"></a>

### type function `Uppercase`(T: const string)

> Convert a string literal type into uppercase

<a id="capitalize"></a>

### type function `Capitalize`(T: const string)

> Capitalize a string literal type

<a id="uncapitalize"></a>

### type function `Uncapitalize`(T: const string)

> Uncapitalize a string literal type

<a id="lowercase"></a>

### type function `Lowercase`(T: const string)

> Convert a string literal type into lowercase

<a id="regex"></a>

### type function `Regex`(A: const string, B: const string)

> Search a RegEx pattern in a string literal type

<a id="notin"></a>

### type function `NotIn`(A: type, B: type)

> Whether A is a member of union, tuple or record B

<a id="has"></a>

### type function `Has`(A: type, B: type)

> Narrow A when A has a member called B

<a id="any"></a>

### type function `Any`(A: type, B: type)

> A if it answers, otherwise B -- one of the two, whichever answers

<a id="all"></a>

### type function `All`(A: type, B: type)

> Narrow A when both answer -- either side may be the one that narrowed

<a id="istuple"></a>

### type function `IsTuple`(A: type)

> Whether given type is a type tuple

<a id="not"></a>

### type function `Not`(A: type, C: type)

> Narrow A when C does not answer -- impossible once C does

<a id="isloosely"></a>

### type function `IsLoosely`(A: type)

> Whether the given type tuple is checking types loosely (etc [bool, string, ...] returns true)

<a id="mutable"></a>

### type function `Mutable`(A: type)

> Mark a non-readonly type

<a id="readonly"></a>

### type function `Readonly`(A: type)

> Create a deep readonly type

<a id="shallowreadonly"></a>

### type function `ShallowReadonly`(A: type)

> Create a shallow readonly type

<a id="getmetatable"></a>

### type function `GetMetatable`(A: type)

> Get metatable type

<a id="withmetatable"></a>

### type function `WithMetatable`(A: type, B: type)

> Attach metatable MT to T, or take it off when MT is nil

<a id="kindof"></a>

### type function `KindOf`(A: type)

> Get the kind of given type

<a id="bang"></a>

### type function `Bang`(A: type)

> View a table type as a Bang userdata carrying it as its metatable

