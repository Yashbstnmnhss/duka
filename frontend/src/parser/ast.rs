use std::{
    fmt::Display,
    ops::{Add, BitAnd, BitOr, Div, Mul, Sub},
};

use duka_macros::{Info, SpanMut, Visitor, VisitorMut, binops};
use serde::{Deserialize, Serialize};

use crate::{
    analyzer::typeexpr,
    lexer::token::{Token, TokenKind},
};
use crate::{
    analyzer::{Visit, VisitMut, Visitor, VisitorMut},
    lexer::span_mut::SpanMut,
};
use duka_shared::{
    constants::{catt, ccallish, cpar, ctype},
    dtype::{
        CmpOp, DukaType, FunctionKind, FunctionType, Kind, KindShape, NoExt, Quant, Type, TypeKind,
        TypeVarBehavior, TypeVarMode, self_marker,
    },
    effects::EffectSet,
    errors::Span,
    types::{BinOp, LogicDatabase, LogicOp, Pipeline, SourceInfo, Spanned, SysCall, UnOp},
    value::{AttrConstValue, AttrValue, ConstValue},
};

#[derive(Debug, PartialEq, Clone, SpanMut)]
pub enum ExprOrStmt {
    Expr(Node),
    Stmt(Node),
}
impl ExprOrStmt {
    pub fn get_span(&self) -> Span {
        match self {
            Self::Expr(Node(_, sp)) => *sp,
            Self::Stmt(Node(_, sp)) => *sp,
        }
    }
    pub fn into_block(self) -> Block {
        match self {
            Self::Expr(Node(ek, sp)) => {
                Block([Node(NodeKind::Return([Node(ek, sp)].into(), false), sp)].into())
            }
            Self::Stmt(s) => Block([s].into()),
        }
    }
}

#[derive(
    Debug, PartialEq, Default, Clone, Visitor, VisitorMut, SpanMut, Serialize, Deserialize,
)]
#[ast(node)]
pub struct Node(pub NodeKind, #[nonvisiting] pub Span);
impl Mul<NodeKind> for Span {
    type Output = Node;
    fn mul(self, rhs: NodeKind) -> Self::Output {
        Node(rhs, self)
    }
}
/// A statement and an expression are one node. What a position accepts is
/// `#[tag(stmt_only)]` rather than a different type.
pub type Expr = Node;
pub type Stmt = Node;

#[derive(
    Debug, PartialEq, Default, Info, Clone, Visitor, VisitorMut, SpanMut, Serialize, Deserialize,
)]
pub enum NodeKind {
    #[default]
    #[tag(empty)]
    #[tag(tcx)]
    Empty,

