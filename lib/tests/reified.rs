//! `reified T`: a type parameter that is still known at runtime, carried by
//! the call as a compile-time dictionary.

use duka_lib::harness::{simple_run, simple_run_last};
use duka_lib::value::RuntimeValue;

#[test]
fn a_reified_parameter_is_the_callers_type() {
    let src = "\
function kind_of<reified T>(x: T)
    return reflect.of.<T>().kind
end
local a: int = 1
return kind_of(a) == \"int\" and kind_of(\"s\") == \"string\" and kind_of(1.5) == \"float\"
";
    assert_eq!(simple_run_last(src).unwrap(), RuntimeValue::Bool(true));
}

#[test]
fn a_reified_record_keeps_its_fields() {
    let src = "\
function field_kind<reified T>(x: T, name: string)
    return reflect.of.<T>().fields[name].kind
end
type P = { a: int, b: string }
local p: P = { a = 1, b = \"s\" }
return field_kind(p, \"a\") == \"int\" and field_kind(p, \"b\") == \"string\"
";
    assert_eq!(simple_run_last(src).unwrap(), RuntimeValue::Bool(true));
}

#[test]
fn a_reified_parameter_with_an_explicit_argument() {
    let src = "\
function name_of<reified T>(x: T)
    return reflect.of.<T>().kind
end
return name_of.<int>(1) == \"int\"
";
    assert_eq!(simple_run_last(src).unwrap(), RuntimeValue::Bool(true));
}

#[test]
fn a_default_parameter_still_defaults_before_the_dictionary() {
    // The dictionary is appended, so a call that leaves a default out has to
    // leave its nil slot as well -- otherwise the dictionary becomes the
    // default's value and the hidden parameter gets nothing.
    let src = "\
function show<reified T>(x: T, b: string = \"x\")
    return reflect.of.<T>().kind .. \":\" .. b
end
return show(1)
";
    assert_eq!(simple_run_last(src).unwrap().eval_to_string(), "int:x");
}

#[test]
fn an_object_method_can_have_a_reified_parameter() {
    let src = "\
object Box
    n: int = 0
    function :kind_of<reified U>(x: U)
        return reflect.of.<U>().kind
    end
end
local b = Box.new()
return b:kind_of(1)
";
    assert_eq!(simple_run_last(src).unwrap().eval_to_string(), "int");
}

#[test]
fn a_reified_call_cannot_spread_its_last_argument() {
    let err = simple_run(
        "function f<reified T>(a: int) return 1 end\n\
         function outer<...Ts>(...: Ts)\n\
             return f(...)\n\
         end\n\
         return 1\n",
    )
    .unwrap_err();
    assert!(err.to_string().contains("reified"), "{err}");
}

#[test]
fn reified_cannot_be_a_vararg() {
    // The dictionary is appended after the arguments, so a vararg would
    // collect it as one of its own values.
    let err =
        simple_run("function f<reified T>(x: T, ...: int) return 1 end\nreturn 1\n").unwrap_err();
    assert!(err.to_string().contains("reified"), "{err}");
}
