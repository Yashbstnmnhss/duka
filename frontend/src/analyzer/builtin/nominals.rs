use duka_macros::duka_builtin_type_def;
use duka_shared::{
    dtype::{DukaType, Label, Nominal, Type, TypeMark},
    value::ConstValue,
};

use crate::analyzer::{
    TypeValue,
    builtin::arg::{TypeResult, plain, string_arg},
    typevalue::{self, TypeValueExt, nominal_value},
};

duka_builtin_type_def! {
    type mod Nominals
    name "Nominals"
    doc "Nominals module"

    fn {
        #[duka_builtin(doc = "Parse a nominal label name into its own userdata", count = 1)]
        fn New(v: Box<[TypeValue]>) -> TypeResult {
            let name = string_arg(&v[0])?;
            if name.is_empty() || name.contains("::") {
                return Err("Nominals.New wants a non-empty name without `::`".to_owned());
            }
            plain(nominal_value(Nominal(name.into())))
        },

        #[duka_builtin(doc = "Clear all nominal labels", count = 1)]
        fn Clear(v: Box<[TypeValue]>) -> TypeResult {
            let mut v = v.into_iter();
            let base = v.next().expect("Checked").to_type();
            let mut modified = DukaType::from_type(&base);
            modified.modifiers.clear_nominal_marks();
            plain(tv!(Type::Modified(modified)))
        },
        #[duka_builtin(doc = "Give T the nominal label NAME, remove others if it has", count = 2)]
        fn With(v: Box<[TypeValue]>) -> TypeResult {
            let mut v = v.into_iter();
            let base = v.next().expect("Checked").to_type();
            let name = string_arg(&v.next().expect("Checked"))?;
            if name.is_empty() || name.contains("::") {
                return Err("Nominals.With wants a non-empty name without `::`".to_owned());
            }
            let mut modified = DukaType::from_type(&base);
            modified.modifiers.set_nominal_mark(name);
            plain(tv!(Type::Modified(modified)))
        },
        #[duka_builtin(doc = "Remove a nominal label by NAME", count = 2)]
        fn Remove(v: Box<[TypeValue]>) -> TypeResult {
            let mut v = v.into_iter();
            let base = v.next().expect("Checked").to_type();
            let name = string_arg(&v.next().expect("Checked"))?;
            if name.is_empty() || name.contains("::") {
                return Err("Nominals.Remove wants a non-empty name without `::`".to_owned());
            }
            let mut modified = DukaType::from_type(&base);
            modified.modifiers.remove_nominal_mark(&name);
            plain(tv!(Type::Modified(modified)))
        },
        #[duka_builtin(doc = "Add a nominal label NAME, `int ::len::`", count = 2)]
        fn Push(v: Box<[TypeValue]>) -> TypeResult {
            let mut v = v.into_iter();
            let base = v.next().expect("Checked").to_type();
            let name = string_arg(&v.next().expect("Checked"))?;
            if name.is_empty() || name.contains("::") {
                return Err("Nominals.Push wants a non-empty name without `::`".to_owned());
            }
            let mut modified = DukaType::from_type(&base);
            modified.modifiers.push_mark(TypeMark::Label(Label::Nominal(Nominal(name.into()))));
            plain(tv!(Type::Modified(modified)))
        },
        #[duka_builtin(doc = "Whether T has given brand", count = 2)]
        fn Has(v: Box<[TypeValue]>) -> TypeResult {
            let mut v = v.into_iter();
            let value = v.next().expect("Checked");
            let name = string_arg(&v.next().expect("Checked"))?;
            if name.is_empty() || name.contains("::") {
                return Err("Nominals.Has wants a non-empty name without `::`".to_owned());
            }
            // A standalone nominal userdata carries the name itself, not in the
            // modifiers of its materialized string literal.
            let result = match typevalue::userdata_nominal(&value) {
                Some(nominal) => *nominal.0 == name,
                None => DukaType::from_type(&value.to_type())
                    .modifiers
                    .marks()
                    .iter()
                    .any(|v| matches!(v, TypeMark::Label(Label::Nominal(n)) if *n.0 == name)),
            };
            plain(tv!(Type::Literal(ConstValue::Bool(result))))
        },
    }
}
