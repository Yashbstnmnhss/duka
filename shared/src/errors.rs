use crate::attributes::AttrError;
use crate::{constants::MAX_EXPANDING_DEPTH, types::SourceInfo};
use duka_macros::ThatError;
use std::cmp::Ordering;
use std::sync::Arc;
use std::{error::Error, fmt::Display, ops::Add};

#[derive(Debug, Clone, PartialEq, Eq, Copy, serde::Serialize, serde::Deserialize, Hash)]
pub struct Position {
    pub line: u32,
    pub column: u32,
    pub at_char: u32,
}
pub const START_LINE: u32 = 1;
pub const START_COLUMN: u32 = 1;
pub const START_CHAR: u32 = 0;

impl PartialOrd for Position {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}
impl Ord for Position {
    fn cmp(&self, other: &Self) -> Ordering {
        self.at_char.cmp(&other.at_char)
    }
}

impl Default for Position {
    fn default() -> Self {
        Self::START
    }
}
impl Position {
    pub const MAX: Self = Self {
        line: u32::MAX,
        column: u32::MAX,
        at_char: u32::MAX,
    };
    pub const START: Self = Self {
        line: START_LINE,
        column: START_COLUMN,
        at_char: START_CHAR,
    };

    #[inline]
    pub fn is_start(&self) -> bool {
        *self == Position::START
    }
    pub fn new_line(&mut self) {
        self.line += 1;
        self.column = START_COLUMN;
        self.at_char += 1;
    }
    pub fn step(&mut self) {
        self.column += 1;
        self.at_char += 1;
    }
}
impl Add<usize> for Position {
    type Output = Span;
    fn add(self, rhs: usize) -> Self::Output {
        Span {
            start: self,
            end: Position {
                line: self.line,
                column: self.column + rhs as u32,
                at_char: self.at_char + rhs as u32,
            },
        }
    }
}

impl Display for Position {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}:{}", self.line, self.column)
    }
}

#[derive(
    Debug,
    Clone,
    PartialEq,
    Copy,
    Default,
    serde::Serialize,
    serde::Deserialize,
    Hash,
    Eq,
    PartialOrd,
    Ord,
)]
/** 左闭右开 */
pub struct Span {
    pub start: Position,
    pub end: Position,
}

impl Span {
    pub const MAX: Self = Self {
        start: Position::MAX,
        end: Position::MAX,
    };
    pub const EMPTY: Self = Self {
        start: Position::START,
        end: Position::START,
    };
    #[inline]
    pub const fn offset(&self) -> (u32, u32) {
        let Position {
            line: l1,
            column: c1,
            ..
        } = self.start;
        let Position {
            line: l2,
            column: c2,
            ..
        } = self.end;
        (l2 - l1, c2 - c1)
    }
    pub fn char_len(&self) -> u32 {
        let from = self.start.at_char.min(self.end.at_char);
        let to = self.start.at_char.max(self.end.at_char);
        to - from
    }

    /// The smallest span that covers both, used to say "this happened somewhere
    /// in here" when the two are written apart.
    pub fn cover(&self, other: Self) -> Self {
        Self {
            start: if self.start.at_char <= other.start.at_char {
                self.start
            } else {
                other.start
            },
            end: if self.end.at_char >= other.end.at_char {
                self.end
            } else {
                other.end
            },
        }
    }
}

impl Display for Span {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}-{}", self.start, self.end)
    }
}
impl Add for Span {
    type Output = Self;
    fn add(self, rhs: Self) -> Self::Output {
        Self {
            start: self.start.min(rhs.start),
            end: self.end.max(rhs.end),
        }
    }
}

#[derive(Debug, Clone, PartialEq, ThatError)]
pub enum DukaErrorKind {
    #[error("[Lexer] {}")]
    Lexer(DukaLexerError),
    #[error("[Macro Expander] {}")]
    Macro(DukaMacroError),
    #[error("[Parser] {}")]
    Parser(DukaParserError),
    #[error("[Analyzer] {}")]
    Semantic(DukaSemanticError),
    #[error("[Incomplete Input] expected {}")]
    Incomplete(Box<str>),
}

impl DukaErrorKind {
    pub fn get_help(&self) -> String {
        match self {
            DukaErrorKind::Lexer(e) => e.get_help(),
            DukaErrorKind::Macro(e) => e.get_help(),
            DukaErrorKind::Parser(e) => e.get_help(),
            DukaErrorKind::Semantic(e) => e.get_help(),
            DukaErrorKind::Incomplete(e) => format!("Complete it with {e}"),
        }
    }
}

