//! Static reflection: `reflect.of.<T>()` and the type-level `Reflect` module.

use duka_lib::harness::simple_run_last;
use duka_lib::value::RuntimeValue;

fn run(src: &str) -> RuntimeValue {
    simple_run_last(src).unwrap()
}

#[test]
fn a_type_describes_its_kind_and_nilability() {
    assert_eq!(
        run("return reflect.of.<int>().kind\n").eval_to_string(),
        "int"
    );
    assert_eq!(
        run("return reflect.of.<string?>().kind\n").eval_to_string(),
        "string"
    );
    assert_eq!(
        run("return reflect.of.<string?>().nilable\n"),
        RuntimeValue::Bool(true)
    );
    assert_eq!(
        run("return reflect.of.<int>().nilable\n"),
        RuntimeValue::Bool(false)
    );
}

#[test]
fn a_record_describes_its_fields() {
    let src = "type Point = { x: float, y: float }\n\
               local info = reflect.of.<Point>()\n\
               return info.kind .. \":\" .. info.fields.x.kind .. \",\" .. info.fields.y.kind\n";
    assert_eq!(run(src).eval_to_string(), "record:float,float");
}

#[test]
fn a_literal_carries_its_value() {
    let src = "type Num = 1\nreturn reflect.of.<Num>().value\n";
    assert_eq!(run(src), RuntimeValue::Int(1));
}

#[test]
fn an_enum_describes_its_kind() {
    let src = "enum E<T>\n    Ok(T)\nend\n\
               local info = reflect.of.<E<int>>()\n\
               return info.kind\n";
    assert_eq!(run(src).eval_to_string(), "enum");
}

#[test]
fn labels_are_reported_as_marks() {
    let src = "type A = Nominals.With(int, \"a\")\nreturn reflect.of.<A>().marks[0]\n";
    assert_eq!(run(src).eval_to_string(), "a");
}
