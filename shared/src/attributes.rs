use std::{borrow::Cow, collections::HashMap, fmt::Display};

use duka_macros::bitflags;

use crate::{
    constants::catt,
    docs::{Doc, KeywordDoc, MetaInfoFlag},
    dtype::{Type, TypeKind},
    effects::{Effect, EffectParam, EffectSet},
    utils::OrError,
    value::{AttrConstValue, AttrValue, ConstValue},
};

#[derive(Debug, Clone)]
pub struct Attribute {
    id: usize,
    pub values: HashMap<String, AttrValue>,
}

impl Attribute {
    pub fn merge_values(&mut self, other: Attribute) -> Result<(), AttrError> {
        if other.id != self.id {
            return Ok(());
        }
        for (k, v) in other.values {
            self.set(&k, v)?;
        }
        Ok(())
    }

    #[inline]
    pub fn new(name: &str) -> Option<Self> {
        ATTRIBUTES.iter().position(|i| i.0 == name).map(|id| Self {
            id,
            values: HashMap::new(),
        })
    }
    #[inline]
    pub fn get_def(&self) -> &AttrDef {
        assert!(self.id < ATTRIBUTES.len());
        &ATTRIBUTES[self.id].1
    }
    pub fn get(&self, key: &str) -> Option<&AttrValue> {
        self.values.get(key)
    }
    pub fn set(&mut self, key: &str, val: AttrValue) -> Result<(), AttrError> {
        self.get_def()
            .params
            .is_some_and(|p| p.is_empty())
            .then_error(|| AttrError::NoParamNeed)?;
        let val = if let Some(i) = self.values.get_mut(key) {
            std::mem::take(i).merge_into(val)
        } else {
            val
        };
        self.get_def()
            .check_param(key, &val)
            .map_err(|desc| AttrError::Param(key.to_owned(), desc))?;
        self.values.insert(key.to_owned(), val);
        Ok(())
    }
}
impl Display for Attribute {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let name = ATTRIBUTES.get(self.id);
        if let Some((name, ..)) = name {
            write!(
                f,
                "@{name}{}",
                if self.values.is_empty() {
                    "".to_owned()
                } else {
                    format!(
                        "({})",
                        self.values
                            .iter()
                            .map(|(k, v)| {
                                format!(
                                    "{k}{}",
                                    match v {
                                        AttrValue::Single(AttrConstValue::Value(
                                            ConstValue::Bool(true),
                                        )) => "".to_owned(),
                                        AttrValue::Single(v) => format!(" = {v}"),
                                        AttrValue::Many(vs) => format!(
                                            "({})",
                                            vs.iter()
                                                .map(ToString::to_string)
                                                .collect::<Vec<_>>()
                                                .join(", ")
                                        ),
                                    }
                                )
                            })
                            .collect::<Vec<_>>()
                            .join(", ")
                    )
                }
            )
        } else {
            write!(f, "@unknown")
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DeprecatedInfo<'a> {
    pub reason: &'a str,
    pub replacement: &'a str,
}

#[derive(Debug, Clone, PartialEq)]
pub enum AttrReturns {
    Result,
    Exit,
}

#[inline]
pub fn get_returns(flags: &'static [MetaInfoFlag]) -> Option<AttrReturns> {
    flags.iter().find_map(|a| {
        (a.0 == catt::RETURNS)
            .then(|| match *a.1.first()? {
                catt::RETURNS_EXIT => Some(AttrReturns::Exit),
                catt::RETURNS_RESULT => Some(AttrReturns::Result),
                _ => None,
            })
            .flatten()
    })
}

#[inline]
pub fn get_effects(flags: &'static [MetaInfoFlag]) -> Option<EffectSet> {
    let mut set: Option<EffectSet> = None;
    for (key, values) in flags.iter() {
        if *key == catt::EFFECTS {
            for value in values.iter() {
                let effect_set = set.get_or_insert_with(EffectSet::default);
                if let Some(effect) = Effect::parse(value) {
                    let _ = effect_set.with(effect);
                } else if let Some(param) = EffectParam::parse(value) {
                    effect_set.with_param(param);
                }
            }
        } else if *key == "deny" {
            for value in values.iter() {
                if let Some(effect) = Effect::parse(value) {
                    let _ = set.get_or_insert_with(EffectSet::default).deny(effect);
                }
            }
        }
    }
    set
}

#[derive(Debug, Clone, Default)]
pub struct Attributes(
    Vec<Attribute>,
    bool, /* declare */
    bool, /* keywordish */
);

#[derive(Debug, Clone)]
pub enum AttrError {
    BadUsage,
    Repeat,
    Undefined,
    NoParamNeed,
    Param(String, String),
}

impl Attributes {
    pub fn inner(&self) -> &[Attribute] {
        &self.0
    }