#[derive(Debug, Clone, PartialEq, ThatError)]
pub enum DukaSemanticError {
    #[error("Unsupported syntax: {}")]
    Unsupported(String),
    #[error("Got invalid UTF-8 string")]
    InvalidUTF8,
    #[error("Cannot use 'break' or 'continue' outside of a loop")]
    InvalidLoopFlowControl,
    #[error("This loop may not terminate")]
    MayNotTerminate,
    #[error("No member '{1}' on '{0}'")]
    NoSuchMember(Box<str>, Box<str>),
    /// Only a `do`-expression has a value a `break` could hand back; a loop is
    /// a statement and there is nowhere to put what a `break` carries.
    #[error("Cannot use 'break' with a value inside a loop, only in a 'do' block")]
    InvalidLoopBreakValue,
    #[error("Name {} is preserved")]
    PreservedName(Box<str>),
    #[error("Duplicated {} found: '{}' ")]
    DuplicatedItem(Box<str>, Box<str>),
    #[error("Invisible label '{}' for goto")]
    InvisibleGotoLabel(Box<str>),
    #[error("Cannot use var arg here")]
    InvalidVarArg,
    #[error("Type annotate '{}' is incompatible with initializer of type '{}'")]
    TypeMismatchEqual(String, String),
    /// A write to a name that already exists: the declaration is older than the
    /// value, so there is no initializer to speak of.
    #[error("Cannot assign a value of type '{}' to '{}'")]
    TypeMismatchAssign(String, String),
    /// A call given the wrong number of arguments. Kept apart from
    /// `TypeMismatchArg`, which is about a value of the wrong type.
    #[error("Expected {}, but got {}")]
    ArgumentCountMismatch(String, String),
    /// A declaration that names a type but gives no value. It starts as `nil`,
    /// so the annotation has to allow a nil; `local a: int` does not, and says
    /// so here rather than at the first read.
    #[error("'{0}' is declared '{1}' but starts with no value, and nil is not '{1}'")]
    DeclaredWithoutValue(Box<str>, String),
    #[error("This function annotated its return type, but not all path will return")]
    NotAllReturn,
    #[error("Try to assign a readonly value: '{0}' is immutable")]
    AssignReadonlyValue(Box<str>),

    #[error("Return type annotate '{}' is incompatible with returned value of type '{}'")]
    TypeMismatchReturn(String, String),
    #[error("Expected {}, but got {}")]
    TypeMismatchArg(String, String),
    #[error("Cannot infer the type argument '{0}', specify it explicitly")]
    TypeParamUnresolved(Box<str>),
    #[error("Expected {} type argument(s), got {}")]
    TypeArgArityMismatch(usize, usize),
    #[error("Type argument '{0}' does not satisfy its bound '{1}', got '{2}'")]
    TypeParamBoundViolated(Box<str>, String, String),
    #[error("This requirement does not hold: the concept expression answered false")]
    WhereConceptFailed,
    #[error("This requirement does not hold: the concept '{0}' answered false")]
    WhereNamedConceptFailed(Box<str>),
    #[error("This requirement does not hold: the concept '{0}({1})' answered false")]
    WhereNamedConceptFailedWithArgs(Box<str>, String),
    #[error("Type argument '{}' does not satisfy '{}', got '{}'")]
    WhereBoundViolated(Box<str>, String, String),
    #[error("Type alias '{0}' refers to itself")]
    CircularTypeAlias(Box<str>),
    /// A call through a value that is not a function. `any` and `unknown` are
    /// left alone: the first is the escape hatch, the second already said it
    /// knows nothing.
    #[error("A value of type '{}' is not callable")]
    NotCallable(Box<str>),
    #[error("Unknown type '{}' in annotation")]
    UnknownType(Box<str>),
    /// `Self` names the type that encloses the annotation, so it says nothing
    /// where no object or table encloses it.
    #[error("`Self` is only available inside an object or table type")]
    SelfOutsideType,
    /// `noImplicitAny`: a parameter written with no annotation has no type the
    /// checker can name. It is declared `unknown` -- usable, but every use
    /// towards a checked position has to say what it is first.
    #[error("Parameter '{0}' has no type: annotate it, or it reads as unknown")]
    ImplicitAnyParam(Box<str>),
    /// `noImplicitAny`: a name declared with no annotation and no value has
    /// nothing to read a type off. It is declared `unknown` -- assignable, but
    /// every read towards a checked position has to say what it is first.
    #[error(
        "'{0}' is declared with no type and no value, so it reads as unknown: annotate it or give it one"
    )]
    ImplicitAnyValue(Box<str>),
    #[error("Cannot splice '{}' into return slots with `...`")]
    CannotSplice(String),
    /// A construct that only means something at runtime was written where a
    /// type is expected. The type level is a subset of the expression language,
    /// and this is what says which subset.
    #[error("This cannot be evaluated where a type is expected")]
    TypePositionUnsupported,
    #[error("Unknown base '{}' in object declaration")]
    UnknownBase(Box<str>),
    #[error("Circular inheritance detected for object '{}'")]
    CircularExtends(Box<str>),
    #[error("Type function '{}' error: {}")]
    TypeFnError(Box<str>, Box<str>),
    /// `@declare` says what exists rather than what to build, so nothing under
    /// it is ever run. A value or a body written anyway is a declaration that
    /// was not what it looked like, and dropping it quietly would leave the
    /// writer with a name and no way to tell it is never assigned.
    #[error("'@declare' leaves '{}' with nothing to build, so it takes no value and no body")]
    DeclaredIsNotBuilt(Box<str>),
    #[error("circular require: {}")]
    CircularRequire(Box<str>),

    #[error("Invalid usage here: {}")]
    InvalidUsage(Box<str>, String),

    #[error("unknown attribute \"{}\"")]
    AttributeUndefined(Box<str>),
    #[error("duplicated attribute \"{}\"")]
    AttributeDuplicated(Box<str>),
    #[error("invalid argument in attribute \"{}\" for {}: {}")]
    AttributeInvalidArg(Box<str>, Box<str>, Box<str>),
    #[error("attribute \"{}\" has received too many argument(s)")]
    AttributeTooManyArg(Box<str>),
    #[error("attribute \"{}\" cannot be used here")]
    AttributeInvalidUsage(Box<str>),
    #[error("effect \"{0}\" is denied here")]
    EffectDenied(Box<str>),
    #[error("{0}")]
    DeprecatedUse(DeprecatedUseLint),
    #[error("{0}")]
    MustUseDiscarded(MustUseLint),
    #[error("\"{}\" is invalid for this enum: \"{}\"")]
    InvalidEnumVariant(Box<str>, String),
    #[error("this match leaves out: {}")]
    NonExhaustiveMatch(Box<str>),
    #[error("this match clause can never be reached")]
    UnreachableMatchClause,
}

