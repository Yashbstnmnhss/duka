# Keywords

- [yield](#yield)
- [go](#go)
- [spawn](#spawn)
- [where](#where)
- [const](#const)
- [provide](#provide)
- [ensure](#ensure)
- [type](#type)
- [if](#if)
- [else](#else)
- [elseif](#elseif)
- [for](#for)
- [while](#while)
- [function](#function)
- [lambda-function](#lambda-function)
- [object](#object)
- [enum](#enum)
- [in](#in)
- [match](#match)
- [return](#return)
- [do](#do)
- [end](#end)
- [then](#then)
- [break](#break)
- [continue](#continue)
- [goto](#goto)
- [export](#export)
- [extends](#extends)
- [local](#local)
- [global](#global)
- [and](#and)
- [or](#or)
- [xor](#xor)
- [not](#not)
- [true](#true)
- [false](#false)
- [nil](#nil)

## yield

<a id="yield"></a>

## Coroutine

 Yield results

## go

<a id="go"></a>

## Coroutine

 Run a coroutine

## spawn

<a id="spawn"></a>

## Coroutine

 Create a coroutine with a function

## where

<a id="where"></a>

## Type Context

- `where` clauses for generics in functions

## const

<a id="const"></a>

## Type Context

- Used with generic

- Used in kinds

## provide(...)

<a id="provide"></a>

## Type Context

 Provide constraints for **parameters** in current type function

## ensure

<a id="ensure"></a>

## Type Context

 Mark a function with type guard
```lua
function not_nil<T>(t: T): ensure NonNil(T)
```

## type

<a id="type"></a>

## Type Context

 Used to
- Define type alias
- Define type function
- Turn an expression into its type
- Used in kinds

## if

<a id="if"></a>

Evaluate a block if a condition holds

## else

<a id="else"></a>

What expression to evaluate when an `if` condition evaluates to `false`

## elseif

<a id="elseif"></a>

What expression to evaluate when an `if` or `elseif` condition evaluates to `false` and current condition evaluates to `true`

## for

<a id="for"></a>

Iteration with `in`(generic) or numerical

## while

<a id="while"></a>

Loop while a condition is upheld

## function

<a id="function"></a>

Define a function

## lambda function

<a id="lambda-function"></a>

A lambda expression

## object

<a id="object"></a>

Define a object

## enum

<a id="enum"></a>

Define an enum with variants

## in

<a id="in"></a>

Used in `for` loop and `linq!`

## match

<a id="match"></a>

Control flow based on pattern matching

## return

<a id="return"></a>

Return value(s) from function
It may be written anywhere in a block; whatever follows it is unreachable

## do

<a id="do"></a>

Do block, see `for` `while`
You can make an IIFE by `do...end`
A `break` written inside leaves the block, and `continue` skips it for the loop around it

## end

<a id="end"></a>

Mark the end of a block

## then

<a id="then"></a>

Then block, see `if` `match`

## break

<a id="break"></a>

Exit the nearest `do` block or `for`/`while` loop. `break 1, 2` leaves with values, which only a `do` block has somewhere to put

## continue

<a id="continue"></a>

Skip to the next iteration of a loop

## goto

<a id="goto"></a>

Jump to a visible label

```lua
::A::
--...
goto A
```

## export

<a id="export"></a>

Mark a function, variable or object to be exported, see `require()`

## extends

<a id="extends"></a>

Declare its parent object

## local

<a id="local"></a>

Make a function, variable or object local

## global

<a id="global"></a>

Make a function, variable or object global

## and

<a id="and"></a>

Logical AND operator & AND for patterns in `match`

## or

<a id="or"></a>

Logical OR operator & OR for patterns in `match`

## xor

<a id="xor"></a>

Logical XOR operator & XOR for patterns in `match`

## not

<a id="not"></a>

Logical NOT operator & NOT for single pattern in `match`

## true

<a id="true"></a>

A value of type `bool` representing logical `true`

## false

<a id="false"></a>

A value of type `bool` representing logical `false`

## nil

<a id="nil"></a>

A value represents empty, `null`

