use crate::analyzer::typevalue::TypeValueExt;
use crate::analyzer::{TypeValue, typevalue::TypeLeaf};
use duka_shared::constants::ctype;
use duka_shared::{
    dtype::{Constraint, TypeKind, Unit},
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

pub(crate) fn units_of(value: &TypeValue) -> Option<Unit> {
    if let TypeKind::Ext(TypeLeaf::UserData(ud)) = &value.kind
        && &*ud.name == ctype::UNIT_UD
    {
        ud.payload.as_any().downcast_ref::<Unit>().cloned()
    } else {
        value.modifiers.get_unit()
    }
}
