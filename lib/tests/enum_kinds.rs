use duka_lib::harness::simple_run_last;
use duka_lib::value::RuntimeValue;

fn number(src: &str) -> i64 {
    match simple_run_last(src).unwrap() {
        RuntimeValue::Int(n) => n as i64,
        other => panic!("expected int, got {other:?}"),
    }
}

#[test]
fn const_enum_variants_are_plain_constants() {
    let n = number(
        r#"
        enum Color: int
            Red,
            Green = 5
        end
        return Color.Green + Color.Red
        "#,
    );
    assert_eq!(n, 5);
}

#[test]
fn flags_variants_are_bit_masks() {
    let n = number(
        r#"
        @flags
        enum Perm
            Read, Write, Exec
        end
        return Perm.Read | Perm.Write | Perm.Exec
        "#,
    );
    assert_eq!(n, 7);
}

#[test]
fn an_object_enum_has_fixed_instances_with_named_fields() {
    let n = number(
        r#"
        enum Color(r: int, g: int, b: int)
            Red(255, 0, 0),
            Green { r = 0, g = 255, b = 0 }
        end
        return Color.Red.r + Color.Green.g
        "#,
    );
    assert_eq!(n, 510);
}

#[test]
fn an_object_enum_accepts_string_and_array_call_forms() {
    let s = simple_run_last(
        r#"
        enum Label(text: string)
            Good "ok"
        end
        return Label.Good.text
        "#,
    )
    .unwrap();
    assert_eq!(s.eval_to_string().into_owned(), "ok");

    let n = number(
        r#"
        enum Pair(x: int, y: int)
            P [3, 4]
        end
        return Pair.P.x + Pair.P.y
        "#,
    );
    assert_eq!(n, 7);
}

#[test]
fn flags_has_checks_a_bit() {
    let v = simple_run_last(
        r#"
        @flags
        enum Perm
            Read, Write, Exec
        end
        return Perm.has(Perm.Read | Perm.Write, Perm.Read)
        "#,
    )
    .unwrap();
    assert_eq!(v, RuntimeValue::Bool(true));
}
