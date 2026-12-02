use crate::analyzer::TypeValue;
use crate::analyzer::tyval::TypeValueExt;
use duka_shared::{
    dtype::{Constraint, TypeKind, Units},
    value::ConstValue,
};

pub type TypeResult = Result<(TypeValue, Vec<Constraint>), String>;

#[inline(always)]
pub fn plain(value: TypeValue) -> TypeResult {
    Ok((value, vec![]))
}

#[inline]
pub fn get_str(bytes: &[u8]) -> Result<&str, String> {
    str::from_utf8(bytes).map_err(|e| e.to_string())
}

pub fn string_arg(value: &TypeValue) -> Result<String, String> {
    match &(value.to_type()).kind {
        TypeKind::Literal(ConstValue::String(bytes)) => {
            Ok(String::from_utf8_lossy(&bytes).into_owned())
        }
        other => Err(format!("expected a string literal, got {other}")),
    }
}

pub(crate) fn units_of(value: &TypeValue) -> Result<Units, String> {
    let ty = value.to_type();
    let TypeKind::Record(fields, _) = &(ty).kind else {
        return Err(format!("expected a unit, got {ty}"));
    };
    let mut items = Vec::with_capacity(fields.len());
    for (key, value) in fields.iter() {
        let ConstValue::String(name) = key else {
            return Err("a unit table is keyed by symbol names".to_owned());
        };
        let TypeKind::Literal(ConstValue::Int(exp)) = &(**value).kind else {
            return Err("a unit table holds whole exponents".to_owned());
        };
        let exp = i32::try_from(*exp).map_err(|_| "a unit exponent is out of range".to_owned())?;
        items.push((
            String::from_utf8_lossy(name).into_owned().into_boxed_str(),
            exp,
        ));
    }
    Ok(Units::normalized(items))
}