#[derive(Debug, Clone, PartialEq)]
pub struct DeprecatedUseLint {
    pub name: Box<str>,
    pub reason: Box<str>,
    pub replacement: Box<str>,
}

impl std::fmt::Display for DeprecatedUseLint {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "'{}' is deprecated", self.name)
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct MustUseLint {
    pub name: Box<str>,
    pub reason: Box<str>,
}

impl std::fmt::Display for MustUseLint {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "The result of '{}' is never used", self.name)
    }
}

impl DukaSemanticError {
    pub fn from_attr_error(e: AttrError, attr_name: impl Into<Box<str>>) -> Self {
        match e {
            AttrError::BadUsage => Self::AttributeInvalidUsage(attr_name.into()),
            AttrError::Repeat => Self::AttributeDuplicated(attr_name.into()),
            AttrError::Undefined => Self::AttributeUndefined(attr_name.into()),
            AttrError::NoParamNeed => Self::AttributeTooManyArg(attr_name.into()),
            AttrError::Param(name, desc) => Self::AttributeInvalidArg(
                attr_name.into(),
                name.into_boxed_str(),
                desc.into_boxed_str(),
            ),
        }
    }

    pub fn get_help(&self) -> String {
        match self {
            DukaSemanticError::InvalidUsage(_, help) => {
                help.to_owned()
            }
            DukaSemanticError::InvalidEnumVariant(who, reason) => {
                format!("Variant \"{who}\" is invalid for \"{reason}\"")
            }
            DukaSemanticError::AssignReadonlyValue(who) => {
                format!("\"{who}\" is immutable here (\"{who}\" is a constant or something immutable), remove this assignment")
            }
            DukaSemanticError::EffectDenied(who) => {
                format!("An attribute with `deny({who})` or configuration in analyzer denied the effect in current scope")
            }
            DukaSemanticError::MayNotTerminate => {
                "This loop has a constant-true condition and no break, so it may run forever".to_owned()
            }
            DukaSemanticError::NoSuchMember(ty, member) => {
                format!("'{ty}' has no member '{member}'; its members are fixed by the table it was viewed from")
            }
            DukaSemanticError::NotAllReturn => {
                "Return type was defined here, but not all path has \"return\" statement".to_owned()
            }
            DukaSemanticError::Unsupported(_) => {
                "This feature is unsupported yet".to_owned()
            }
            DukaSemanticError::CannotSplice(_) => {
                "`...` takes a tuple: splice a type with one slot per returned value".to_owned()
            }
            DukaSemanticError::ImplicitAnyParam(name) => {
                format!("Write what \"{name}\" takes, like `{name}: int`")
            }
            DukaSemanticError::ImplicitAnyValue(name) => {
                format!("Write `local {name}: int` or `local {name} = 1`")
            }
            DukaSemanticError::CircularTypeAlias(name) => format!(
                "'{name}' is its whole definition, so it never gets down to a type: \
                 write the type out, or name the recursion through a record"
            ),
            DukaSemanticError::NotCallable(ty) => format!(
                "Only a function can be called, and this is '{ty}': narrow it first, \
                 or call the function it is meant to hold"
            ),
            DukaSemanticError::PreservedName(n) => {
                format!("\"{n}\" has special meaning, change it to another one")
            }
            DukaSemanticError::InvalidUTF8 => {
                "Duka supports UTF-8 string only".to_string()
            }
            DukaSemanticError::InvalidLoopFlowControl => {
                "Move it inside a 'for' or 'while' loop".to_string()
            }
            DukaSemanticError::InvalidLoopBreakValue => {
                "Write 'break' without a value, or move the block into a 'do ... end' expression".to_string()
            }
            DukaSemanticError::DuplicatedItem(what, who) => {
                format!("Duplicated {what} isn't supported, remove one of the {who}")
            }
            DukaSemanticError::InvisibleGotoLabel(label) => {
                format!(
                    "There is no available label {label} in nearest function scope, declare one in the same function scope or remove its goto"
                )
            }
            DukaSemanticError::InvalidVarArg => "Var arg can only be used in top or a function which declares '...' in its parameters list".to_string(),
            DukaSemanticError::TypeMismatchEqual(expected, actual) => {
                format!("Expected a value of type '{expected}', but got '{actual}'")
            }
            DukaSemanticError::TypeMismatchReturn(expected, actual) => {
                format!("Expected to return a value of type '{expected}', but got '{actual}'")
            }
            DukaSemanticError::TypeMismatchAssign(_, expected) => {
                format!("Write a value of type '{expected}' here, or widen the declaration the name was given")
            }
            DukaSemanticError::ArgumentCountMismatch(..) => {
                "Give the call the number of arguments the declaration takes".to_string()
            }
            DukaSemanticError::DeclaredWithoutValue(name, ty) => format!(
                "Write `local {name}: {ty} = ...` to give it one, or declare it \
                 `{ty}?` / `{ty} | nil` if it really starts nil"
            ),
            DukaSemanticError::TypeMismatchArg(..) => {
                "Give an argument of the type the declaration asks for".to_string()
            }
            DukaSemanticError::TypeParamUnresolved(name) => {
                format!("Annotate the call as `name.<SomeType>(...)` to make the type of '{name}' explicit")
            }
            DukaSemanticError::TypeParamBoundViolated(name, bound, candidate) => {
                format!("'{candidate}' is not a '{bound}', which is what '{name}' is declared to require")
            }
            DukaSemanticError::TypeArgArityMismatch(..) => {
                "Give exactly as many type arguments as the declaration has type parameters".to_string()
            }
            DukaSemanticError::WhereConceptFailed => "Concept expression is read for its truth, and \
                 `nil` and `false` are the only answers that fail. If this mentions a type \
                 parameter then it was decided too early and belongs at the call site".to_string(),
            DukaSemanticError::WhereNamedConceptFailed(e) => format!("\"{e}\" is read for its truth, and \
                 `nil` and `false` are the only answers that fail. If this mentions a type \
                 parameter then it was decided too early and belongs at the call site"
                ),
            DukaSemanticError::WhereNamedConceptFailedWithArgs(name, args) => format!(
                "\"{name}({args})\" is read for its truth, and `nil` and `false` are the only answers that fail"
            ),
            DukaSemanticError::WhereBoundViolated(name, bound, got) => format!(
                "'{name}' has to be a subtype of '{bound}', and '{got}' is not"
            ),
            DukaSemanticError::UnknownType(name) => {
                format!("Type '{name}' doesn't exist, declare an 'object' with that name first")
            }
            DukaSemanticError::SelfOutsideType => "Move this annotation inside the object or \
                 table it refers to, or write the type's own name"
                .to_string(),
            DukaSemanticError::TypePositionUnsupported => "A type position is the language \
                 the type functions are written in, so it can compute, branch and call, but \
                 not everything means anything at the type level"
                .to_string(),
            DukaSemanticError::UnknownBase(name) => {
                format!("Object '{name}' doesn't exist, declare it before using it as a base")
            }
            DukaSemanticError::CircularExtends(name) => {
                format!("Object '{name}' forms an inheritance cycle")
            }
            DukaSemanticError::TypeFnError(name, msg) => {
                format!("Type function '{name}' failed: {msg}")
            }
            DukaSemanticError::DeclaredIsNotBuilt(name) => format!(
                "'{name}' was written as something to build, so drop '@declare' -- or drop the \
                 body and the value, and declare only the name and its type"
            ),
            DukaSemanticError::CircularRequire(key) => {
                format!("Circular require: {key}")
            }
            DukaSemanticError::AttributeUndefined(who) => format!("\"{who}\" isn't a built-in attribute"),
            DukaSemanticError::AttributeDuplicated(who) => format!("Leave only one \"@{who}\" here"),
            DukaSemanticError::AttributeInvalidArg(who, name, _) => format!("Fix \"{name}\" in \"@{who}\""),
            DukaSemanticError::AttributeTooManyArg(who) => format!("Remove extra arguments in \"@{who}\""),
            DukaSemanticError::AttributeInvalidUsage(who) => format!("\"@{who}\" is invalid here"),
            DukaSemanticError::DeprecatedUse(lint) => {
                let mut help = if lint.replacement.is_empty() {
                    format!("Avoid using '{}'", lint.name)
                } else {
                    format!("Use '{}' instead of '{}'", lint.replacement, lint.name)
                };
                if !lint.reason.is_empty() {
                    help.push_str(": ");
                    help.push_str(&lint.reason);
                }
                help
            }
            DukaSemanticError::NonExhaustiveMatch(missing) => format!(
                "Add a clause for {missing}, or an `else` clause that covers the rest"
            ),
            DukaSemanticError::UnreachableMatchClause => "An earlier clause already \
                 matches everything this one could: remove this one, narrow the \
                 earlier one, or add a guard"
                .to_string(),
            DukaSemanticError::MustUseDiscarded(lint) => {
                let mut help = format!(
                    "Assign the result to a local, or write `local _ = {}(...)` to ignore it",
                    lint.name
                );
                if !lint.reason.is_empty() {
                    help.push_str(": ");
                    help.push_str(&lint.reason);
                }
                help
            }
        }
    }
}