    #[tag(sugar)]
    #[tag(user)]
    BangCollected(#[nonvisiting] BangCollected),

    #[tag(stmt_only)]
    #[tag(tcx)]
    Expr(Box<Node>),
    #[tag(tcx)]
    Call(Box<Node>, Box<[Node]>),

    #[tag(stmt_only)]
    Label(#[nonvisiting] Name),
    #[tag(stmt_only)]
    Goto(#[nonvisiting] Name),
    /// (label, values, banged)
    #[tag(stmt_only)]
    #[tag(tcx)]
    Break(
        #[nonvisiting] Option<Name>,
        Box<[Node]>,
        #[nonvisiting] bool,
    ),
    #[tag(stmt_only)]
    #[tag(tcx)]
    Continue(#[nonvisiting] Option<Name>),
    /* (values, banged) */
    #[tag(stmt_only)]
    #[tag(tcx)]
    Return(Box<[Node]>, #[nonvisiting] bool),

    #[tag(stmt_only)]
    #[tag(sugar)]
    Object(Box<ObjectDef>),
    #[tag(stmt_only)]
    #[tag(sugar)]
    Enum(Box<EnumDef>),
    #[tag(stmt_only)]
    #[tag(sugar)]
    Export(Box<Node>),

    #[tag(tcx)]
    If(If),

    #[tag(tcx)]
    VarArg,
    #[tag(tcx)]
    Literal(#[nonvisiting] ConstValue),
    #[tag(tcx)]
    Access(Box<Path>),
    SysCall(#[nonvisiting] SysCall),

    #[tag(tcx)]
    Table(Box<[Field]>),
    #[tag(tcx)]
    Array(Box<[Node]>),
    /// ```lua
    /// fn(a) -> a
    /// ```
    Function(FuncBody, #[nonvisiting] Attrs),

    #[tag(tcx)]
    Unary(Box<Node>, #[nonvisiting] UnOp),
    #[tag(tcx)]
    Binary(Box<Node>, Box<Node>, #[nonvisiting] BinOp),
    #[tag(typesys)]
    #[tag(tcx)]
    TypeLit(#[nonvisiting] TypeDesc),

    #[tag(sugar)]
    BangDo(BangDoNode),
    #[tag(sugar)]
    Linq(Linq),
    #[tag(sugar)]
    #[tag(tcx)]
    Match(Match),

    /// var, start value, condition, step, body
    #[tag(tcx)]
    ForNumeric(
        Path,
        Box<Node>,
        Box<Node>,
        Option<Box<Node>>,
        #[block(loop_stmt)]
        #[block_mut]
        Box<Block>,
        #[nonvisiting] Option<Name>,
    ),
    #[tag(tcx)]
    ForGeneric(
        Box<[Path]>,
        Box<[Node]>,
        #[block(loop_stmt)]
        #[block_mut]
        Box<Block>,
        #[nonvisiting] bool, /* banged? */
        #[nonvisiting] Option<Name>,
    ),
    #[tag(tcx)]
    While(
        Box<Node>,
        #[block(loop_stmt)]
        #[block_mut]
        Box<Block>,
        #[nonvisiting] bool, /* banged? */
        #[nonvisiting] Option<Name>,
    ),
    /// ```lua
    /// do ::name::
    /// ...
    /// end
    /// ```
    #[tag(tcx)]
    Do(
        #[block(do_stmt)]
        #[block_mut]
        Box<Block>,
        #[nonvisiting] bool, /* banged? */
        #[nonvisiting] Option<Name>,
    ),

    ///```lua
    /// var = 1
    /// ```
    #[tag(stmt_only)]
    #[tag(tcx)]
    Assign(Box<[Path]>, Box<[Node]>),
    ///```lua
    /// local var = 1
    /// global var = 2
    /// ```
    #[tag(stmt_only)]
    #[tag(tcx)]
    Define(
        #[nonvisiting] Box<[AttrTypedName]>,
        Box<[Node]>,
        #[nonvisiting] bool, /* is global? */
        #[nonvisiting] bool, /* banged ? */
    ),
    #[tag(stmt_only)]
    #[tag(sugar)]
    ///```lua
    /// local { a, b, c = [a, b, c] } = table
    /// ```
    Destructing(
        Destructuring,
        Box<Node>,
        #[nonvisiting] bool, /* is global? */
    ),
    ///```lua
    /// [global] function a(b)
    /// ...
    /// end
    /// ```
    #[tag(stmt_only)]
    FunctionDecl(
        Path,
        #[nonvisiting] Attrs,
        Box<FuncBody>,
        #[nonvisiting] bool,
    ),
    #[tag(stmt_only)]
    #[tag(typesys)]
    #[tag(tcx)]
    ///```ts
    /// type Alias = int | string
    /// ```
    TypeAlias(#[nonvisiting] AttrName, #[nonvisiting] Box<TypeDesc>),
    #[tag(stmt_only)]
    #[tag(typesys)]
    ///```ts
    /// type function F(a, b) -> type
    ///     return a | b
    /// end
    /// ```
    TypeFunction(
        #[nonvisiting] AttrName,
        #[nonvisiting] Box<[TypeFnParam]>,
        #[nonvisiting] Box<FuncBody>,
    ),
    #[tag(stmt_only)]
    #[tag(typesys)]
    ///```ts
    /// type function List(t) = { head: t, tail: List(t)? }
    /// ```
    InlineTypeFunction(
        #[nonvisiting] AttrName,
        #[nonvisiting] Box<[TypeFnParam]>,
        #[nonvisiting] Box<TypeDesc>,
    ),
}
impl NodeKind {
    pub const fn is_banged(&self) -> bool {
        matches!(
            self,
            Self::Define(.., true)
                | Self::While(.., true, _)
                | Self::ForGeneric(.., true, _)
                | Self::Return(.., true)
                | Self::Do(.., true, _)
        )
    }

    #[inline]
    pub fn is_breakable_do(&self) -> bool {
        !matches!(self, Self::Do(_, _, Some((name, _))) if name == cpar::NOLAB)
    }

    #[inline]
    pub fn is_const(&self) -> bool {
        matches!(self, Self::Literal(lit) if lit.is_const())
    }

    #[inline]
    pub const fn is_self_call(&self) -> bool {
        matches!(self, Self::Access(path) if path.is_self_call())
    }
    #[inline]
    pub fn is_fake_call(&self) -> bool {
        matches!(self, Self::Access(path) if path.is_fake_call())
    }
    #[inline]
    pub fn is_callish(&self) -> Option<&'static str> {
        if let Self::Access(path) = self {
            path.is_callish()
        } else {
            None
        }
    }
}

#[derive(
    Debug, PartialEq, Clone, Visitor, VisitorMut, SpanMut, Serialize, Deserialize, Default,
)]
pub struct FuncBody(
    #[nonvisiting] pub Box<[Param]>,
    #[nonvisiting] pub Box<[TypeParam]>,
    #[nonvisiting] pub Option<ReturnAnnotation>,
    pub Box<[WhereClause]>,
    #[block(func)]
    #[block_mut]
    pub Box<Block>,
);
impl FuncBody {
    pub fn has_var_arg(&self) -> bool {
        self.0
            .iter()
            .any(|p| matches!(p, Param::Var(..) | Param::Pack(..)))
    }
    pub fn named_params(&self) -> impl Iterator<Item = (&Name, Option<&TypeDesc>)> {
        self.0.iter().filter_map(|p| match p {
            Param::Named(name, ty, _) => Some((name, ty.as_ref())),
            _ => None,
        })
    }
    /// The name a rest parameter collects its types into, `...: Ts`
    pub fn var_arg_bind(&self) -> Option<&Name> {
        self.0.iter().find_map(|p| match p {
            Param::Var(_, Some(name)) => Some(name),
            _ => None,
        })
    }
}

#[derive(Debug, PartialEq, Clone, Serialize, Deserialize, SpanMut)]
pub struct ReturnAnnotation {
    pub tys: Box<[TypeDesc]>,
    pub var_arg: bool,
    /// `...Rs` / `(T, ...Rs)`: the name the open tail collects into
    pub var_arg_bind: Option<Name>,
    pub span: Span,
    pub ensure: Option<Spanned<Box<Expr>>>,
    pub concept: bool,
}

#[derive(
    Debug, PartialEq, Clone, Default, Visitor, VisitorMut, SpanMut, Serialize, Deserialize,
)]
pub struct If(
    pub IfClause,
    #[block(if_clauses)] pub Box<[IfClause]>,
    #[block(if_else)]
    #[block_mut]
    pub Option<Box<Block>>,
);
#[derive(
    Debug, PartialEq, Clone, Default, Visitor, VisitorMut, SpanMut, Serialize, Deserialize,
)]
pub struct IfClause(
    #[block(if_clause)]
    #[block_mut]
    pub Box<Block>,
    pub Box<Expr>,
);

#[derive(Debug, PartialEq, Default, Clone, Visitor, SpanMut, Serialize, Deserialize)]
pub struct Block(pub Box<[Stmt]>);
impl VisitMut for Block {
    fn visit_mut<V: VisitorMut>(&mut self, visitor: &mut V) {
        visitor.visit_block(self);
    }
}
impl Block {
    pub fn empty() -> Self {
        Self(Box::new([]))
    }
    pub const fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
    pub fn always_returns(&self) -> bool {
        self.0.last().is_some_and(|last| node_exits(&last.0))
    }
}

fn node_exits(node: &NodeKind) -> bool {
    match node {
        NodeKind::Return(..) | NodeKind::Break(..) => true,
        NodeKind::Expr(inner) => node_exits(&inner.0),
        NodeKind::Do(body, ..) => body.always_returns(),
        NodeKind::If(if_) => {
            if_.2.is_some()
                && if_.0.0.always_returns()
                && if_.1.iter().all(|clause| clause.0.always_returns())
        }
        NodeKind::Match(m) => m.2.is_some() && m.1.iter().all(|clause| clause.1.always_returns()),
        NodeKind::While(_, _, banged, _) => *banged,
        _ => false,
    }
}

#[derive(Debug, PartialEq, Clone, Visitor, VisitorMut, SpanMut, Serialize, Deserialize)]
pub struct Match(
    pub Box<Expr>,
    pub Box<[MatchClause]>,
    #[block(match_else)]
    #[block_mut]
    pub Option<Box<Block>>,
);
#[derive(Debug, PartialEq, Clone, Visitor, VisitorMut, SpanMut, Serialize, Deserialize)]
pub struct MatchClause(
    pub Pattern,
    #[block(match_clause)]
    #[block_mut]
    pub Box<Block>,
);

#[derive(Debug, PartialEq, Clone, Visitor, VisitorMut, SpanMut, Serialize, Deserialize)]
pub enum Destructuring {
    #[nonvisiting]
    Name(Name, Option<TypeDesc>), // no default value supported here
    Table(Box<[DestructingTableTerm]>),
    Array(Box<[DestructingTerm]>),
    Variant(
        #[nonvisiting] Path,
        #[nonvisiting] Box<[TypeDesc]>,
        Box<[DestructingTerm]>,
    ),
}

impl Display for Destructuring {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Destructuring::Name((n, _), td) => {
                write!(f, "{n}")?;
                if let Some(td) = td {
                    write!(f, ": {td}")?;
                }
                Ok(())
            }
            Destructuring::Variant(path, _, terms) => write!(
                f,
                "{}({})",
                path,
                terms
                    .iter()
                    .map(|t| t.to_string())
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
            Destructuring::Table(terms) => {
                write!(
                    f,
                    "{{ {} }}",
                    terms
                        .iter()
                        .map(|s| s.to_string())
                        .collect::<Vec<_>>()
                        .join(", ")
                )
            }
            Destructuring::Array(terms) => write!(
                f,
                "[{}]",
                terms
                    .iter()
                    .map(|s| s.to_string())
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
        }
    }
}

#[derive(Debug, PartialEq, Clone, Visitor, VisitorMut, SpanMut, Serialize, Deserialize)]
pub struct DestructingTableTerm(#[nonvisiting] pub Name, pub DestructingTerm);

impl Display for DestructingTableTerm {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} = {}", self.0.0, self.1)
    }
}

#[derive(Debug, PartialEq, Clone, Visitor, VisitorMut, SpanMut, Serialize, Deserialize)]
pub enum DestructingTerm {
    Bind(
        #[nonvisiting] Name,
        #[nonvisiting] Option<TypeDesc>,
        Option<Box<Expr>>,
    ),
    /// `_` -- read and thrown away. Its own variant rather than a name, because a
    /// name is in scope after the statement and `_` is not.
    #[nonvisiting]
    Ignored(Span, Option<TypeDesc>),
    /// `...` -- everything the pattern did not reach, bound to the name beside it
    /// where there is one. `...` alone collects nothing.
    Rest(#[nonvisiting] Option<Name>, #[nonvisiting] Span),
    Term(Destructuring),
    /// A nested pattern that carries its own annotation and/or default:
    /// `{x, y}: T ?? d`. Kept apart from `Term` so the common case stays a
    /// plain pattern with no suffix.
    Group(
        Box<Destructuring>,
        #[nonvisiting] Option<TypeDesc>,
        Option<Box<Expr>>,
    ),
}
impl Display for DestructingTerm {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            DestructingTerm::Bind((n, _), ty, dv) => {
                write!(f, "{n}")?;
                if let Some(ty) = ty {
                    write!(f, ": {ty}")?;
                }
                if dv.is_some() {
                    write!(f, " = ...")?;
                }
                Ok(())
            }
            DestructingTerm::Ignored(_, ty) => {
                write!(f, "_")?;
                if let Some(ty) = ty {
                    write!(f, ": {ty}")?;
                }
                Ok(())
            }
            DestructingTerm::Rest(Some((who, _)), _) => write!(f, "...{who}"),
            DestructingTerm::Rest(None, _) => write!(f, "..."),
            DestructingTerm::Term(de) => write!(f, "{de}"),
            DestructingTerm::Group(de, ty, dv) => {
                write!(f, "{de}")?;
                if let Some(ty) = ty {
                    write!(f, ": {ty}")?;
                }
                if dv.is_some() {
                    write!(f, " ?? ...")?;
                }
                Ok(())
            }
        }
    }
}

/// The predicate inside a type-context `where(...)`. Kept as syntax so it can
/// stand alone as a pattern value before `&` attaches it to a base type.
#[derive(Debug, PartialEq, Clone, Serialize, Deserialize)]
pub enum TypePatternDesc {
    /// `> 5`, `<= 5`, `~= 3`
    Compare(CmpOp, Box<Expr>, Span),
    /// `len > 5`, `len <= 3`: string length comparison
    LenCompare(CmpOp, Box<Expr>, Span),
    /// `regex("..")`, `len_ge(3)`, `range(1, 5)`
    Call(Box<str>, Box<[Expr]>, Span),
    /// `a and b`
    And(Box<TypePatternDesc>, Box<TypePatternDesc>, Span),
    /// `a or b`
    Or(Box<TypePatternDesc>, Box<TypePatternDesc>, Span),
    /// `not a`
    Not(Box<TypePatternDesc>, Span),
    /// `1..3` / `1..=3`
    Range(Box<Expr>, Box<Expr>, bool, Span),
    /// `forall <pred>` / `exists <pred>`: quantify the predicate over the
    /// elements of the base container.
    Quant(Quant, Box<TypePatternDesc>, Span),
    /// `field(name, <pred>)`: the member satisfies the predicate.
    Field(Box<Expr>, Box<TypePatternDesc>, Span),
}

impl SpanMut for TypePatternDesc {
    fn span_mut(&mut self, f: &mut dyn FnMut(&mut Span)) {
        match self {
            TypePatternDesc::Compare(_, e, s) | TypePatternDesc::LenCompare(_, e, s) => {
                e.span_mut(f);
                f(s);
            }
            TypePatternDesc::Call(_, args, s) => {
                args.span_mut(f);
                f(s);
            }
            TypePatternDesc::And(a, b, s) | TypePatternDesc::Or(a, b, s) => {
                a.span_mut(f);
                b.span_mut(f);
                f(s);
            }
            TypePatternDesc::Not(a, s) => {
                a.span_mut(f);
                f(s);
            }
            TypePatternDesc::Range(a, b, _, s) => {
                a.span_mut(f);
                b.span_mut(f);
                f(s);
            }
            TypePatternDesc::Quant(_, inner, s) => {
                inner.span_mut(f);
                f(s);
            }
            TypePatternDesc::Field(name, inner, s) => {
                name.span_mut(f);
                inner.span_mut(f);
                f(s);
            }
        }
    }
}

impl TypePatternDesc {
    pub fn span(&self) -> Span {
        match self {
            TypePatternDesc::Compare(_, _, s)
            | TypePatternDesc::LenCompare(_, _, s)
            | TypePatternDesc::Call(_, _, s)
            | TypePatternDesc::And(_, _, s)
            | TypePatternDesc::Or(_, _, s)
            | TypePatternDesc::Not(_, s)
            | TypePatternDesc::Range(_, _, _, s)
            | TypePatternDesc::Quant(_, _, s)
            | TypePatternDesc::Field(_, _, s) => *s,
        }
    }
}

/// guard mode
pub type Pattern = (PatternTerm, Option<Box<Expr>>);
#[derive(Debug, PartialEq, Clone, Visitor, VisitorMut, SpanMut, Serialize, Deserialize)]
pub enum PatternTerm {
    /// `123`
    Constant(Box<Expr>),
    /// `local name: type`
    Bind(#[nonvisiting] Name, #[nonvisiting] Option<TypeDesc>),
    /// `|> func() then (subs)`
    Call(#[nonvisiting] Pipeline, Box<Expr>, Option<Box<PatternTerm>>),
    /// `> 2`
    Compare(#[nonvisiting] BinOp, Box<Expr>),
    /// `{ 1, ..., 5, _, _, a = local var, [true] = |> func }`
    Table(Box<[PatternFieldTerm]>),
    /// also for array `[ 1, ..., 5 ]`
    Array(Box<[PatternArrayTerm]>),
    /// `> 2 and < 5`
    Compound(Box<PatternTerm>, Box<PatternTerm>, #[nonvisiting] PatternOp),
    /// `not ...`
    Not(Box<PatternTerm>),

    /// `Array(inner)`, `Table(k, v)` (type-context only)
    Type(#[nonvisiting] Name, Box<[PatternTerm]>),
    Variant(
        #[nonvisiting] Path,
        #[nonvisiting] Box<[TypeDesc]>,
        Box<[PatternTerm]>,
    ),
}

#[derive(Debug, PartialEq, Clone, Visitor, VisitorMut, SpanMut, Serialize, Deserialize)]
pub enum PatternFieldTerm<T = PatternTerm>
where
    T: Visit + VisitMut,
{
    Array(PatternArrayTerm<T>),
    Named(#[nonvisiting] Name, T),
    Expr(Expr, PatternTerm),
}

#[derive(Debug, PartialEq, Clone, Visitor, VisitorMut, SpanMut, Serialize, Deserialize)]
pub enum PatternArrayTerm<T = PatternTerm>
where
    T: Visit + VisitMut,
{
    /// `_ * n`
    Discard(#[nonvisiting] usize),
    /// `...`           
    DiscardMany,
    /// term       
    Term(T),
}

#[derive(Debug, PartialEq, Clone, Serialize, Deserialize, SpanMut)]
pub enum PatternOp {
    And,
    Or,
    Xor,
}

#[derive(Debug, PartialEq, Clone, Visitor, VisitorMut, SpanMut, Serialize, Deserialize)]
pub struct ObjectDef {
    #[nonvisiting]
    pub global: bool,
    #[nonvisiting]
    pub attrs: Attrs,
    #[nonvisiting]
    pub name: Name,
    #[nonvisiting]
    pub base: Option<Name>,
    #[nonvisiting]
    pub base_args: Option<Box<[Expr]>>,
    #[nonvisiting]
    pub type_params: Box<[TypeParam]>,
    pub properties: Box<[ObjectProperty]>,
    pub static_methods: Box<[(Name, Attrs, FuncBody)]>,
    pub methods: Box<[(Name, Attrs, FuncBody)]>,
}
#[derive(Debug, PartialEq, Clone, Visitor, VisitorMut, SpanMut, Serialize, Deserialize)]
pub enum ObjectProperty {
    NameValue(
        #[nonvisiting] Name,
        Option<Box<Expr>>,
        #[nonvisiting] Option<TypeDesc>,
    ),
    KeyValue(
        Box<Expr>,
        Option<Box<Expr>>,
        #[nonvisiting] Option<TypeDesc>,
    ),
}

#[derive(Debug, PartialEq, Clone, Visitor, VisitorMut, SpanMut, Serialize, Deserialize)]
pub struct EnumDef {
    #[nonvisiting]
    pub global: bool,
    #[nonvisiting]
    pub attrs: Attrs,
    #[nonvisiting]
    pub name: Name,
    #[nonvisiting]
    pub type_params: Box<[TypeParam]>,
    #[nonvisiting]
    pub repr: Option<TypeDesc>,
    #[nonvisiting]
    pub params: Box<[Param]>,
    pub variants: Box<[EnumVariant]>,
}

#[derive(Debug, PartialEq, Clone, Visitor, VisitorMut, SpanMut, Serialize, Deserialize)]
pub enum EnumVariant {
    Field(#[nonvisiting] Name, Option<Box<Expr>>),
    Function(
        #[nonvisiting] Name,
        #[nonvisiting] Box<[Param]>,
        #[nonvisiting] bool,
    ),
    Value(#[nonvisiting] Name, Box<[Expr]>),
}

#[derive(Debug, PartialEq, Clone, Visitor, VisitorMut, SpanMut, Serialize, Deserialize)]
/// (clauses)
/// select (expr)
pub struct Linq(pub Box<[LinqClause]>, pub Box<Expr>);

#[derive(Debug, PartialEq, Clone, Visitor, VisitorMut, SpanMut, Serialize, Deserialize)]
pub enum LinqClause {
    /// where (expr) -> if ...
    Where(Box<Expr>),
    /// from (name) in (expr) -> for ... in ...
    From(#[nonvisiting] Name, Box<Expr>),
}

macro_rules! compile_time_binary {
    ($opp: ident use $op: ident impl $func: ident) => {
        impl $op for Expr {
            type Output = Expr;
            fn $func(self, rhs: Self) -> Self::Output {
                let span = self.1 + rhs.1;
                Node(
                    NodeKind::Binary(Box::new(self), Box::new(rhs), BinOp::$opp),
                    span,
                )
            }
        }
    };
}

compile_time_binary!(Add use Add impl add);
compile_time_binary!(Sub use Sub impl sub);
compile_time_binary!(Multiply use Mul impl mul);
compile_time_binary!(Divide use Div impl div);
compile_time_binary!(And use BitAnd impl bitand);
compile_time_binary!(Or use BitOr impl bitor);

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Visitor, VisitorMut, SpanMut)]
pub struct BangDoNode {
    pub context: Box<Expr>,
    pub body: Box<Block>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, SpanMut)]
pub enum BangCollectedSource {
    Tokens(Vec<Token>, Span),
    Raw(String),
}
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, SpanMut)]
pub struct BangCollected {
    pub name: String,
    pub source: BangCollectedSource,
}

#[derive(Debug, PartialEq, Clone, Visitor, VisitorMut, SpanMut, Serialize, Deserialize)]
pub enum Field {
    Value(Expr),
    KeyValue(Expr, Expr, #[nonvisiting] Option<TypeDesc>),
    NameValue(#[nonvisiting] Name, Expr, #[nonvisiting] Option<TypeDesc>),
}

impl Field {
    #[inline]
    pub fn is_const(&self) -> bool {
        match self {
            Self::Value(e) => e.0.is_const(),
            Self::KeyValue(k, v, _) => k.0.is_const() && v.0.is_const(),
            Self::NameValue(_, v, _) => v.0.is_const(),
        }
    }
}

pub type Attr = (Name, Box<[(Name, AttrValue)]>);
pub type Attrs = Box<[Attr]>;
pub type Name = Spanned<String>;
/// 可选的类型注时节存放在`.2`
pub type AttrTypedName = Spanned<(Name, Attrs, Option<TypeDesc>)>;
pub type AttrName = Spanned<(Name, Attrs)>;

#[derive(Debug, Clone, PartialEq)]
pub struct AttrData(pub Span, pub Box<[(Name, AttrValue)]>);

pub fn get_attr(attrs: &Attrs, who: &str) -> Option<AttrData> {
    attrs
        .iter()
        .find_map(|i| (i.0.0 == who).then_some(AttrData(i.0.1, i.1.clone())))
}
#[inline]
pub fn has_attr(attrs: &Attrs, who: &str) -> bool {
    attrs.iter().any(|(n, _)| n.0 == who)
}

/// What the `doc` attributes say, in the order they were written.
pub fn doc_text(attrs: &Attrs) -> Option<Box<str>> {
    let mut runs: Vec<&[u8]> = Vec::new();
    for ((name, _), props) in attrs.iter() {
        if name.as_str() != catt::DOC {
            continue;
        }
        for ((key, _), value) in props.iter() {
            if key.as_str() != "value" {
                continue;
            }
            match value {
                AttrValue::Single(AttrConstValue::StaticString(s)) => runs.push(s.as_bytes()),
                AttrValue::Single(AttrConstValue::Value(ConstValue::String(s))) => {
                    runs.push(s.as_ref())
                }
                AttrValue::Many(vs) => runs.extend(vs.iter().filter_map(|v| match v {
                    AttrConstValue::Value(ConstValue::String(s)) => Some(s.as_ref()),
                    AttrConstValue::StaticString(s) => Some(s.as_bytes()),
                    _ => None,
                })),
                _ => {}
            }
        }
    }
    if runs.is_empty() {
        return None;
    }
    let mut text = Vec::new();
    for (i, run) in runs.iter().enumerate() {
        if i > 0 {
            text.push(b'\n');
        }
        text.extend_from_slice(run);
    }
    String::from_utf8(text).ok().map(Box::from)
}

#[derive(Debug, PartialEq, Clone, Serialize, Deserialize, SpanMut)]
pub struct TypeParam(
    pub Name,
    /// `T: bound`
    pub Option<TypeDesc>,
    /// `T = int`, used when inference determines nothing
    pub Option<TypeDesc>,
    /// `<...Ts>` against `<T>`
    pub TypeParamMode,
    /// const, in, out
    pub TypeParamBehavior,
);

#[derive(Debug, PartialEq, Eq, Clone, Copy, Default, Serialize, Deserialize, SpanMut)]
pub enum TypeParamBehavior {
    #[default]
    Default,
    /// <const T>
    Const,
    /// <in T>
    In,
    /// <out T>
    Out,
    /// <reified T>: carried to the runtime as a compile-time dictionary.
    Reified,
}

impl TypeParamBehavior {
    pub fn into_type_var(self) -> TypeVarBehavior {
        match self {
            TypeParamBehavior::Default => TypeVarBehavior::Default,
            TypeParamBehavior::Const => TypeVarBehavior::Const,
            TypeParamBehavior::In => TypeVarBehavior::In,
            TypeParamBehavior::Out => TypeVarBehavior::Out,
            TypeParamBehavior::Reified => TypeVarBehavior::Reified,
        }
    }

    pub fn from_type_var(behavior: TypeVarBehavior) -> Self {
        match behavior {
            TypeVarBehavior::Default => TypeParamBehavior::Default,
            TypeVarBehavior::Const => TypeParamBehavior::Const,
            TypeVarBehavior::In => TypeParamBehavior::In,
            TypeVarBehavior::Out => TypeParamBehavior::Out,
            TypeVarBehavior::Reified => TypeParamBehavior::Reified,
        }
    }
}

/// This type parameter can be a fixed one, var_arg (many)
#[derive(Debug, PartialEq, Eq, Clone, Copy, Default, Serialize, Deserialize, SpanMut)]
pub enum TypeParamMode {
    /// One type, `T`.
    #[default]
    Fixed,
    /// A list of types, `...Ts`.
    Pack,
}

impl TypeParamMode {
    pub fn type_var(self) -> TypeVarMode {
        match self {
            TypeParamMode::Fixed => TypeVarMode::Fixed,
            TypeParamMode::Pack => TypeVarMode::Pack,
        }
    }

    pub fn from_type_var(mode: TypeVarMode) -> Self {
        match mode {
            TypeVarMode::Fixed => TypeParamMode::Fixed,
            TypeVarMode::Pack => TypeParamMode::Pack,
        }
    }
}

#[derive(Debug, PartialEq, Clone, Serialize, Deserialize, SpanMut)]
pub enum Param {
    /// `...`, optionally with a collect target: `...: Ts` offers the trailing
    /// arguments to the pack variable `Ts`, a `<...Ts>` the signature declares
    Var(Span, Option<Name>),
    /// `...Ts` in a type context: the arguments past the fixed ones collect
    /// into `Ts`, which reads as an ordinary array
    Pack(Name, Span),
    /// `a`, `a: int`, `a = expr`, `a: int = expr`
    Named(Name, Option<TypeDesc>, Option<Box<Expr>>),
    /// Destructure in parameters with optional type annotation and whole-value
    /// default (`function f({x} ?? d)`).
    Destructure(Destructuring, Option<TypeDesc>, Option<Box<Expr>>),
}

impl Param {
    pub fn name(&self) -> Option<&Name> {
        match self {
            Param::Named(name, _, _) => Some(name),
            _ => None,
        }
    }

    pub fn default(&self) -> Option<&Expr> {
        match self {
            Param::Named(_, _, default) => default.as_deref(),
            _ => None,
        }
    }
}

#[derive(Debug, PartialEq, Clone, Serialize, Deserialize, SpanMut)]
pub enum TypeFnParam {
    Name(Name, Option<TypeDesc>),
    /// A kind-annotated parameter. The `Kind` is the quick, context-free reading
    /// (used for display); `source` is the written form the evaluator re-reads
    /// so aliases resolve and type-function signatures survive.
    Kinded(Name, Kind<NoExt>, Option<TypeDesc>, Box<TypeDesc>),
    Typed(Name, TypeDesc, Option<TypeDesc>),
    Var(Span, Option<Name>),
}

impl TypeFnParam {
    pub fn name(&self) -> Option<&Name> {
        match self {
            TypeFnParam::Name(n, _)
            | TypeFnParam::Kinded(n, _, _, _)
            | TypeFnParam::Typed(n, _, _) => Some(n),
            TypeFnParam::Var(_, Some(n)) => Some(n),
            TypeFnParam::Var(_, None) => None,
        }
    }
    pub fn default(&self) -> Option<&TypeDesc> {
        match self {
            TypeFnParam::Name(_, d)
            | TypeFnParam::Kinded(_, _, d, _)
            | TypeFnParam::Typed(_, _, d) => d.as_ref(),
            TypeFnParam::Var(..) => None,
        }
    }
    pub fn with_default(self, default: Option<TypeDesc>) -> Self {
        match self {
            TypeFnParam::Name(n, _) => TypeFnParam::Name(n, default),
            TypeFnParam::Kinded(n, k, _, source) => TypeFnParam::Kinded(n, k, default, source),
            TypeFnParam::Typed(n, t, _) => TypeFnParam::Typed(n, t, default),
            other => other,
        }
    }
    pub fn lower(name: Name, desc: TypeDesc) -> Self {
        let lowered = desc.kind_of();
        match lowered {
            Some(kind) => TypeFnParam::Kinded(name, kind, None, Box::new(desc)),
            None => TypeFnParam::Typed(name, desc, None),
        }
    }

    /// The written type/kind description of this parameter, if it has one.
    pub fn source(&self) -> Option<&TypeDesc> {
        match self {
            TypeFnParam::Kinded(_, _, _, source) => Some(source),
            TypeFnParam::Typed(_, desc, _) => Some(desc),
            _ => None,
        }
    }
}

impl std::fmt::Display for TypeFnParam {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            TypeFnParam::Name((name, _), _) => write!(f, "{name}"),
            TypeFnParam::Kinded((name, _), kind, _, _) => write!(f, "{name}: {kind}"),
            TypeFnParam::Typed((name, _), ty, _) => write!(f, "{name}: {ty}"),
            TypeFnParam::Var(_, Some((name, _))) => write!(f, "...{name}"),
            TypeFnParam::Var(_, None) => write!(f, "..."),
        }
    }
}

#[derive(Debug, PartialEq, Clone, Visitor, VisitorMut, SpanMut, Serialize, Deserialize)]
pub enum PathSuffix {
    /// `path?`
    NilCheck(#[nonvisiting] Span),
    /// `path.name`
    Dot(#[nonvisiting] Name),
    /// `path[expr]`
    Index(Box<Expr>),
    /// `path:name`
    Colon(#[nonvisiting] Name),
    /// `path.<types,...>`
    TypeArgs(#[nonvisiting] Box<[TypeDesc]>, #[nonvisiting] Span),
}
impl PathSuffix {
    pub fn get_span(&self) -> Span {
        match self {
            PathSuffix::NilCheck(span) => *span,
            PathSuffix::Dot(n) => n.1,
            PathSuffix::Index(expr) => (**expr).1,
            PathSuffix::Colon(n) => n.1,
            PathSuffix::TypeArgs(_, span) => *span,
        }
    }
}
impl Display for PathSuffix {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            PathSuffix::Dot((name, _)) => write!(f, ".{name}"),
            PathSuffix::Index(_) => write!(f, "[(expr)]"),
            PathSuffix::Colon((name, _)) => write!(f, ":{name}"),
            PathSuffix::TypeArgs(..) => write!(f, ".<type(s)>"),
            PathSuffix::NilCheck(_) => write!(f, "?"),
        }
    }
}

#[derive(Debug, PartialEq, Clone, Visitor, VisitorMut, SpanMut, Serialize, Deserialize)]
/// これはチェインです
pub enum Path {
    /// `(expr)`
    Expr(Box<Expr>),
    /// `name`
    Base(#[nonvisiting] Name),
    Chain(Box<Path>, PathSuffix),
}
impl Path {
    pub fn get_span(&self) -> Span {
        match self {
            Self::Expr(e) => (**e).1,
            Self::Base(n) => n.1,
            Self::Chain(p, s) => p.get_span() + s.get_span(),
        }
    }
    #[inline]
    pub const fn is_self_call(&self) -> bool {
        match self {
            Path::Chain(_, PathSuffix::Colon(..)) => true,
            Path::Chain(rest, PathSuffix::TypeArgs(..)) => rest.is_self_call(),
            _ => false,
        }
    }
    #[inline]
    pub fn self_call_parts(&self) -> Option<(Path, String)> {
        match self {
            Path::Chain(parent, PathSuffix::Colon((name, _))) => {
                Some(((**parent).clone(), name.clone()))
            }
            Path::Chain(parent, PathSuffix::TypeArgs(..)) => parent.self_call_parts(),
            _ => None,
        }
    }
    #[inline]
    pub fn is_fake_call(&self) -> bool {
        fn last(path: &Path) -> Option<&str> {
            match path {
                Path::Base((name, _)) => Some(name),
                Path::Chain(_, PathSuffix::Dot((name, _))) => Some(name),
                Path::Chain(base, PathSuffix::TypeArgs(..)) => last(base),
                _ => None,
            }
        }
        last(self).is_some_and(|n| ccallish::FAKES.contains(&n))
    }
    #[inline]
    pub fn is_callish(&self) -> Option<&'static str> {
        if let Path::Base((name, _)) = self {
            ccallish::CALLISHES
                .iter()
                .find_map(|n| (name == n).then_some(*n))
        } else {
            None
        }
    }
}
impl Display for Path {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Path::Expr(_) => write!(f, "(expr)")?,
            Path::Base((name, _)) => write!(f, "{name}")?,
            Path::Chain(path, path_suffix) => write!(f, "{path}{path_suffix}")?,
        }
        Ok(())
    }
}
/// Only used in crate
impl From<Token> for Path {
    /// ATTENTION, this will panic, but I don't care
    fn from(value: Token) -> Self {
        assert!(matches!(value.0, TokenKind::Ident(..)));
        match value.0 {
            TokenKind::Ident(name) => Path::Base((name, value.1)),
            _ => unreachable!(),
        }
    }
}
impl Add<PathSuffix> for Path {
    type Output = Path;
    fn add(self, rhs: PathSuffix) -> Self::Output {
        Path::Chain(Box::new(self), rhs)
    }
}

#[derive(Debug, Clone, SpanMut)]
pub enum TypeOp {
    Union,
    Intersect,
}

binops! {
    as get_typeop_info
    type TokenKind -> TypeOp = TypeOpInfo:

    BitOr => Union;
    BitAnd => Intersect

    Priority_Increasing
}

binops! {
    as get_patop_info
    type TokenKind -> PatternOp = PatOpInfo:

    Or;

    And;

    Xor

    Priority_Increasing
}

binops! {
    as get_binop_info
    type TokenKind -> BinOp = BinOpInfo:

    Or, NilOr;

    And;

    Xor;

    Equal,
    NotEqual,
    Greater,
    GreaterEqual,
    Less,
    LessEqual;

    Pipeline param;
    PipelineL right;

    BitOr,
    BitTilde => BitXor,
    BitAnd;

    ShiftL,
    ShiftR;

    Concat right;

    Plus => Add,
    Minus => Sub;

    Multiply,
    Divide,
    IDivide,
    Mod;

    Pow right

    Priority_Increasing
}

binops! {
    as get_logicop_info
    type TokenKind -> LogicOp = LogicOpInfo:

    SemiColon => Or;

    Comma => And

    Priority_Increasing
}

/// `where` 语句
#[derive(Debug, Clone, PartialEq, Visitor, VisitorMut, SpanMut, Serialize, Deserialize)]
pub enum WhereClause {
    /// `U: Point` -- `U` has to be a subtype of `Point`.
    ///
    /// This is a subtype and nothing more. It says what `U` may be, and the same
    /// bound is what the body of the function is checked against, so a member
    /// read off `U` has something to stand on.
    Bound(
        #[nonvisiting] Name,
        #[nonvisiting] Box<TypeDesc>,
        #[nonvisiting] Span,
    ),
    /// `require Sized(T)` -- a concept: a type-level expression read for its truth.
    ///
    /// The reading is Duka's own: `nil` and `false` fail and everything else
    /// answers, because a concept is written over types and almost no type is a
    /// boolean. A concept that cannot be decided yet is an obligation, not a
    /// failure.
    Require(Box<Expr>, #[nonvisiting] Span),
    /// `match [A, B] = Addable(T)` -- a concept whose successful outputs are
    /// bound by the pattern. A failed concept short-circuits the whole `where`.
    Match(
        #[nonvisiting] Destructuring,
        #[nonvisiting] Box<Expr>,
        #[nonvisiting] Span,
    ),
    /// `type V = T` -- a type-level binding, whose right-hand side is an
    /// expression and may be anything one.
    ///
    /// The name is the one being introduced. A `Destructing` rather than a `Name`
    /// because `type {A, B} = T` is the same statement with more than one name
    /// on the left, exactly as `local {a, b} = e` is.
    Bind(
        #[nonvisiting] Destructuring,
        #[nonvisiting] Box<TypeDesc>,
        #[nonvisiting] Span,
    ),
}

impl Display for WhereClause {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            WhereClause::Bound((who, _), ty, _) => write!(f, "{who}: {ty}"),
            WhereClause::Require(..) => write!(f, "require @concept"),
            WhereClause::Match(de, ..) => write!(f, "match {de}"),
            WhereClause::Bind(de, ty, _) => write!(f, "type {de} = {ty}"),
        }
    }
}

#[inline]
pub fn type_application(name: Box<str>, args: Box<[TypeDesc]>, span: Span) -> TypeDesc {
    let call = application_call(name.into_string(), args, span);
    TypeDesc::Expr(Box::new(call))
}

fn application_call(name: String, args: Box<[TypeDesc]>, span: Span) -> Expr {
    let path = Path::Base((name, span));
    let args: Box<[Expr]> = args
        .iter()
        .map(|t| Node(NodeKind::TypeLit(t.clone()), span))
        .collect();
    Node(
        NodeKind::Call(Box::new(Node(NodeKind::Access(Box::new(path)), span)), args),
        span,
    )
}

/// `x.f` or `x[i]`, with or without an argument list.
pub fn type_access(
    base: TypeDesc,
    member: TypeDesc,
    args: Option<Box<[TypeDesc]>>,
    span: Span,
) -> TypeDesc {
    let base_path = path_of(&base, span);
    // `.name` and `[i]` are the two ways to read past something, and they are one
    // suffix in the path either way. Which one it is has to survive: a dot is a
    // name and a bracket is an expression, and the reader treats them differently.
    let suffix = match &(member) {
        TypeDesc::Pure(DukaType {
            kind: TypeKind::Literal(ConstValue::String(name)),
            ..
        }) => PathSuffix::Dot((String::from_utf8_lossy(&name).into_owned(), span)),
        other => PathSuffix::Index(Box::new(Node(NodeKind::TypeLit(other.clone()), span))),
    };
    let path = Path::Chain(Box::new(base_path), suffix);
    let accessed = Node(NodeKind::Access(Box::new(path)), span);
    match args {
        // `x.f` is a read; `x.f(a)` is an application of one. The evaluator reads
        // them differently -- a read goes through member lookup, an application
        // binds arguments -- so which one it is has to survive the encoding.
        None => TypeDesc::Expr(Box::new(accessed)),
        Some(args) => {
            let args: Box<[Expr]> = args
                .iter()
                .map(|t| Node(NodeKind::TypeLit(t.clone()), span))
                .collect();
            TypeDesc::Expr(Box::new(Node(
                NodeKind::Call(Box::new(accessed), args),
                span,
            )))
        }
    }
}

/// The path `base` is read through.
///
/// The base is already an application or a type, both of which are one shape now,
/// so there is nothing to unwrap: `require("m")` arrives here as the expression it
/// is, and the path reader recognises it as naming a module. Flattening it to a
/// bare name here is what would lose the `"m"`.
#[inline]
pub fn path_of(base: &TypeDesc, span: Span) -> Path {
    Path::Expr(Box::new(Node(NodeKind::TypeLit(base.clone()), span)))
}

/// One field of a record.
///
/// This is a struct rather than a tuple because the derived visitor skips whole
/// fields, not parts of one. As a tuple the key and the span were visited
/// alongside the field type, which is both meaningless -- a key is a name, not a
/// node -- and unworkable, since neither implements `Visit`. The field type is the
/// part a walk has to reach, so it is the only part that is marked for visiting.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Visitor, VisitorMut, SpanMut)]
pub struct TypeField {
    #[nonvisiting]
    pub key: Box<str>,
    #[nonvisiting]
    pub span: Span,
    pub ty: TypeDesc,
}

impl TypeField {
    pub fn new(key: Box<str>, span: Span, ty: TypeDesc) -> Self {
        Self { key, span, ty }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, SpanMut)]
pub enum QualKind {
    Object,
    Enum,
    UserData,
}

/// The name a qualified type refers to: a path of module segments followed by
/// the final name. `io.File` is `modules: ["io"], name: "File"`; `a.b.c.File`
/// is `modules: ["a", "b", "c"], name: "File"`. Kept structured rather than a
/// dotted string so resolution never has to split and rejoin names.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize, SpanMut)]
pub struct QualName {
    pub modules: Box<[Box<str>]>,
    pub name: Box<str>,
}
impl QualName {
    pub fn bare(name: Box<str>) -> Self {
        Self {
            modules: [].into(),
            name,
        }
    }
    pub fn local(&self) -> &str {
        &self.name
    }
    /// The module path joined with dots, for lookups that take a single name.
    pub fn module_path(&self) -> String {
        self.modules
            .iter()
            .map(|s| &**s)
            .collect::<Vec<_>>()
            .join(".")
    }
}
impl std::fmt::Display for QualName {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        for m in self.modules.iter() {
            write!(f, "{m}.")?;
        }
        write!(f, "{}", self.name)
    }
}

/// The derived visitor walks a type the way it walks anything else, which is what
/// makes `F(a)` and `F<b>` reachable by the same code.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, SpanMut, Info)]
#[shy]
pub enum TypeDesc {
    #[tag(pure)]
    Pure(Type),
    Named(Box<str>, Span),
    /// `object A` / `enum A` / `userdata A`: name a type by the kind of
    /// declaration that introduced it, for when names collide across kinds.
    /// The args are the type arguments of a generic declaration.
    Qualified(QualKind, QualName, Box<[TypeDesc]>, Span),

    Generic(Box<str>, Box<[TypeDesc]>, Span),
    TypeOf(Box<Expr>, Span),
    Array(Option<Box<TypeDesc>>),
    Table(Option<Box<TypeDesc>>, Option<Box<TypeDesc>>),
    Union(Box<[TypeDesc]>),
    TypeTuple(Box<[TypeDesc]>, bool),
    Splice(Box<TypeDesc>, Span),
    TypeTable(Box<[TypeField]>),
    Function(Option<FunctionSig>),

    #[tag(typefn)]
    FnLit(Box<[TypeFnParam]>, Box<FuncBody>),
    Expr(Box<Expr>),

    NonNil(Box<TypeDesc>),
    Nilable(Box<TypeDesc>),
    Rec(Box<TypeDesc>),
    SelfType(Span),
    /// A standalone pattern value, written `where(<predicate>)`. It is a
    /// type-context userdata: on its own it constrains nothing until `&`
    /// attaches it to a base type.
    Pattern(Box<TypePatternDesc>, Span),

    #[tag(kind)]
    AnyTypeKind(Span),
    #[tag(kind)]
    ShapeTypeKind(KindShape, Box<[TypeDesc]>, Span),
    #[tag(kind)]
    ConstLitKind(Option<Box<TypeDesc>>, Span),
}

impl Default for TypeDesc {
    fn default() -> Self {
        Self::Pure(Default::default())
    }
}

impl TypeDesc {
    /// Where the annotation was written.
    pub fn span(&self) -> Option<Span> {
        match self {
            TypeDesc::Named(_, span)
            | TypeDesc::Qualified(_, _, _, span)
            | TypeDesc::Generic(_, _, span)
            | TypeDesc::TypeOf(_, span)
            | TypeDesc::Splice(_, span)
            | TypeDesc::AnyTypeKind(span)
            | TypeDesc::ShapeTypeKind(.., span)
            | TypeDesc::ConstLitKind(.., span)
            | TypeDesc::SelfType(span)
            | TypeDesc::Pattern(_, span) => Some(*span),
            TypeDesc::NonNil(inner) | TypeDesc::Nilable(inner) | TypeDesc::Rec(inner) => {
                inner.span()
            }
            TypeDesc::Array(inner) => inner.as_deref().and_then(TypeDesc::span),
            TypeDesc::Table(key, value) => {
                match (
                    key.as_deref().and_then(TypeDesc::span),
                    value.as_deref().and_then(TypeDesc::span),
                ) {
                    (Some(a), Some(b)) => Some(a + b),
                    (None, Some(s)) | (Some(s), None) => Some(s),
                    _ => None,
                }
            }
            TypeDesc::Union(types) | TypeDesc::TypeTuple(types, _) => {
                types.iter().find_map(TypeDesc::span)
            }
            _ => None,
        }
    }

    pub fn kind_of(&self) -> Option<Kind<NoExt>> {
        match self {
            Self::AnyTypeKind(_) => Some(Kind::AnyType),
            Self::ConstLitKind(Some(cl), _) => match &**cl {
                Self::Pure(ty) => Some(Kind::LiteralType(ty.clone().into())),
                _ => None,
            },
            Self::FnLit(params, body) => {
                let param_kinds = params
                    .iter()
                    .map(|p| {
                        p.source()
                            .and_then(|s| s.kind_of())
                            .unwrap_or(Kind::AnyType)
                    })
                    .collect();
                let returns = body
                    .2
                    .as_ref()
                    .map(|r| {
                        r.tys
                            .iter()
                            .map(|t| t.kind_of().unwrap_or(Kind::OfType(t.as_type().into())))
                            .collect::<Vec<_>>()
                    })
                    .unwrap_or_else(|| {
                        vec![
                            body.4
                                .0
                                .first()
                                .map_or(Kind::AnyType, |stmt| match &stmt.0 {
                                    NodeKind::Return(vals, _) => {
                                        vals.first().map_or(Kind::AnyType, |v| match &v.0 {
                                            NodeKind::TypeLit(t) => t
                                                .kind_of()
                                                .unwrap_or(Kind::OfType(t.as_type().into())),
                                            _ => Kind::AnyType,
                                        })
                                    }
                                    _ => Kind::AnyType,
                                }),
                        ]
                    });
                Some(Kind::TypeFn(Some(Box::new(FunctionKind {
                    params: param_kinds,
                    returns: returns.into(),
                }))))
            }
            Self::TypeTuple(items, _) => Some(Kind::Shape(
                KindShape::Tuple,
                items
                    .iter()
                    .map(|item| item.kind_of().unwrap_or(Kind::AnyType))
                    .collect(),
            )),
            Self::ShapeTypeKind(ks, inner, _) => Some(Kind::Shape(
                *ks,
                inner
                    .iter()
                    .map(TypeDesc::kind_of)
                    .map(|m| match m {
                        Some(m) => m,
                        None => Kind::AnyType,
                    })
                    .collect(),
            )),
            Self::Pure(ty) => Some(Kind::OfType(ty.clone().into())),
            _ => None,
        }
    }

    /// The final type this annotation stands for, when nothing in it needs the
    /// evaluator. A function answers for its members the same way: one that
    /// each answers lowers, one that does not leaves the whole unanswered.
    pub fn base_type(&self) -> Option<Type> {
        match self {
            TypeDesc::Pure(t) => Some(t.clone()),
            TypeDesc::Function(None) => Some(Type::Function(None)),
            TypeDesc::Function(Some(ft)) => {
                let params = ft
                    .params
                    .iter()
                    .map(TypeDesc::base_type)
                    .collect::<Option<Box<_>>>()?;
                let returns = ft
                    .returns
                    .iter()
                    .map(TypeDesc::base_type)
                    .collect::<Option<Box<_>>>()?;
                Some(Type::Function(Some(FunctionType {
                    params,
                    var_arg: ft.var_arg,
                    returns,
                    return_var_arg: ft.return_var_arg.then(|| Box::new(Type::Any)),
                    return_var_arg_bind: ft
                        .return_var_arg_bind
                        .as_ref()
                        .map(|(name, _)| name.as_str().into()),
                    effects: ft.effects,
                    ..Default::default()
                })))
            }
            TypeDesc::NonNil(inner) | TypeDesc::Nilable(inner) => inner.base_type(),
            // `Self` is answered by the context it is written in, but the answer
            // is a type already: the marker is what a signature stores until
            // that context is known.
            TypeDesc::SelfType(_) => Some(Type::Param(self_marker())),
            _ => None,
        }
    }
}

/// The written signature of a function type: what `Type::Function` is at the
/// annotation stage, its members still `TypeDesc`s, because a member may name,
/// call or compute what it stands for.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, SpanMut)]
pub struct FunctionSig {
    pub params: Box<[TypeDesc]>,
    pub var_arg: bool,
    pub returns: Box<[TypeDesc]>,
    pub return_var_arg: bool,
    /// `fn() -> ...Rs` / `fn() -> (T, ...Rs)`: the open tail's collect target
    pub return_var_arg_bind: Option<Name>,
    pub effects: Option<EffectSet>,
}

impl Display for FunctionSig {
    // FIXME
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "function({}) -> ({})",
            self.params
                .iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>()
                .join(", "),
            self.returns
                .iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>()
                .join(", ")
        )
    }
}

impl TypeDesc {
    pub fn expect_pure(self) -> Option<Type> {
        match self {
            TypeDesc::Pure(t) => Some(t),
            _ => None,
        }
    }
    pub fn union(self, rhs: TypeDesc) -> TypeDesc {
        match (self, rhs) {
            (TypeDesc::Pure(a), TypeDesc::Pure(b)) => TypeDesc::Pure(a | b),
            (a, b) if a == b => a,
            (a, b) => TypeDesc::Union([a, b].into()),
        }
    }
    pub fn intersect(self, rhs: TypeDesc) -> TypeDesc {
        match (self, rhs) {
            (TypeDesc::Pure(a), TypeDesc::Pure(b)) => TypeDesc::Pure(a & b),
            // Anything with a name or a pattern on either side is kept as a
            // binary expression: the evaluator resolves the names and attaches
            // the pattern userdata to the base type it constrains.
            (a, b) => {
                let span = a.span().unwrap_or_default() + b.span().unwrap_or_default();
                let left = Node(NodeKind::TypeLit(a), span);
                let right = Node(NodeKind::TypeLit(b), span);
                TypeDesc::Expr(Box::new(Node(
                    NodeKind::Binary(Box::new(left), Box::new(right), BinOp::BitAnd),
                    span,
                )))
            }
        }
    }
    pub fn nilable(self) -> TypeDesc {
        TypeDesc::Nilable(Box::new(self))
    }
    pub fn nonnilable(self) -> TypeDesc {
        TypeDesc::NonNil(Box::new(self))
    }
    pub fn array_of(elem: Option<TypeDesc>) -> TypeDesc {
        match elem {
            None => TypeDesc::Pure(Type::Array(None)),
            Some(TypeDesc::Pure(t)) => TypeDesc::Pure(Type::Array(Some(Box::new(t)))),
            Some(tv) => TypeDesc::Array(Some(Box::new(tv))),
        }
    }
    pub fn table_of(k: Option<TypeDesc>, v: Option<TypeDesc>) -> TypeDesc {
        match (&k, &v) {
            (None, None) => TypeDesc::Pure(Type::Table(None, None, None)),
            (Some(TypeDesc::Pure(k)), Some(TypeDesc::Pure(v))) => TypeDesc::Pure(Type::Table(
                Some(Box::new(k.clone())),
                Some(Box::new(v.clone())),
                None,
            )),
            _ => TypeDesc::Table(k.map(Box::new), v.map(Box::new)),
        }
    }
    /// A function annotation as written: a bare `fn` is `None`, the same
    /// `None` a final `Type::Function` carries. Whether the members need the
    /// evaluator is the evaluator's question, not a property of the shape.
    pub fn function_of(sig: Option<FunctionSig>) -> TypeDesc {
        TypeDesc::Function(sig)
    }
    pub fn tuple_of(items: Box<[TypeDesc]>, rest: bool) -> TypeDesc {
        if items.iter().all(TypeDesc::is_pure) {
            TypeDesc::Pure(Type::TypeTuple(
                items
                    .iter()
                    .map(|t| t.clone().expect_pure().unwrap())
                    .collect(),
                if rest {
                    Some(Box::new(Type::Any))
                } else {
                    None
                },
            ))
        } else {
            TypeDesc::TypeTuple(items, rest)
        }
    }
    /// A record is never folded into a `Type` here: folding would throw the
    /// spans of its keys away, and those are what makes each field a symbol.
    pub fn typetable_of(items: Box<[TypeField]>) -> TypeDesc {
        TypeDesc::TypeTable(items)
    }
    /// The type an annotation stands for when it needs no evaluation. A name,
    /// a type call or a `type(...)` does need one, so it reads as `any` here.
    pub fn as_type(&self) -> Type {
        match self {
            TypeDesc::Pure(t) => t.clone(),
            TypeDesc::Array(e) => Type::Array(e.as_deref().map(|e| Box::new(e.as_type()))),
            TypeDesc::Table(k, v) => Type::Table(
                k.as_deref().map(|k| Box::new(k.as_type())),
                v.as_deref().map(|v| Box::new(v.as_type())),
                None,
            ),
            TypeDesc::Union(ts) => ts.iter().fold(Type::Never, |acc, t| acc | t.as_type()),
            TypeDesc::TypeTuple(ts, rest) => Type::TypeTuple(
                ts.iter().map(TypeDesc::as_type).collect(),
                if *rest {
                    Some(Box::new(Type::Any))
                } else {
                    None
                },
            ),
            TypeDesc::TypeTable(ts) => {
                let mut fields = Vec::with_capacity(ts.len());
                for f in ts.iter() {
                    fields.push((
                        ConstValue::String(f.key.as_bytes().to_vec().into_boxed_slice()),
                        Box::new(f.ty.as_type()),
                    ));
                }
                let table = Type::TypeTable(fields, None);
                // A table whose own body mentions `Self` is the recursive type
                // its `Self` stands for. A nested table is its own boundary:
                // its `Self` belongs to it, not to this one.
                if ts.iter().any(|f| f.ty.contains_self_type()) {
                    Type::Rec(table)
                } else {
                    table
                }
            }
            TypeDesc::Function(ft) => Type::Function(ft.as_ref().map(|ft| {
                FunctionType {
                    params: ft.params.iter().map(TypeDesc::as_type).collect(),
                    var_arg: ft.var_arg,
                    returns: ft.returns.iter().map(TypeDesc::as_type).collect(),
                    return_var_arg: if ft.return_var_arg {
                        Some(Box::new(Type::Any))
                    } else {
                        None
                    },
                    return_var_arg_bind: ft
                        .return_var_arg_bind
                        .as_ref()
                        .map(|(name, _)| name.as_str().into()),
                    effects: ft.effects,
                    ..Default::default()
                }
            })),
            TypeDesc::NonNil(inner) => inner.as_type().nonnilable(),
            TypeDesc::Nilable(inner) => inner.as_type().nilable(),
            TypeDesc::Rec(inner) => Type::Rec(inner.as_type()),
            TypeDesc::SelfType(_) => Type::Param(self_marker()),
            TypeDesc::Named(..)
            | TypeDesc::Qualified(..)
            | TypeDesc::Generic(..)
            | TypeDesc::TypeOf(..)
            | TypeDesc::Expr(_)
            | TypeDesc::FnLit(..)
            | TypeDesc::AnyTypeKind(_)
            | TypeDesc::ShapeTypeKind(..)
            | TypeDesc::ConstLitKind(..)
            | TypeDesc::Pattern(..)
            | TypeDesc::Splice(..) => Type::Any,
        }
    }

    /// Whether this type mentions the `Self` of the table it is written in.
    ///
    /// A nested table is a boundary: its `Self` is its own, and an outer table
    /// must not wrap itself just because a field holds a recursive table.
    pub fn contains_self_type(&self) -> bool {
        match self {
            TypeDesc::SelfType(_) => true,
            TypeDesc::TypeTable(_) | TypeDesc::Rec(_) => false,
            TypeDesc::Splice(inner, _) => inner.contains_self_type(),
            TypeDesc::Array(Some(inner)) => inner.contains_self_type(),
            TypeDesc::Array(None) | TypeDesc::Pure(_) | TypeDesc::Named(..) => false,
            TypeDesc::Qualified(_, _, args, _) => args.iter().any(TypeDesc::contains_self_type),
            TypeDesc::Table(k, v) => {
                k.as_deref().is_some_and(TypeDesc::contains_self_type)
                    || v.as_deref().is_some_and(TypeDesc::contains_self_type)
            }
            TypeDesc::Union(items) | TypeDesc::TypeTuple(items, _) => {
                items.iter().any(TypeDesc::contains_self_type)
            }
            TypeDesc::Function(None) => false,
            TypeDesc::Function(Some(ft)) => ft
                .params
                .iter()
                .chain(ft.returns.iter())
                .any(TypeDesc::contains_self_type),
            TypeDesc::Generic(_, args, _) => args.iter().any(TypeDesc::contains_self_type),
            TypeDesc::ShapeTypeKind(_, args, _) => args.iter().any(TypeDesc::contains_self_type),
            TypeDesc::ConstLitKind(inner, _) => {
                inner.as_deref().is_some_and(TypeDesc::contains_self_type)
            }
            TypeDesc::NonNil(inner) | TypeDesc::Nilable(inner) => inner.contains_self_type(),
            TypeDesc::FnLit(..) | TypeDesc::TypeOf(..) | TypeDesc::Expr(_) => false,
            TypeDesc::Pattern(_, _) => false,
            TypeDesc::AnyTypeKind(_) => false,
        }
    }

    /// The written shape of a type that is already final: the inverse of
    /// `as_type`, for the places that hold a `Type` in their hands -- a doc
    /// comment's reading, a builtin's argument -- and hand it to a type
    /// position. A function becomes its own shape rather than a `Pure`
    /// holding one, which is what keeps `Pure` meaning "needs no evaluation"
    /// true: a function is a signature whose members still lower, whatever
    /// the reader already knows about them.
    pub fn from_type(t: Type) -> TypeDesc {
        match &(t).kind {
            TypeKind::Function(ft) => TypeDesc::Function(ft.clone().map(|ft| FunctionSig {
                params: ft.params.into_iter().map(TypeDesc::from_type).collect(),
                var_arg: ft.var_arg,
                returns: ft.returns.into_iter().map(TypeDesc::from_type).collect(),
                return_var_arg: ft.return_var_arg.is_some(),
                return_var_arg_bind: ft.return_var_arg_bind.map(|n| (n.to_string(), Span::EMPTY)),
                effects: ft.effects,
            })),
            _ => TypeDesc::Pure(t.clone()),
        }
    }
}

impl Display for TypeDesc {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            TypeDesc::Pure(t) => write!(f, "{t}"),
            TypeDesc::Named(name, _) => write!(f, "{name}"),
            TypeDesc::Qualified(kind, name, args, _) => {
                let prefix = match kind {
                    QualKind::Object => ctype::OBJ,
                    QualKind::Enum => ctype::ENUM,
                    QualKind::UserData => ctype::USERDATA,
                };
                write!(
                    f,
                    "{} {}<{}>",
                    prefix,
                    name,
                    args.iter()
                        .map(|a| a.to_string())
                        .collect::<Vec<_>>()
                        .join(", ")
                )
            }
            TypeDesc::Generic(name, args, _) => write!(
                f,
                "{name}<{}>",
                args.iter()
                    .map(ToString::to_string)
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
            // `F(a)`, `x.f(a)` and `x[i]` are applications now, and they are rendered by
            // `tcx::render` -- the same renderer a type-level expression written
            // with operators goes through. That is what there being one shape buys:
            // `F(a)` and `F(a) + 1` read back the same way whether or not the
            // second one needed a parser of its own.
            TypeDesc::Expr(expr) => write!(f, "{}", typeexpr::render(expr)),
            TypeDesc::TypeOf(..) => write!(f, "typeof(...)"),
            TypeDesc::Array(inner) => match inner {
                Some(inner) => write!(f, "[{inner}]"),
                None => write!(f, "[]"),
            },
            TypeDesc::Table(k, v) => {
                let k = k.as_ref().map(ToString::to_string).unwrap_or_default();
                let v = v.as_ref().map(ToString::to_string).unwrap_or_default();
                write!(f, "{}[{k}]({v})", ctype::TAB)
            }
            TypeDesc::Union(ts) => write!(
                f,
                "{}",
                ts.iter()
                    .map(ToString::to_string)
                    .collect::<Vec<_>>()
                    .join(" | ")
            ),
            TypeDesc::TypeTuple(ts, rest) => {
                let head = ts
                    .iter()
                    .map(ToString::to_string)
                    .collect::<Vec<_>>()
                    .join(", ");
                let suffix = if *rest && !ts.is_empty() { ", " } else { "" };
                let tail = if *rest { "..." } else { "" };
                write!(f, "[{head}{suffix}{tail}]")
            }
            TypeDesc::Splice(inner, _) => write!(f, "...{inner}"),
            TypeDesc::TypeTable(ts) => write!(
                f,
                "{}[{}]",
                ctype::TAB,
                ts.iter()
                    .map(|f| format!("{}: {}", f.key, f.ty))
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
            TypeDesc::Function(ft) => match ft {
                Some(ft) => write!(f, "{ft}"),
                None => write!(f, "{}", ctype::FUN),
            },
            TypeDesc::FnLit(..) => write!(f, "type fn"),
            TypeDesc::AnyTypeKind(_) => write!(f, "type"),
            TypeDesc::ShapeTypeKind(shape, args, _) if args.is_empty() => {
                write!(f, "type {}", shape.name())
            }
            TypeDesc::ShapeTypeKind(shape, args, _) => write!(
                f,
                "type {}<{}>",
                shape.name(),
                args.iter()
                    .map(ToString::to_string)
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
            TypeDesc::ConstLitKind(None, _) => write!(f, "const"),
            TypeDesc::ConstLitKind(Some(inner), _) => write!(f, "const {inner}"),
            TypeDesc::NonNil(inner) => write!(f, "{inner}!"),
            TypeDesc::Nilable(inner) => write!(f, "{inner}?"),
            TypeDesc::Rec(inner) => write!(f, "rec {inner}"),
            TypeDesc::SelfType(_) => write!(f, "Self"),
            TypeDesc::Pattern(p, _) => write!(f, "where({p:?})"),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, SpanMut)]
pub struct DukaChunk {
    pub block: Block,
    pub attrs: Attrs,
    pub span: Span,
    pub source_info: SourceInfo,
    pub logic: Box<LogicDatabase>,
}

/// The one walk over a type.
///
/// Every arm that can hold another type reaches it, and an arm that cannot is
/// absent rather than matched-and-ignored -- so adding a shape that holds a type
/// and forgetting this is a change that does not compile, which is the property
/// the two hand-written lists this replaces did not have.
impl Visit for TypeDesc {
    fn visit<V: Visitor>(&self, visitor: &mut V) {
        match self {
            TypeDesc::Named(name, span) => visitor.visit_type_name(name, span),
            TypeDesc::Qualified(_, name, args, span) => {
                visitor.visit_type_name(&name.name, span);
                args.visit(visitor);
            }
            TypeDesc::Splice(inner, _) => inner.visit(visitor),
            TypeDesc::Generic(_, args, _) => args.visit(visitor),
            TypeDesc::TypeOf(expr, _) => expr.visit(visitor),
            TypeDesc::Array(Some(inner)) => inner.visit(visitor),
            TypeDesc::Table(k, v) => {
                for inner in [k, v].into_iter().flatten() {
                    inner.visit(visitor);
                }
            }
            TypeDesc::Union(items) | TypeDesc::TypeTuple(items, _) => items.visit(visitor),
            TypeDesc::TypeTable(fields) => {
                for f in fields.iter() {
                    f.ty.visit(visitor);
                }
            }
            TypeDesc::Function(None) => {}
            TypeDesc::Function(Some(ft)) => {
                ft.params.visit(visitor);
                ft.returns.visit(visitor);
            }
            TypeDesc::FnLit(params, body) => {
                for p in params.iter() {
                    if let TypeFnParam::Typed(_, t, _) = p {
                        t.visit(visitor);
                    }
                }
                body.visit(visitor);
            }
            TypeDesc::ShapeTypeKind(_, args, _) => args.visit(visitor),
            TypeDesc::ConstLitKind(Some(inner), _) => inner.visit(visitor),
            TypeDesc::Expr(expr) => expr.visit(visitor),
            TypeDesc::NonNil(inner) | TypeDesc::Nilable(inner) | TypeDesc::Rec(inner) => {
                inner.visit(visitor)
            }
            // `Pure` is a `Type` and `Array(None)` is an array of nothing: both
            // hold no type to reach.
            TypeDesc::Pure(_)
            | TypeDesc::Array(None)
            | TypeDesc::SelfType(_)
            | TypeDesc::Pattern(..)
            | TypeDesc::AnyTypeKind(_)
            | TypeDesc::ConstLitKind(None, _) => {}
        }
    }
}

impl VisitMut for TypeDesc {
    fn visit_mut<V: VisitorMut>(&mut self, visitor: &mut V) {
        match self {
            TypeDesc::Named(name, span) => visitor.visit_type_name(name, span),
            TypeDesc::Qualified(_, name, args, span) => {
                visitor.visit_type_name(&mut name.name, span);
                args.visit_mut(visitor);
            }
            TypeDesc::Splice(inner, _) => inner.visit_mut(visitor),
            TypeDesc::Generic(_, args, _) => args.visit_mut(visitor),
            TypeDesc::TypeOf(expr, _) => expr.visit_mut(visitor),
            TypeDesc::Array(Some(inner)) => inner.visit_mut(visitor),
            TypeDesc::Table(k, v) => {
                if let Some(k) = k.as_deref_mut() {
                    k.visit_mut(visitor);
                }
                if let Some(v) = v.as_deref_mut() {
                    v.visit_mut(visitor);
                }
            }
            TypeDesc::Union(items) | TypeDesc::TypeTuple(items, _) => items.visit_mut(visitor),
            TypeDesc::TypeTable(fields) => {
                for f in fields.iter_mut() {
                    f.ty.visit_mut(visitor);
                }
            }
            TypeDesc::Function(None) => {}
            TypeDesc::Function(Some(ft)) => {
                ft.params.visit_mut(visitor);
                ft.returns.visit_mut(visitor);
            }
            TypeDesc::FnLit(params, body) => {
                for p in params.iter_mut() {
                    if let TypeFnParam::Typed(_, t, _) = p {
                        t.visit_mut(visitor);
                    }
                }
                body.visit_mut(visitor);
            }
            TypeDesc::ShapeTypeKind(_, args, _) => args.visit_mut(visitor),
            TypeDesc::ConstLitKind(Some(inner), _) => inner.visit_mut(visitor),
            TypeDesc::Expr(expr) => expr.visit_mut(visitor),
            TypeDesc::NonNil(inner) | TypeDesc::Nilable(inner) | TypeDesc::Rec(inner) => {
                inner.visit_mut(visitor)
            }
            TypeDesc::Pure(_)
            | TypeDesc::Array(None)
            | TypeDesc::SelfType(_)
            | TypeDesc::Pattern(..)
            | TypeDesc::AnyTypeKind(_)
            | TypeDesc::ConstLitKind(None, _) => {}
        }
    }
}

impl Visit for DukaChunk {
    fn visit<V: Visitor>(&self, visitor: &mut V) {
        visitor.before();
        self.block.visit(visitor);
        visitor.after();
    }
}
impl VisitMut for DukaChunk {
    fn visit_mut<V: VisitorMut>(&mut self, visitor: &mut V) {
        visitor.before();
        visitor.visit_block(&mut self.block);
        visitor.after();
    }
}
