use duka_lib::harness::simple_run_last;
use duka_lib::value::RuntimeValue;

fn number(src: &str) -> i64 {
    match simple_run_last(src).unwrap() {
        RuntimeValue::Int(n) => n as i64,
        other => panic!("expected int, got {other:?}"),
    }
}

#[test]
fn match_binds_an_adt_variant_payload() {
    let n = number(
        r#"
        enum E
            Ok(int),
            Err(string)
        end
        local r: E = E.Ok(7)
        return match r then
            E.Ok(local x) -> x;
            else return 0
            end
        "#,
    );
    assert_eq!(n, 7);
}

#[test]
fn match_compares_a_bare_variant_argument() {
    let n = number(
        r#"
        enum E
            Ok(int),
            Err(string)
        end
        local x = 7
        return match E.Ok(7) then
            E.Ok(x) -> 1;
            else return 0
            end
        "#,
    );
    assert_eq!(n, 1);
}

#[test]
fn match_rejects_a_different_variant() {
    let n = number(
        r#"
        enum E
            Ok(int),
            Err(string)
        end
        return match E.Err("x") then
            E.Ok(local v) -> 1;
            else return 0
            end
        "#,
    );
    assert_eq!(n, 0);
}

#[test]
fn if_local_destructs_a_variant() {
    let n = number(
        r#"
        enum E
            Ok(int),
            Err(string)
        end
        local e: E = E.Ok(5)
        if local E.Ok(local x) = e then
            return x
        else
            return 0
        end
        "#,
    );
    assert_eq!(n, 5);

    let n = number(
        r#"
        enum E
            Ok(int),
            Err(string)
        end
        local e: E = E.Err("x")
        if local E.Ok(local x) = e then
            return 1
        else
            return 0
        end
        "#,
    );
    assert_eq!(n, 0);
}

#[test]
fn if_local_evaluates_its_expression_once() {
    let n = number(
        r#"
        enum E
            Ok(int),
            Err(string)
        end
        local calls = 0
        local function make()
            calls = calls + 1
            return E.Ok(5)
        end
        if local E.Ok(local x) = make() then
            return calls
        end
        return calls
        "#,
    );
    assert_eq!(n, 1);
}

#[test]
fn while_local_destructs_a_variant() {
    let n = number(
        r#"
        enum E
            Ok(int),
            Err(string)
        end
        local e: E = E.Ok(5)
        local i = 0
        while local E.Ok(local x) = e do
            i = i + x
            e = E.Err("done")
        end
        return i
        "#,
    );
    assert_eq!(n, 5);
}

#[test]
fn a_generic_enum_pattern_uses_its_type_arguments() {
    let n = number(
        r#"
        enum Box<T>
            Wrap(T),
            Empty
        end
        local b: Box<int> = Box.Wrap(7)
        match b then
            Box<int>.Wrap(local x) -> do
                local y: int = x
                return y
            end;
            else -> do end;
        end
        "#,
    );
    assert_eq!(n, 7);
}

#[test]
fn local_destruct_infers_a_generic_payload_from_the_value() {
    let n = number(
        r#"
        enum SSS<T>
            Ok(T),
            Err(string)
        end
        local r = SSS.Ok("1232")
        local SSS.Ok(who) = r
        return #who
        "#,
    );
    assert_eq!(n, 4);
}

#[test]
fn match_infers_a_known_payload_from_a_generic_enum() {
    let n = number(
        r#"
        enum SSS<T>
            Ok(T),
            Err(string)
        end
        local bv: SSS<string> = SSS.Err("abcd")
        match bv then
            SSS.Err(local msg) -> do return #msg end;
            else -> do return 0 end;
        end
        "#,
    );
    assert_eq!(n, 4);
}

#[test]
fn local_destruct_accepts_an_else_block() {
    let n = number(
        r#"
        enum E
            Ok(int),
            Err(string)
        end
        local e: E = E.Err("x")
        local out = 0
        local E.Ok(x) = e else
            out = 9
        end
        return out
        "#,
    );
    assert_eq!(n, 9);
}

#[test]
fn match_accepts_else_as_an_arm() {
    let n = number(
        r#"
        enum E
            Ok(int),
            Err(string)
        end
        return match E.Err("x") then
            E.Ok(local x) -> 1;
            else -> 0;
        end
        "#,
    );
    assert_eq!(n, 0);
}

#[test]
fn local_destructuring_rejects_a_different_variant() {
    let err = simple_run_last(
        r#"
        enum E
            Ok(int),
            Err(string)
        end
        local E.Ok(x) = E.Err("bad")
        return x
        "#,
    )
    .unwrap_err();
    assert!(
        err.to_string().contains("cannot destructure variant"),
        "{err}"
    );
}

#[test]
fn local_destructures_an_adt_variant() {
    let n = number(
        r#"
        enum E
            Ok(int),
            Err(string)
        end
        local E.Ok(x) = E.Ok(5)
        return x
        "#,
    );
    assert_eq!(n, 5);
}
