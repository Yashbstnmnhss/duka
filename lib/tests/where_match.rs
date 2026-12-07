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
@concept type function Even(T)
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
@concept type function Even(T): [type]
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
@concept type function Even(T)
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
@concept type function Pair(T): [type, type]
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
fn a_where_concept_can_name_a_module_member() {
    // A qualified type function in a where clause is a path, not a member read
    // off a type literal, and is decided at the call with the solved argument.
    let src = "\
function positive<T>(x: T)
where Patterns.GePat(T, 0)
return x
end
return positive(1)
";
    assert_eq!(simple_run_last(src).unwrap(), RuntimeValue::Int(1));

    let src = "\
function mail<T>(x: T)
where Patterns.HasPat(T, \"@\")
return x
end
return mail(\"a@b\")
";
    assert_eq!(simple_run_last(src).unwrap().eval_to_string(), "a@b");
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

#[test]
fn a_later_clause_may_read_a_match_output() {
    // The output is a placeholder at the declaration, so a later clause that
    // reads it is deferred rather than failing there; the call decides it.
    let ok = "\
@concept type function IsInt(T)
    return T == int
end
@concept type function Ints(T): [type, type]
    return int, int
end
function f<T>(x: T)
where
    match [A, B] = Ints(T),
    require IsInt(A)
return x
end
return f(1)
";
    assert_eq!(simple_run_last(ok).unwrap(), RuntimeValue::Int(1));

    let bad = "\
@concept type function IsInt(T)
    return T == int
end
@concept type function Strings(T): [type, type]
    return string, string
end
function f<T>(x: T)
where
    match [A, B] = Strings(T),
    require IsInt(A)
return x
end
return f(1)
";
    assert!(simple_run_last(bad).is_err());
}

#[test]
fn a_match_output_can_feed_a_later_match() {
    let src = "\
@concept type function Pair(T): [type, type]
    return int, int
end
function f<T>(x: T)
where
    match [A, B] = Pair(T),
    type C = A,
    match [D, E] = Pair(C)
return as.<D>(x)
end
return f(1)
";
    assert_eq!(simple_run_last(src).unwrap(), RuntimeValue::Int(1));
}

#[test]
fn a_concept_attribute_and_where_chain_parse_cleanly() {
    let src = "\
@concept type function UserConcept(T)
    return fail(312321)
end
function concept_test<T>(who: T): RRR
    where
        match [R, O] = Concepts.Addable(T),
        require Concepts.Lenable(T),
        type RRR = [R, O]
    return [1 |> as, 2 |> as]
end
return 1
";
    assert_eq!(simple_run_last(src).unwrap(), RuntimeValue::Int(1));
}
