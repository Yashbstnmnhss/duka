//! Enum declarations: a nominal type and a value table of constructors from one form.

use duka_backend::value::RuntimeValue;
use duka_lib::harness::{simple_run, simple_run_last};

#[test]
fn a_field_variant_is_a_singleton_value() {
    let v = simple_run_last(
        r#"
enum Color
    Red
end
return Color.Red.tag
"#,
    )
    .unwrap();
    assert_eq!(v.eval_to_string(), "Red");
    let v = simple_run_last(
        r#"
enum Color
    Blue = 2
end
return Color.Blue.value
"#,
    )
    .unwrap();
    assert_eq!(v, RuntimeValue::Int(2));
}

#[test]
fn a_field_variant_can_be_called_like_a_function() {
    let v = simple_run_last(
        r#"
enum Color
    Red
end
return Color.Red().tag
"#,
    )
    .unwrap();
    assert_eq!(v.eval_to_string(), "Red");
}

#[test]
fn a_function_variant_carries_a_payload() {
    let v = simple_run_last(
        r#"
enum Result
    Ok(int)
    Err(string)
end
return Result.Ok(42).value[0]
"#,
    )
    .unwrap();
    assert_eq!(v, RuntimeValue::Int(42));
    let v = simple_run_last(
        r#"
enum Result
    Err(string)
end
return Result.Err("oops").value[0]
"#,
    )
    .unwrap();
    assert_eq!(v.eval_to_string(), "oops");
}

#[test]
fn a_named_function_variant_takes_a_table() {
    let v = simple_run_last(
        r#"
enum Shape
    Point { x: int, y: int }
end
return Shape.Point { x = 3, y = 4 }.value.y
"#,
    )
    .unwrap();
    assert_eq!(v, RuntimeValue::Int(4));
}

#[test]
fn a_constant_variant_is_folded() {
    let v = simple_run_last(
        r#"
enum N
    Magic = 1 + 2
end
return N.Magic.value
"#,
    )
    .unwrap();
    assert_eq!(v, RuntimeValue::Int(3));
}

#[test]
fn the_compact_form_also_needs_end() {
    simple_run(
        r#"
enum Color(Red, Green, Blue = 3) end
local c: Color = Color.Green
return c
"#,
    )
    .unwrap();
    simple_run(
        r#"
enum Result(Ok(int), Err(string)) end
local r: Result = Result.Ok(1)
return r
"#,
    )
    .unwrap();
}

#[test]
fn a_qualified_name_picks_the_declaration_kind() {
    simple_run(
        r#"
enum A
    Red
end
local x: enum A = A.Red
return x
"#,
    )
    .unwrap();
    simple_run(
        r#"
object A
end
local y: object A = A.new()
return y
"#,
    )
    .unwrap();
}

#[test]
fn a_qualified_name_takes_generic_arguments() {
    // The qualifier can be written `enum A<int>` or C-style `enum(A<int>)`;
    // the argument is carried on the resulting nominal type.
    simple_run(
        r#"
enum SSS<T>
    Ok(T)
end
type function ID(T) = T
type A = ID(enum SSS<int>)
local x: A = SSS.Ok(1)
"#,
    )
    .unwrap();
    simple_run(
        r#"
enum SSS<T>
    Ok(T)
end
type A = enum SSS<int>
local x: A = SSS.Ok(1)
"#,
    )
    .unwrap();
    // the argument is checked: a value built for int is not SSS<string>
    assert!(simple_run(
        r#"
enum SSS<T>
    Ok(T)
end
type A = enum SSS<string>
local x: A = SSS.Ok(1)
"#,
    )
    .is_err());
}

#[test]
fn a_userdata_qualified_name_resolves() {
    // `userdata` prefixes a name the way `enum` and `object` do, and accepts a
    // dotted path so module-owned userdata can be named without promotion.
    simple_run(
        r#"
local ok, f: userdata File = io.open("a.txt", "r")
local ok2, g: userdata io.File = io.open("b.txt", "r")
return 1
"#,
    )
    .unwrap();
}

#[test]
fn an_enum_refuses_a_value_it_did_not_make() {
    assert!(simple_run(
        r#"
enum Color
    Red
end
local x: Color = 1
return x
"#,
    )
    .is_err());
}

#[test]
fn a_generic_enum_infers_its_argument_from_a_variant() {
    simple_run(
        r#"
enum SSS<T>
    Ok(T),
    Err(string)
    FUCK,
    DEPRESSED = 1
end
local a: SSS<int> = SSS.Ok(1)
local b: SSS = SSS.Ok(1)
local c: SSS<int> = SSS.Err("bad")
local u: SSS<int> = SSS.FUCK
local d: SSS<int> = SSS.DEPRESSED
return a
"#,
    )
    .unwrap();
    assert!(simple_run(
        r#"
enum SSS<T>
    Ok(T)
end
local x: SSS<int> = SSS.Ok("no")
return x
"#,
    )
    .is_err());
    assert!(simple_run(
        r#"
enum A<T>
    X(T)
end
enum B<T>
    Y(T)
end
local x: A<int> = B.Y(1)
return x
"#,
    )
    .is_err());
}

#[test]
fn generic_object_methods_and_init_bind_the_class_parameter() {
    simple_run(
        r#"
object Box<T>
    value: T
    function :init(v: T) self.value = v end
    function :get(): T return self.value end
end
local b: Box<int> = Box.new(1)
local x: int = b:get()
return x
"#,
    )
    .unwrap();
}
