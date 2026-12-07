# type-context.Patterns


<a id="patterns"></a>

> Pattern constructors

## Contents

[RangePat](#rangepat)

[GtPat](#gtpat)

[GePat](#gepat)

[LtPat](#ltpat)

[LePat](#lepat)

[EqPat](#eqpat)

[NePat](#nepat)

[HasPat](#haspat)

[StartsPat](#startspat)

[EndsPat](#endspat)

[RegexPat](#regexpat)

[LenGePat](#lengepat)

[LenLePat](#lenlepat)

[LenGtPat](#lengtpat)

[LenLtPat](#lenltpat)

[LenEqPat](#leneqpat)

[AndPat](#andpat)

[OrPat](#orpat)

[NotPat](#notpat)

## Members

<a id="rangepat"></a>

### type function `RangePat`(A: type, B: type)

> Numbers in range [a, b)

<a id="gtpat"></a>

### type function `GtPat`(A: type, B: type)

> Numbers greater than N

<a id="gepat"></a>

### type function `GePat`(A: type, B: type)

> Numbers greater than or equal to N

<a id="ltpat"></a>

### type function `LtPat`(A: type, B: type)

> Numbers less than N

<a id="lepat"></a>

### type function `LePat`(A: type, B: type)

> Numbers less than or equal to N

<a id="eqpat"></a>

### type function `EqPat`(A: type, B: type)

> Numbers equal to N

<a id="nepat"></a>

### type function `NePat`(A: type, B: type)

> Numbers other than N

<a id="haspat"></a>

### type function `HasPat`(A: type, B: type)

> Strings containing PART

<a id="startspat"></a>

### type function `StartsPat`(A: type, B: type)

> Strings starting with PART

<a id="endspat"></a>

### type function `EndsPat`(A: type, B: type)

> Strings ending with PART

<a id="regexpat"></a>

### type function `RegexPat`(A: type, B: type)

> Strings matching REGEX in full

<a id="lengepat"></a>

### type function `LenGePat`(A: type, B: type)

> Strings at least N characters long

<a id="lenlepat"></a>

### type function `LenLePat`(A: type, B: type)

> Strings at most N characters long

<a id="lengtpat"></a>

### type function `LenGtPat`(A: type, B: type)

> Strings longer than N characters

<a id="lenltpat"></a>

### type function `LenLtPat`(A: type, B: type)

> Strings shorter than N characters

<a id="leneqpat"></a>

### type function `LenEqPat`(A: type, B: type)

> Strings exactly N characters long

<a id="andpat"></a>

### type function `AndPat`(A: type, B: type)

> Both patterns hold

<a id="orpat"></a>

### type function `OrPat`(A: type, B: type)

> Either pattern holds

<a id="notpat"></a>

### type function `NotPat`(A: type)

> The pattern does not hold