    #[inline(always)]
    pub fn has_declare(&self) -> bool {
        self.1
    }
    #[inline(always)]
    pub fn has_keywordish(&self) -> bool {
        self.2
    }

    /// The `doc` attribute's text, with several runs joined in the order they
    /// were written.
    pub fn get_doc(&self) -> Option<Box<str>> {
        let id = ATTRIBUTES.iter().position(|i| i.0 == catt::DOC)?;
        let attr = self.0.iter().find(|i| i.id == id)?;
        let strings: Vec<&[u8]> = match attr.get("value")? {
            AttrValue::Single(AttrConstValue::StaticString(s)) => vec![s.as_bytes()],
            AttrValue::Single(AttrConstValue::Value(ConstValue::String(s))) => vec![s.as_ref()],
            AttrValue::Many(vs) => vs
                .iter()
                .filter_map(|v| match v {
                    AttrConstValue::StaticString(s) => Some(s.as_bytes()),
                    AttrConstValue::Value(ConstValue::String(s)) => Some(s.as_ref()),
                    _ => None,
                })
                .collect(),
            _ => return None,
        };
        if strings.is_empty() {
            return None;
        }
        let mut doc = Vec::new();
        for (i, s) in strings.iter().enumerate() {
            if i > 0 {
                doc.push(b'\n');
            }
            doc.extend_from_slice(s);
        }
        String::from_utf8(doc).ok().map(Box::from)
    }

    pub fn deprecated(&self) -> Option<DeprecatedInfo<'_>> {
        let id = ATTRIBUTES.iter().position(|i| i.0 == catt::DEPRECATED)?;
        let attr = self.0.iter().find(|i| i.id == id)?;
        Some(DeprecatedInfo {
            reason: attr
                .get("reason")
                .and_then(AttrValue::eval_to_str)
                .unwrap_or(""),
            replacement: attr
                .get("use")
                .and_then(AttrValue::eval_to_str)
                .unwrap_or(""),
        })
    }

    pub fn must_use_reason(&self) -> Option<&str> {
        let id = ATTRIBUTES.iter().position(|i| i.0 == catt::MUST_USE)?;
        let attr = self.0.iter().find(|i| i.id == id)?;
        Some(
            attr.get("reason")
                .and_then(AttrValue::eval_to_str)
                .unwrap_or(""),
        )
    }

    pub fn from_meta_flags(info: &'static [MetaInfoFlag]) -> Self {
        Self(
            info.iter()
                .filter_map(|i| {
                    let mut attr = Attribute::new(i.0)?;
                    for k in i.1 {
                        attr.set(
                            k,
                            AttrValue::Single(AttrConstValue::Value(ConstValue::Bool(true))),
                        )
                        .ok()?; // ignore
                    }
                    Some(attr)
                })
                .collect(),
            info.iter().any(|i| i.0 == catt::DECLARE),
            info.iter().any(|i| i.0 == catt::KEYWORDISH),
        )
    }

    pub const fn new() -> Self {
        Self(vec![], false, false)
    }

    pub fn get(&self, id: usize) -> Result<Attribute, AttrError> {
        let values = self.0.iter().filter(|i| i.id == id).fold(
            HashMap::<String, AttrValue>::new(),
            |mut a, b| {
                for (k, v) in &b.values {
                    if let Some(i) = a.get_mut(k) {
                        *i = std::mem::take(i).merge_into(v.clone());
                    } else {
                        a.insert(k.to_owned(), v.clone());
                    }
                }
                a
            },
        );
        Ok(Attribute { id, values })
    }
    pub fn append(&mut self, attr: Attribute) -> Result<(), AttrError> {
        if attr.id >= ATTRIBUTES.len() {
            return Err(AttrError::Undefined);
        }
        let name = ATTRIBUTES[attr.id].0;
        if let Some(who) = self.0.iter_mut().find(|i| i.id == attr.id)
            && let Some((_, def, _)) = ATTRIBUTES.get(attr.id)
        {
            if def.repeatable {
                who.merge_values(attr)?;
            } else {
                return Err(AttrError::Repeat);
            }
        } else {
            self.0.push(attr);
        }
        // the two flags are the attributes a reader asks about by name rather
        // than by id, so they are kept beside the list as well
        if name == catt::DECLARE {
            self.1 = true;
        } else if name == catt::KEYWORDISH {
            self.2 = true;
        }
        Ok(())
    }
}

#[derive(Debug, Clone)]
pub enum AttrStage {
    Parsing,
    Analysis,
    Adapting,
    Compilation,
}

