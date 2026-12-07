use duka_macros::{duka_builtin, duka_builtin_def};

use crate::{errors::DukaRuntimeError, value::RuntimeValue};

duka_builtin_def! {
    mod reflect
    doc "Static reflection and debug library for duka."
    flags(@features("type-reflect"))

    fn {
        meta:
            impl_of,
    }
}

#[duka_builtin(
    name = "of",
    doc = "The structure of a type, as a value known at compile time",
    example = r#"local info = reflect.of.<{ a: int }>()"#,
    type_params(T),
    params(),
    returns(any),
    flags(@inline(rewritten), @features("type-reflect"))
)]
fn impl_of() -> Result<RuntimeValue, DukaRuntimeError> {
    Ok(RuntimeValue::Nil) // Rewritten by rewriter
}