impl From<DukaSemanticError> for DukaErrorKind {
    fn from(value: DukaSemanticError) -> Self {
        DukaErrorKind::Semantic(value)
    }
}

#[derive(Debug, Clone, PartialEq, ThatError)]
pub enum DukaParserError {
    #[error("Expected end of file")]
    ShouldBeEnd,
    #[error("Got invalid attribute \"{}\" when parsing: {}")]
    InvalidAttribute(Box<str>, Box<str>),
    #[error("Accepts literal only")]
    OnlyAcceptLiteral,
    #[error("Unexpected end of file, expected {}")]
    UnexpectedEnd(Box<str>),
    #[error("Found unknown bang keyword: {}")]
    UnknownBang(Box<str>),
    #[error("Unexpected token {got}, expected {expected}")]
    UnexpectedToken { got: Box<str>, expected: Box<str> },
    #[error("Duplicated name used: {}")]
    DuplicatedName(Box<str>),
    #[error("Found unknown operator: {}")]
    UnknownOperator(Box<str>),
    #[error("Invalid operator used: {}")]
    InvalidOperator(Box<str>),
    #[error("Too many parse errors ({0}), stop parsing")]
    TooManyErrors(usize),
    #[error("A required parameter cannot follow one with a default value")]
    RequiredAfterDefault,
    /// The source nests deeper than the parser is willing to recurse. Read as a
    /// diagnostic rather than a crash: the parser recurses with the source, and
    /// a pathological file would otherwise overflow the stack and take the
    /// whole process -- editor included -- down with it.
    #[error("Nesting is too deep (more than {0} levels)")]
    NestingTooDeep(usize),
}
impl DukaParserError {
    pub fn get_help(&self) -> String {
        match self {
            DukaParserError::InvalidAttribute(who, _) => {
                format!("The usage of {who} is invalid here")
            }
            DukaParserError::OnlyAcceptLiteral => {
                "Only compile-time literal (integer, float, string, boolean and nil) is supported here, dynamic expression isn't supported"
                    .to_string()
            }
            DukaParserError::ShouldBeEnd => {
                "Something useless is here, remove it".to_string()
            }
            DukaParserError::UnexpectedEnd(expected) => format!("Complete it with {expected}"),
            DukaParserError::UnknownBang(name) => {
                format!("Check typo or register a custom bang handler with name {name}")
            }
            DukaParserError::UnexpectedToken { got, expected } => {
                format!("This should be {expected} or other valid tokens, remove {got} and fix it")
            }
            DukaParserError::DuplicatedName(name) => {
                format!("Duplicated {name} here isn't supported to be duplicated, change the name of any of them")
            }
            DukaParserError::UnknownOperator(op) => {
                format!("Remove invalid operator \"{op}\", which isn't supported here")
            }
            DukaParserError::InvalidOperator(op) => {
                format!("Check the usage of {op}, such as its associativity, priority and so on")
            }
            DukaParserError::TooManyErrors(max) => {
                format!("Fix the first {max} errors and re-check, too many errors to display")
            }
            DukaParserError::NestingTooDeep(max) => format!(
                "Simplify it: brackets, blocks and types may nest at most {max} levels deep"
            ),
            DukaParserError::RequiredAfterDefault => {
                "Move the parameters with defaults after the required ones".to_string()
            }
        }
    }
}
impl From<DukaParserError> for DukaErrorKind {
    fn from(value: DukaParserError) -> Self {
        DukaErrorKind::Parser(value)
    }
}