#[derive(Debug, Clone)]
pub struct AttrParam(
    pub &'static str,
    pub Option<fn() -> Type>,
    pub Option<AttrValue>,
    pub Option<fn(&AttrValue) -> Option<&'static str>>,
);

bitflags! {
    #[all_variant]
    #[derive(Debug, Clone, Copy, PartialEq)]
    pub enum AttrUsage : u16 {
        Function,
        Object,
        Variable,
        TypeAlias,
        TypeFunction,
        Enum,
        Field,
        Parameter,
        Return,
        TypeParameter
    }
}

#[derive(Debug, Clone)]
pub struct AttrDef {
    usage: AttrUsageFlags,
    repeatable: bool,
    params: Option<&'static [AttrParam]>,
    stage: AttrStage,
}

impl AttrDef {
    pub const fn all() -> Self {
        Self {
            usage: AttrUsageFlags::all(),
            repeatable: true,
            params: None,
            stage: AttrStage::Adapting,
        }
    }
    #[inline]
    pub const fn new() -> Self {
        Self {
            repeatable: true,
            usage: AttrUsageFlags::empty(),
            params: None,
            stage: AttrStage::Adapting,
        }
    }

    pub fn check_param(&self, key: &str, val: &AttrValue) -> Result<(), String> {
        let Some(params) = self.params else {
            return Ok(()); // ignore
        };
        if let Some(p) = params.iter().find(|i| i.0 == key) {
            if let Some(ty) = &p.1 {
                let ty = ty();
                match val {
                    AttrValue::Many(_) => matches!(&ty.kind, TypeKind::Array(..))
                        .or_else_error(|| format!("Expected {ty}, got array"))?,
                    AttrValue::Single(s) => ty
                        .accepts(&s.type_of())
                        .or_else_error(|| format!("Expected {ty}, got {}", s.type_of()))?,
                }
            }

            if let Some(f) = &p.3
                && let Some(msg) = f(val)
            {
                return Err(msg.to_owned());
            }
            Ok(())
        } else {
            Ok(())
        }
    }

    #[inline]
    pub const fn params(mut self, params: &'static [AttrParam]) -> Self {
        self.params = Some(params);
        self
    }

    #[inline]
    pub const fn set_stage(mut self, stage: AttrStage) -> Self {
        self.stage = stage;
        self
    }
    #[inline]
    pub const fn set_usage(mut self, at: AttrUsageFlags) -> Self {
        self.usage = at;
        self
    }
    #[inline]
    pub const fn set_repeatable(mut self, val: bool) -> Self {
        self.repeatable = val;
        self
    }
    #[inline]
    pub const fn repeatable(&self) -> bool {
        self.repeatable
    }
    #[inline]
    pub const fn check(&self, at: AttrUsage) -> bool {
        self.usage.contains(at)
    }
    #[inline]
    pub const fn used_at(mut self, at: AttrUsage) -> Self {
        self.usage.insert(at);
        self
    }
}

