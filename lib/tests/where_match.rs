//! `require` / `match` statements in a function's `where` block, and the
//! `Addable` concept that uses them.

use duka_lib::harness::simple_run_last;
use duka_lib::value::RuntimeValue;

#[test]
fn builtin_addable_matches_primitive_types() {
    let src = "\
function add<T>(a: T, b: T)
where
    match [Other, R] = Concepts.Addable(T)
    return a + b
end
return add(1, 2)
";
    assert_eq!(simple_run_last(src).unwrap(), RuntimeValue::Int(3));
}

#[test]
fn a_failed_addable_is_reported_at_the_call() {
    let src = "\
function f<T>(x: T): T
where match [A, B] = Concepts.Addable(T)
return x
end
return f(nil)
";
    assert!(simple_run_last(src).is_err());
}

#[test]
fn a_user_concept_can_fail_with_fail() {
    let src = "\
type function Even(T): concept [type]
    if T == int then
        return T
    end
    return fail(\"not int\")
end
function f<T>(x: T): T where require Even(T) return x end
return f(1)
";
    assert_eq!(simple_run_last(src).unwrap(), RuntimeValue::Int(1));

    let bad = "\
type function Even(T): concept [type]
    if T == int then
        return T
    end
    return fail(\"not int\")
end
function f<T>(x: T): T where require Even(T) return x end
return f(\"a\")
";
    assert!(simple_run_last(bad).is_err());
}

#[test]
fn concept_annotation_can_be_bare() {
    let src = "\
type function Even(T): concept
    if T == int then
        return T
    end
    return fail(\"not int\")
end
function f<T>(x: T): T where require Even(T) return x end
return f(1)
";
    assert_eq!(simple_run_last(src).unwrap(), RuntimeValue::Int(1));
}

#[test]
fn concept_annotation_can_name_a_tuple_of_type_kinds() {
    let src = "\
type function Pair(T): concept [type, type]
    return T, T
end
function f<T>(x: T)
where match [A, B] = Pair(T)
return x
end
return f(7)
";
    assert_eq!(simple_run_last(src).unwrap(), RuntimeValue::Int(7));
}

#[test]
fn require_and_match_parse_and_short_circuit() {
    let src = "\
type function Integral(T)
    return T == int or T == float
end
function add<T>(a: T, b: T)
where
    require Integral(T),
    match [Other, R] = Concepts.Addable(T)
    return a + b
end
return add(1, 2)
";
    assert_eq!(simple_run_last(src).unwrap(), RuntimeValue::Int(3));

    let bad = "\
type function Integral(T)
    return T == int
end
function f<T>(x: T): T where require Integral(T) return x end
return f(\"x\")
";
    assert!(simple_run_last(bad).is_err());
}
