use duka_macros::duka_builtin_type_def;
use duka_shared::{
    dtype::{DukaType, Label, Type, TypeMark},
    value::ConstValue,
};

use crate::analyzer::{
    TypeValue,
    builtin::arg::{TypeResult, plain, string_arg},
    tyval::TypeValueExt,
};

duka_builtin_type_def! {
    type mod Brands
    name "Brands"
    doc "Brands module"

    fn {
        #[duka_builtin(doc = "Clear all nominal labels", count = 1)]
        fn Clear(v: Box<[TypeValue]>) -> TypeResult {
            let mut v = v.into_iter();
            let base = v.next().expect("Checked").to_type();
            let mut modified = DukaType::from_type(&base);
            modified.modifiers.clear_nominal_marks();
            plain(tv!(Type::Modified(Box::new(modified))))
        },
        #[duka_builtin(doc = "Give T the nominal label NAME, remove others if it has", count = 2)]
        fn With(v: Box<[TypeValue]>) -> TypeResult {
            let mut v = v.into_iter();
            let base = v.next().expect("Checked").to_type();
            let name = string_arg(&v.next().expect("Checked"))?;
            if name.is_empty() || name.contains("::") {
                return Err("WithBrand wants a non-empty name without `::`".to_owned());
            }
            let mut modified = DukaType::from_type(&base);
            modified.modifiers.set_nominal_mark(name);
            plain(tv!(Type::Modified(Box::new(modified))))
        },
        #[duka_builtin(doc = "Remove a nominal label by NAME", count = 2)]
        fn Remove(v: Box<[TypeValue]>) -> TypeResult {
            let mut v = v.into_iter();
            let base = v.next().expect("Checked").to_type();
            let name = string_arg(&v.next().expect("Checked"))?;
            if name.is_empty() || name.contains("::") {
                return Err("WithBrand wants a non-empty name without `::`".to_owned());
            }
            let mut modified = DukaType::from_type(&base);
            modified.modifiers.remove_nominal_mark(&name);
            plain(tv!(Type::Modified(Box::new(modified))))
        },
        #[duka_builtin(doc = "Add a nominal label NAME, `int ::len::`", count = 2)]
        fn Push(v: Box<[TypeValue]>) -> TypeResult {
            let mut v = v.into_iter();
            let base = v.next().expect("Checked").to_type();
            let name = string_arg(&v.next().expect("Checked"))?;
            if name.is_empty() || name.contains("::") {
                return Err("WithBrand wants a non-empty name without `::`".to_owned());
            }
            let mut modified = DukaType::from_type(&base);
            modified.modifiers.push_mark(TypeMark::Brand(Label::Nominal(name.into())));
            plain(tv!(Type::Modified(Box::new(modified))))
        },
        #[duka_builtin(doc = "Whether T has given brand", count = 2)]
        fn Has(v: Box<[TypeValue]>) -> TypeResult {
            let mut v = v.into_iter();
            let base = v.next().expect("Checked").to_type();
            let name = string_arg(&v.next().expect("Checked"))?;
            if name.is_empty() || name.contains("::") {
                return Err("HasBrand wants a non-empty name without `::`".to_owned());
            }
            let modified = DukaType::from_type(&base);
            let result = modified.modifiers.marks.iter().any(|v| matches!(v, TypeMark::Brand(Label::Nominal(n)) if &**n == name));
            plain(tv!(Type::Literal(ConstValue::Bool(result))))
        },
    }
}