macro_rules! attr {
    [@($name: expr)$(($($p: tt)*))?
        for $($ats: ident),*
        $(in $stage: ident)?
        $(repeat = $r: expr)?
        ;
        name = $dname: literal,
        doc = $doc: literal
    ] => {
        ($name, AttrDef::new()
            $(.used_at(attr!(#usage $ats)))*
            $(.set_stage(AttrStage::$stage))?
            $(.set_repeatable($r))?
            $(.params(attr!(#params $($p)*)))?,
            &KeywordDoc::Attribute {
                doc: Doc {
                    title: concat!(attr!(#doc $dname), attr!(#params_doc $($($p)*)?)),
                    content: $doc,
                    example: None
                },
                attr: $name
            }
        )
    };
    (#doc $name: literal) => {
        concat!("@", $name)
    };
    (#if ($($_: tt)+) ($($me: tt)*) ($($__: tt)*)) => {
        $($me)*
    };
    (#if () ($($_: tt)*) ($($me: tt)*)) => {
        $($me)*
    };
    (#params_doc) => {""};
    (#params_str ($($t: tt)*)) => {
        $($t)+
    };
    (#params_str ($($h: tt)*); $(($($r: tt)*));+) => {
        concat!($($h)+, ", ", attr!(#params_str $(($($r)+));+))
    };
    (#params_doc $($k: ident $(: $ty: ident)? $(with($c: expr))? $(= $de: expr)?),*) => {
        concat!("(", attr!(#params_str $((concat!(stringify!($k), attr!(#if ($($de)?) ("?") ("")))));+), ")")
    };
    (#option) => {None};
    (#option $($t: tt)+) => {Some($($t)+)};
    (#usage All) => { AttrUsage::All };
    (#usage $other: ident) => { AttrUsage::$other };
    (#params) => {
        &[]
    };
    (#params $($k: ident $(: $ty: ident)? $(with($c: expr))? $(= $de: expr)?),+) => {
        &[
            $(AttrParam(
                stringify!($k),
                attr!(#option $(|| Type::$ty)?),
                attr!(#option $($de)?),
                attr!(#option $($c)?)
            )),+
        ]
    }
}

pub const ATTRIBUTES: &[(&str, AttrDef, &KeywordDoc)] = &[
    attr!(
        @(catt::FLAGS)()
        for Enum in Adapting;
        name = "flags", doc = "Make a bit flags based on this enum."
    ),
    attr!(
        @(catt::DEPRECATED)(
            reason: String = AttrValue::Single(AttrConstValue::StaticString(Cow::Borrowed("This item has been deprecated"))),
            use: String = AttrValue::Single(AttrConstValue::StaticString(Cow::Borrowed("")))
        )
        for All in Analysis;
        name = "deprecated", doc = "Marks this item deprecated."
    ),
    attr!(
        @(catt::MUST_USE)(
            reason: String = AttrValue::Single(AttrConstValue::StaticString(Cow::Borrowed("This value must be used")))
        )
        for Function, TypeFunction in Analysis
        repeat = false;
        name = "must_use", doc = "Marks the result of this function cannot be discarded directly."
    ),
    attr!(@(catt::EFFECTS) for Function in Analysis
        repeat = false;
        name = "effects", doc =
        r#"Declares the effects this function has. What is written is what is known; the rest stays unknown and is completed from the body.
An effect atom is one of `mutable`, `external`, `throw`, `diverge`, `nondet`, `control`; a bare list marks them, and `deny(...)` excludes them:
`@effects(mutable, external)` and `@effects(deny(throw, control))`. Denying every atom is a pure function. Nothing written means the checker infers the whole set."#),
    attr!(@(catt::DOC)(value) for All in Parsing;
        name = "doc", doc = "Documentation attached to a declaration. `---` lines are sugar for this attribute"),
    attr!(@(catt::KEYWORDISH)() for Function in Analysis;
        name = "keywordish", doc = "The declaration reads as a **keyword** rather than as a name"),
    attr!(@(catt::CONST)() for Variable in Compilation; name = "const", doc = "Marks a variable to be a constant. This variable will be immutable"),
    attr!(@(catt::CLOSE)() for Variable in Compilation; name = "close", doc = "Marks a variable to be closed automatically"),
    attr!(
        @(catt::INLINE)(always = AttrValue::Single(AttrConstValue::Value(ConstValue::Bool(false))))
        for Function in Adapting;
        name = "inline", doc = "Hints the generator to make this function **inline** if possible"
    ),
    attr!(
        @(catt::DATA)(frozen: Bool = AttrValue::Single(AttrConstValue::Value(ConstValue::Bool(false))))
        for Object in Adapting
        repeat = false;
        name = "data", doc = "Automatically generate `init()`, `__eq`, `__tostring` based on properties defined"
    ),
    attr!(
        @(catt::DECLARE)()
        for Function, Object, Variable, TypeAlias, TypeFunction in Parsing
        repeat = false;
        name = "declare", doc =
r#"Says what exists rather than what to build. 
The signature is written down and nothing is generated, so this is a note the type checker and every reader of the code get to see; the thing itself is expected to be there already, put there by the host, or by another module. 
A declared function takes no body and a declared value takes no value, because there would be nothing to do with either. 
A declaration with no annotation says nothing rather than saying `nil`, and one with no return annotation returns nothing

- `@declare export` is how a module hands a promise on: the importer gets the signature and calls it as a function, while the module itself writes no `export` for it and the name is `nil` there. 
- `RequireType(\"m\").f` asks a declaration for the shape it promised, the way it asks a type alias for a type -- and reads through as far as you like, each dot checked on its own
"#
    ),
    attr!(
        @(catt::RETURNS)
        for Function in Analysis
        repeat = false;
        name = "returns", doc =
r#"Says what the return slots stand for. 
- `result`: the return values follow the **Result Protocol**, the first is whether the call succeeded and the rest are its own values. 
- `exit`: nothing comes back and nothing after the call means anything either, so there is no question of what it returned.
"#
    ),
    attr!(
        @(catt::CONCEPT)()
        for TypeFunction in Analysis
        repeat = false;
        name = "concept", doc = r#"Marks this type function a concept"#
    ),
];

pub fn attr_doc(name: &str) -> Option<&'static Doc> {
    ATTRIBUTES
        .iter()
        .find_map(|i| (i.0 == name).then_some(i.2.get_doc()))
}