#[derive(Debug, Clone, PartialEq, ThatError)]
pub enum DukaMacroError {
    #[error("Macro error: {}")]
    Custom(String),
    #[error("Invalid macro body")]
    InvalidMacroBody,
    #[error("Invalid parameters count: expected {}")]
    InvalidInputParameters(usize),
    #[error("Failed to load built-in macro")]
    FailedLoadBuiltin,
    #[error("Unknown parameter defined: named {}")]
    UnknownParameterDefined(Box<str>),
    #[error("Reached max depth of macro expanding: happened in {}")]
    ReachMaxDepth(Box<str>),
    #[error("Unknown macro: named {}")]
    UnknownMacro(Box<str>),
    #[error("Unknown built-in macro: named {}")]
    UnknownBuiltinMacro(Box<str>),
    #[error("Unexpected token in macro: expected {}")]
    UnexpectedToken(Box<str>),
    #[error("No \"ifdef\" for this else block")]
    SingleElse,
}
impl DukaMacroError {
    pub fn get_help(&self) -> String {
        match self {
            DukaMacroError::SingleElse => "An \"^#else\" needs a \"^#ifdef\" ahead of it".to_owned(),
            DukaMacroError::Custom(_) => "An error occurred inside this macro".to_owned(),
            DukaMacroError::InvalidMacroBody => "Starts with '->' and ends with ';' to define single line macro, or use '^#end' to end the multiple line macro".to_string(),
            DukaMacroError::InvalidInputParameters(count) => {
                format!("This macro requires at least {count} parameters")
            }
            DukaMacroError::FailedLoadBuiltin => {
                "This is a bug".to_string()
            }
            DukaMacroError::UnknownParameterDefined(name) => format!(
                "Define a parameter named {name}, or just remove the `$` references to {name}"
            ),
            DukaMacroError::ReachMaxDepth(in_name) => format!(
                "Check macro {in_name}, infinite recursion may happened there, the limitation is {}",
                MAX_EXPANDING_DEPTH
            ),
            DukaMacroError::UnknownMacro(name) => {
                format!("Define the {name} macro before calling it, or remove the calling")
            }
            DukaMacroError::UnknownBuiltinMacro(name) => format!(
                "No such built-in macro named {name}, check typo or remove the '!' marker if you want to call user's macro"
            ),
            DukaMacroError::UnexpectedToken(e) => format!("Use {e}"),
        }
    }
}
impl From<DukaMacroError> for DukaErrorKind {
    fn from(value: DukaMacroError) -> Self {
        DukaErrorKind::Macro(value)
    }
}

