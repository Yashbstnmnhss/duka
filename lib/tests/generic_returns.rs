//! A generic return is a call-time answer.
//!
//! The annotation is read again at each call, with the variables solved and the
//! `where` bindings of that call in scope. Reading it once at the declaration
//! would freeze the placeholders the signature was written with and lose what
//! `const` captured.

use duka_lib::harness::{DukaError, simple_run};

/// A return annotation that calls a type function sees the solved variables,
/// so `const T` makes the literal part of the question.
#[test]
fn a_return_that_calls_a_type_function_is_read_at_the_call() {
    simple_run(
        r##"
type function Pick(p, t)
    if SameAs(p, "#") then
        return int
    end
    return t
end

function f<const T>(x: T): Pick(T, T)
    return x
end

local n: int = f("#")
"##,
    )
    .unwrap();
}

/// The same answer through a `where` binding, which is evaluated at the call
/// too: the name means what this call solved it to.
#[test]
fn a_where_binding_is_evaluated_at_the_call() {
    simple_run(
        r##"
type function Pick(p, t)
    if SameAs(p, "#") then
        return int
    end
    return t
end

function g<const T>(x: T): R
    where type R = Pick(T, T)
    return x
end

local n: int = g("#")
"##,
    )
    .unwrap();
}

/// The call-time reading is exact, not merely permissive: the other answer is
/// refused.
#[test]
fn the_call_time_answer_is_checked() {
    let err = simple_run(
        r##"
type function Pick(p, t)
    if SameAs(p, "#") then
        return int
    end
    return t
end

function f<const T>(x: T): Pick(T, T)
    return x
end

local s: string = f("#")
return s
"##,
    )
    .unwrap_err();
    assert!(err.to_string().contains("int"), "{err}");
}

#[test]
fn a_return_splice_reads_its_tuple_from_a_where_binding() {
    simple_run(
        r#"
function b(): ...T
    where type T = [int, string]
    return 1, "s"
end

local x, y = b()
local n: int = x
local s: string = y
"#,
    )
    .unwrap();

    let err = simple_run(
        r#"
function b(): ...T
    where type T = [int, string]
    return 1, "s"
end

local x, y = b()
local n: int = y
return n
"#,
    )
    .unwrap_err();
    assert!(err.to_string().contains("string"), "{err}");
}

#[test]
fn a_splice_of_a_union_of_tuples_takes_each_slot() {
    simple_run(
        r#"
type TE = [true, int] | [false, string]
function b(): ...T
    where type T = TE
    return true, 1
end
local flag, value = b()
local ok: bool = flag
local i: int | string = value
"#,
    )
    .unwrap();
}

#[test]
fn a_splice_of_a_type_repeats_it_as_the_open_tail() {
    simple_run(
        r#"
function b(): ...int
    return 1
end
local a = b()
return a
"#,
    )
    .unwrap();

    let err = simple_run(
        r#"
function b(): ...int
    return "s"
end
"#,
    )
    .unwrap_err();
    assert!(err.to_string().contains("int"), "{err}");
}

/// When a where-concept cannot be evaluated because of a value the caller
/// supplied, the error points at the call and carries the expression as related.
#[test]
fn a_concept_failure_points_at_the_call_that_caused_it() {
    let err = simple_run(
        r#"
function test_func<T>(a: int, b: int, c: T): C
    where Integral(#T), type C = T
    return nil |> as.<T>
end

local test_curry = curry(test_func, 1)

test_curry(1, 123)
"#,
    )
    .unwrap_err();
    let DukaError::Analysis(diags) = err else {
        panic!("expected an analysis error: {err:?}");
    };
    let diag = diags
        .iter()
        .find(|d| !d.related().is_empty())
        .expect("the failure carries a related span");
    // `test_curry(1, 123)` is on line 9 (1-based)
    assert_eq!(diag.span().start.line, 9, "{diag:?}");
    // `#T` in the where clause is on line 3
    assert_eq!(diag.related()[0].1.start.line, 3, "{diag:?}");
}

/// A literal index counts from the tail in a type position, the way the
/// runtime does.
#[test]
fn a_type_position_indexes_a_tuple_from_the_tail() {
    simple_run(
        r#"
type function At(i, vals)
    return vals[i]
end
local first: At(0, [string, int]) = "x"
local last: At(-1, [string, int]) = 1
"#,
    )
    .unwrap();
}
