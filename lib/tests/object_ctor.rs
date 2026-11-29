use duka_lib::harness::simple_run_last;
use duka_lib::value::RuntimeValue;

fn number(src: &str) -> i64 {
    match simple_run_last(src).unwrap() {
        RuntimeValue::Int(n) => n as i64,
        other => panic!("expected int, got {other:?}"),
    }
}

#[test]
fn a_plain_object_with_properties_gets_a_constructor() {
    let n = number(
        r#"
        object Color(r: int, g: int, b: int) end
        local c = Color.new(255, 0, 7)
        return c.r + c.g + c.b
        "#,
    );
    assert_eq!(n, 262);
}

#[test]
fn only_parenthesized_properties_become_constructor_params() {
    let v = simple_run_last(
        r#"
        object A(b) c: float end
        local a = A.new(5)
        return a.b
        "#,
    )
    .unwrap();
    assert_eq!(v, RuntimeValue::Int(5));
}

#[test]
fn a_data_object_constructor_uses_parenthesized_properties_and_defaults() {
    let n = number(
        r#"
        @data
        object A(b = 1) c: float end
        return A.new().b
        "#,
    );
    assert_eq!(n, 1);
    let n = number(
        r#"
        @data
        object A(b = 1) c: float end
        return A.new(9).b
        "#,
    );
    assert_eq!(n, 9);
}

#[test]
fn a_generic_object_gets_a_generic_constructor() {
    let n = number(
        r#"
        export object ACCC<T>(a: int = 12312, b: T) end
        local v = ACCC.new(1, 7)
        return v.a + v.b
        "#,
    );
    assert_eq!(n, 8);
}

#[test]
fn a_generic_object_keeps_its_type_parameter_in_methods() {
    let n = number(
        r#"
        object Box<T>(value: T)
            function :get(): T
                return self.value
            end
        end
        local b = Box.new(7)
        local x: int = b:get()
        return x
        "#,
    );
    assert_eq!(n, 7);
}

#[test]
fn a_data_object_still_gets_its_constructor() {
    let n = number(
        r#"
        @data
        object Point(x: int, y: int) end
        local p = Point.new(3, 4)
        return p.x + p.y
        "#,
    );
    assert_eq!(n, 7);
}