#[derive(Debug, Clone, PartialEq, ThatError)]
pub enum DukaLexerError {
    #[error("Reader error: {}")]
    ReaderError(Box<str>),
    #[error("Invalid integer format: {}")]
    InvalidInteger(Box<str>),
    #[error("Invalid float format: {}")]
    InvalidFloat(Box<str>),
    #[error("Unfinished string, {}")]
    UnfinishedString(Box<str>),
    #[error("Invalid escaped format: {}")]
    InvalidEscaped(Box<str>),
    #[error("Invalid unicode escaped: {}")]
    InvalidUnicodeEscaped(Box<str>),
    #[error("Invalid escaped format, expected {}")]
    UnexpectedEnd(Box<str>),
    #[error("Unexpected character: {}")]
    UnexpectedCharacter(char),
    #[error("Multiple line comment isn't finished, {}")]
    UnfinishedComment(Box<str>),
    #[error("Numeric pipeline isn't finished")]
    UnfinishedNumericPipeline,
    #[error("Unknown character has been read: {}")]
    UnknownCharacter(Box<str>),
    #[error("Invalid input: Input is not valid utf8")]
    InvalidUtf8,
}
impl DukaLexerError {
    pub fn get_help(&self) -> String {
        match self {
            DukaLexerError::UnfinishedNumericPipeline => "Numeric pipeline needs to be closed".to_string(),
            DukaLexerError::ReaderError(_) => "See error message".to_string(),
            DukaLexerError::InvalidInteger(_) => "The format of given integer is invalid, ensure you have used radix prefix or other things correctly".to_string(),
            DukaLexerError::InvalidFloat(_) => "The format of given float is invalid, ensure you have used e/E, point or other things correctly".to_string(),
            DukaLexerError::UnfinishedString(_) => "To finish the string, complete its terminator with the same pattern of its start".to_string(),
            DukaLexerError::InvalidEscaped(_) => "Check your escaped character in string".to_string(),
            DukaLexerError::InvalidUnicodeEscaped(_) => {
                "Badly use in \\u/\\U, ensure the code point is valid".to_string()
            }
            DukaLexerError::UnexpectedEnd(_) => "Complete the escaped pattern in string".to_string(),
            DukaLexerError::UnexpectedCharacter(c) => format!("Remove the invalid character: {c}"),
            DukaLexerError::UnfinishedComment(_) => "To finish the comment, complete its terminator with the same pattern of its start".to_string(),
            DukaLexerError::UnknownCharacter(_) => {
                "This shouldn't happen technically, bro...".to_string()
            }
            DukaLexerError::InvalidUtf8 => {
                "Check the encode of your input, duka only accept UTF-8 input".to_string()
            }
        }
    }
}

