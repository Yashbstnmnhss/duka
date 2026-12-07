//! `reify.<T>()` brings a type into value context: the value it names, or a
//! validator for the set it describes.

use duka_lib::harness::{simple_run, simple_run_last};
use duka_lib::value::RuntimeValue;

#[test]
fn a_literal_type_becomes_its_value() {
    assert_eq!(
        simple_run_last("type Num = 1\nlocal b = reify.<Num>()\nreturn b\n").unwrap(),
        RuntimeValue::Int(1)
    );
    assert_eq!(
        simple_run_last("type Yes = true\nreturn reify.<Yes>()\n").unwrap(),
        RuntimeValue::Bool(true)
    );
    assert_eq!(
        simple_run_last("return reify.<nil>()\n").unwrap(),
        RuntimeValue::Nil
    );
}

#[test]
fn a_pattern_reifies_to_a_validator() {
    let src = "type Small = int & where(> 3)\n\
               local ok = reify.<Small>()\n\
               return ok(5) and not ok(2)\n";
    assert_eq!(simple_run_last(src).unwrap(), RuntimeValue::Bool(true));
}

#[test]
fn a_shape_reifies_to_a_validator() {
    let src = "local ok = reify.<{ a: int }>()\n\
               return ok({ a = 1 }) and not ok({ a = \"s\" })\n";
    assert_eq!(simple_run_last(src).unwrap(), RuntimeValue::Bool(true));
}

#[test]
fn a_union_of_literals_reifies_to_a_validator() {
    let src = "type Digit = 0 | 1\n\
               local ok = reify.<Digit>()\n\
               return ok(0) and ok(1)\n";
    assert_eq!(simple_run_last(src).unwrap(), RuntimeValue::Bool(true));
}

#[test]
fn a_type_the_runtime_cannot_see_is_refused() {
    // A type parameter is erased, so a validator for it would test nothing.
    let err = simple_run("function f<T>()\n return reify.<T>()\nend\nreturn 1\n").unwrap_err();
    assert!(err.to_string().contains("runtime"), "{err}");
}