impl From<DukaLexerError> for DukaErrorKind {
    fn from(value: DukaLexerError) -> Self {
        DukaErrorKind::Lexer(value)
    }
}

/// How badly a diagnostic wants to be acted on.
///
/// A stage reports through [`DukaErrorLevel`], which is what it knows about its
/// own output. A reader of the diagnostics gets [`Severity`], which is the same
/// three-way answer without a stage's vocabulary attached to it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Severity {
    /// Something the language does not allow.
    Error,
    /// Allowed, but probably not what was meant.
    Warning,
    /// Worth knowing, and nothing to do about.
    Info,
}

impl Severity {
    /// Whether a diagnostic at this level stops the build.
    pub fn is_error(self) -> bool {
        matches!(self, Severity::Error)
    }
}

#[derive(Debug, Clone, PartialEq, Default)]
pub enum DukaErrorLevel {
    Warning,
    /// Worth knowing, and nothing to do about. A stage says this about a name
    /// it is unsure of but has decided not to complain about.
    Info,
    #[default]
    Error,
}

impl From<DukaErrorLevel> for Severity {
    fn from(level: DukaErrorLevel) -> Self {
        match level {
            DukaErrorLevel::Error => Severity::Error,
            DukaErrorLevel::Warning => Severity::Warning,
            DukaErrorLevel::Info => Severity::Info,
        }
    }
}

/// What a reader of the diagnostics is handed, whatever produced it.
///
/// A stage reports in its own words ([`DukaSpannedError`]) because that is the
/// shape the analyser speaks in. This is the shape everything downstream
/// speaks in: it carries the severity and nothing else the stage had a name
/// for, so a renderer -- miette in the command line, the editor's own protocol
/// over LSP -- can present it without knowing what an analyser is.
///
/// Deliberately knows nothing about any renderer. The source text travels with
/// it so that a renderer can quote it, but reading and drawing that text is the
/// renderer's own business.
#[derive(Debug, Clone, PartialEq)]
pub struct DukaDiagnose {
    kind: DukaErrorKind,
    severity: Severity,
    span: Span,
    source_info: Arc<SourceInfo>,
    related: Box<[(Box<str>, Span)]>,
}

impl DukaDiagnose {
    #[inline]
    pub fn kind(&self) -> &DukaErrorKind {
        &self.kind
    }

    #[inline]
    pub fn severity(&self) -> Severity {
        self.severity
    }

    #[inline]
    pub fn span(&self) -> Span {
        self.span
    }

    #[inline]
    pub fn source_info(&self) -> &Arc<SourceInfo> {
        &self.source_info
    }

    /// The places this diagnostic is about, each with what it is about there.
    ///
    /// A type mismatch is not only about the value that was found but about the
    /// type it was asked to be, and about whatever declared that type. A reader
    /// needs all three to act on it, so they travel together.
    #[inline]
    pub fn related(&self) -> &[(Box<str>, Span)] {
        &self.related
    }

    #[inline]
    pub fn is_error(&self) -> bool {
        self.severity.is_error()
    }
}

impl From<DukaSpannedError> for DukaDiagnose {
    fn from(err: DukaSpannedError) -> Self {
        Self {
            kind: err.kind,
            severity: err.level.into(),
            span: err.span,
            source_info: err.source_info,
            related: err.related,
        }
    }
}

impl std::fmt::Display for DukaDiagnose {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "[DukaError] {} in <{}>:{}",
            self.kind, self.source_info.name, self.span
        )
    }
}

impl std::error::Error for DukaDiagnose {}

impl FromIterator<DukaDiagnose> for DukaDiagnose {
    fn from_iter<I: IntoIterator<Item = DukaDiagnose>>(iter: I) -> Self {
        let mut iter = iter.into_iter();
        let first = iter
            .next()
            .expect("a Diagnose is built from a non-empty set of them");
        Self {
            kind: first.kind,
            severity: first.severity,
            span: first.span,
            source_info: first.source_info,
            related: first.related,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct DukaSpannedError {
    pub kind: DukaErrorKind,
    pub span: Span,
    pub level: DukaErrorLevel,
    pub source_info: Arc<SourceInfo>,
    pub related: Box<[(Box<str>, Span)]>,
}

impl DukaSpannedError {
    pub fn new(kind: DukaErrorKind, span: Span, source_info: impl Into<Arc<SourceInfo>>) -> Self {
        Self {
            kind,
            span,
            level: DukaErrorLevel::Error,
            source_info: source_info.into(),
            related: Box::new([]),
        }
    }
    pub fn related(self, related: impl Into<Box<[(Box<str>, Span)]>>) -> Self {
        Self {
            related: [self.related, related.into()].concat().into(),
            ..self
        }
    }
}

impl Error for DukaSpannedError {}
impl Display for DukaSpannedError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "[DukaError] {} in <{}>:{}",
            self.kind, self.source_info.name, self.span
        )
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct DukaIRError {
    pub kind: DukaIRErrorKind,
}
impl Error for DukaIRError {}
impl Display for DukaIRError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "[DukaCodegenError] {}", self.kind)
    }
}
impl From<DukaIRErrorKind> for DukaIRError {
    fn from(value: DukaIRErrorKind) -> Self {
        Self { kind: value }
    }
}

impl From<&'static str> for DukaIRError {
    fn from(value: &'static str) -> Self {
        Self {
            kind: DukaIRErrorKind::Custom(value.into()),
        }
    }
}

#[derive(Debug, ThatError, Clone, PartialEq)]
pub enum DukaIRErrorKind {
    #[error("{}")]
    Custom(String),
    #[error("Trying to modify a readonly item: {}")]
    TryModifyReadonly(Box<str>),
    #[error("Trying to assign a constant: {}")]
    TryAssignConst(Box<str>),
    #[error("Got invalid syntax: {}")]
    InvalidAST(Box<str>),
    #[error("Found unsolved goto: invalid label {}")]
    UnsolvedGoto(Box<str>),
    #[error("Found invalid control keyword out of any loop: {}")]
    OutOfLoop(Box<str>),
    #[error("Undefined variable: {}")]
    UndefinedVariable(Box<str>),
    #[error(
        "Got item defined by user: {}, try to use \"DukaAdapter\" with \"BangExpander\" to expand it first"
    )]
    InvalidUserDefined(Box<str>),
    #[error("Unsupported feature read: {}, try to use \"DukaAdapter\" to desugar it first")]
    UnsupportedFeature(Box<str>),
    #[error("Code used too many register: {got} > {limit}")]
    TooManyRegisters { got: usize, limit: usize },
    #[error("Code used too many local variables: {got} > {limit}")]
    TooManyLocals { got: usize, limit: usize },
    #[error("Got invalid address: {}")]
    InvalidAddress(usize),
    #[error("Invalid params for {}: expected {}, got {}")]
    InvalidParams(Box<str>, usize, usize),
    #[error(
        "Expr must be a constant expr, which can be a number, string, boolean or constant table"
    )]
    NotConstExpr,
    #[error("Trying to close a global variable: \"{}\" gets global and @close at same time")]
    CloseGlobal(Box<str>),
    #[error("Trying to close a constant: \"{}\" gets @const and @close at same time")]
    CloseConstant(Box<str>),
    #[error("Found duplicated label: #{}")]
    DuplicatedLabel(usize),
}
