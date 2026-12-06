//! The type level: what may be written where a type is expected.
//!

use duka_shared::{
    dtype::{
        FnDecl, FnReturn, FnTypeParam, FnWhere, Type, TypeDestructTerm, TypeDestructuring,
        TypeExpr, TypeExprKind, TypePath, TypePathSuffix,
    },
    errors::{DukaSemanticError, Span},
    types::{Spanned, UnOp},
};

use crate::{
    analyzer::{Visit, Visitor},
    parser::ast::{
        AttrTypedName, Block, DestructingTableTerm, DestructingTerm, Destructuring, Expr, Field,
        If, Match, Node, NodeKind, Path, PathSuffix, Pattern, PatternTerm, Stmt, TypeDesc,
        TypeField,
    },
};

pub type DukaTypeParseError = Spanned<DukaSemanticError>;

pub fn type_expr_to_expr(te: &TypeExpr) -> Expr {
    let span = te.1;
    let kind = match &te.0 {
        TypeExprKind::Ref(name) => NodeKind::TypeLit(TypeDesc::Named(name.clone(), span)),
        TypeExprKind::Type(ty) => NodeKind::TypeLit(TypeDesc::Pure((**ty).clone())),
        TypeExprKind::Access(p) => NodeKind::Access(Box::new(type_path_to_ast(p))),
        TypeExprKind::ConstType(cv) => NodeKind::Literal(cv.clone()),
        TypeExprKind::Call(callee, args) => NodeKind::Call(
            Box::new(type_expr_to_expr(callee)),
            args.iter().map(type_expr_to_expr).collect(),
        ),
        TypeExprKind::Union(items) => NodeKind::TypeLit(TypeDesc::Union(
            items.iter().map(type_expr_to_type_desc).collect(),
        )),
        TypeExprKind::Array(inner) => NodeKind::TypeLit(TypeDesc::Array(
            inner.as_ref().map(|t| Box::new(type_expr_to_type_desc(t))),
        )),
        TypeExprKind::Table(k, v) => NodeKind::TypeLit(TypeDesc::Table(
            k.as_ref().map(|t| Box::new(type_expr_to_type_desc(t))),
            v.as_ref().map(|t| Box::new(type_expr_to_type_desc(t))),
        )),
        TypeExprKind::Tuple(items, rest) => NodeKind::Array(
            items
                .iter()
                .map(type_expr_to_expr)
                .chain(rest.iter().map(|r| {
                    let mut e = type_expr_to_expr(r);
                    e.0 = NodeKind::Expr(Box::new(e.clone()));
                    e
                }))
                .collect(),
        ),
        TypeExprKind::Record(fields) => NodeKind::Table(
            fields
                .iter()
                .map(|(n, v)| Field::NameValue((n.to_string(), span), type_expr_to_expr(v), None))
                .collect(),
        ),
        TypeExprKind::Splice(inner) => return type_expr_to_expr(inner),
        TypeExprKind::Unary(inner, op) => {
            NodeKind::Unary(Box::new(type_expr_to_expr(inner)), op.clone())
        }
        TypeExprKind::Binary(l, r, op) => NodeKind::Binary(
            Box::new(type_expr_to_expr(l)),
            Box::new(type_expr_to_expr(r)),
            op.clone(),
        ),
        TypeExprKind::VarArg => NodeKind::VarArg,
        TypeExprKind::Rec(inner) => {
            NodeKind::TypeLit(TypeDesc::Rec(Box::new(type_expr_to_type_desc(inner))))
        }
        TypeExprKind::SelfRef => NodeKind::TypeLit(TypeDesc::SelfType(span)),
        TypeExprKind::Nilable(inner) => {
            NodeKind::TypeLit(TypeDesc::Nilable(Box::new(type_expr_to_type_desc(inner))))
        }
        TypeExprKind::NonNil(inner) => {
            NodeKind::TypeLit(TypeDesc::NonNil(Box::new(type_expr_to_type_desc(inner))))
        }
    };
    Node(kind, span)
}

pub fn type_expr_to_type_desc(te: &TypeExpr) -> TypeDesc {
    match &te.0 {
        TypeExprKind::Ref(name) => TypeDesc::Named(name.clone(), te.1),
        TypeExprKind::Type(ty) => TypeDesc::Pure((**ty).clone()),
        _ => {
            let e = type_expr_to_expr(te);
            TypeDesc::Expr(Box::new(e))
        }
    }
}

fn type_path_span(p: &TypePath) -> Span {
    match p {
        TypePath::Base((_, s)) => *s,
        TypePath::Expr(e) => e.1,
        TypePath::Chain(base, _) => type_path_span(base),
    }
}

fn type_path_to_ast(p: &TypePath) -> Path {
    match p {
        TypePath::Base(n) => Path::Base((n.0.to_string(), n.1)),
        TypePath::Expr(e) => Path::Expr(Box::new(type_expr_to_expr(e))),
        TypePath::Chain(base, suffix) => {
            let s = match suffix {
                TypePathSuffix::NilCheck => PathSuffix::NilCheck(type_path_span(base)),
                TypePathSuffix::Dot(n) => PathSuffix::Dot((n.0.to_string(), n.1)),
                TypePathSuffix::Index(e) => PathSuffix::Index(Box::new(type_expr_to_expr(e))),
            };
            Path::Chain(Box::new(type_path_to_ast(base)), s)
        }
    }
}

#[inline(always)]
fn at(expr: &Expr, node: TypeExprKind) -> TypeExpr {
    TypeExpr(node, expr.1)
}

pub fn expr_to_type_expr(expr: &Expr) -> Result<TypeExpr, DukaTypeParseError> {
    match &expr.0 {
        NodeKind::TypeLit(td) => type_desc_to_type_expr(td),
        NodeKind::Access(path) => Ok(at(expr, TypeExprKind::Access(type_path(path)?))),
        NodeKind::Literal(cv) => Ok(at(expr, TypeExprKind::ConstType(cv.clone()))),
        NodeKind::VarArg => Ok(at(expr, TypeExprKind::VarArg)),
        NodeKind::Call(callee, args) => Ok(at(
            expr,
            TypeExprKind::Call(
                Box::new(expr_to_type_expr(callee)?),
                args.iter()
                    .map(expr_to_type_expr)
                    .collect::<Result<Box<[_]>, _>>()?,
            ),
        )),
        NodeKind::Array(items) => {
            let mut fixed = vec![];
            let mut tail = None;
            for item in items.iter() {
                let te = expr_to_type_expr(item)?;
                if let TypeExprKind::Splice(inner) = &te.0 {
                    tail = Some(inner.clone());
                } else {
                    fixed.push(te);
                }
            }
            Ok(at(
                expr,
                TypeExprKind::Tuple(fixed.into_boxed_slice(), tail),
            ))
        }
        NodeKind::Table(fields) => {
            let mut items = vec![];
            for f in fields.iter() {
                match f {
                    Field::NameValue((name, _), v, _) => {
                        items.push((name.clone().into_boxed_str(), expr_to_type_expr(v)?))
                    }
                    Field::KeyValue(_, _, _) | Field::Value(_) => {
                        return Err((DukaSemanticError::TypePositionUnsupported, expr.1));
                    }
                }
            }
            Ok(at(expr, TypeExprKind::Record(items.into_boxed_slice())))
        }
        NodeKind::Unary(inner, op) => Ok(at(
            expr,
            TypeExprKind::Unary(Box::new(expr_to_type_expr(inner)?), op.clone()),
        )),
        NodeKind::Binary(l, r, op) => Ok(at(
            expr,
            TypeExprKind::Binary(
                Box::new(expr_to_type_expr(l)?),
                Box::new(expr_to_type_expr(r)?),
                op.clone(),
            ),
        )),
        NodeKind::Expr(inner) => expr_to_type_expr(inner),
        _ => Err((DukaSemanticError::TypePositionUnsupported, expr.1)),
    }
}

pub fn type_desc_to_type_expr(td: &TypeDesc) -> Result<TypeExpr, DukaTypeParseError> {
    let span = td.span().unwrap_or_default();
    let node = match td {
        TypeDesc::Function(..) => return Err((DukaSemanticError::TypePositionUnsupported, span)),
        TypeDesc::Pure(t) => TypeExprKind::Type(Box::new(t.clone())),
        TypeDesc::Named(name, _) => TypeExprKind::Ref(name.clone()),
        TypeDesc::Generic(name, args, _) => TypeExprKind::Call(
            Box::new(TypeExpr(TypeExprKind::Ref(name.clone()), span)),
            args.iter()
                .map(type_desc_to_type_expr)
                .collect::<Result<Box<[_]>, _>>()?,
        ),
        TypeDesc::Array(inner) => TypeExprKind::Array(
            inner
                .as_ref()
                .map(|i| type_desc_to_type_expr(i).map(Box::new))
                .transpose()?,
        ),
        TypeDesc::Table(k, v) => TypeExprKind::Table(
            k.as_ref()
                .map(|i| type_desc_to_type_expr(i).map(Box::new))
                .transpose()?,
            v.as_ref()
                .map(|i| type_desc_to_type_expr(i).map(Box::new))
                .transpose()?,
        ),
        TypeDesc::Union(items) => TypeExprKind::Union(
            items
                .iter()
                .map(type_desc_to_type_expr)
                .collect::<Result<_, _>>()?,
        ),
        TypeDesc::TypeTuple(items, rest) => {
            let mut fixed = vec![];
            let mut tail = None;
            for item in items.iter() {
                let te = type_desc_to_type_expr(item)?;
                if let TypeExprKind::Splice(inner) = &te.0 {
                    tail = Some(inner.clone());
                } else {
                    fixed.push(te);
                }
            }
            if *rest && tail.is_none() {
                tail = Some(Box::new(TypeExpr(
                    TypeExprKind::Type(Box::new(Type::Any)),
                    span,
                )));
            }
            TypeExprKind::Tuple(fixed.into_boxed_slice(), tail)
        }
        TypeDesc::Splice(inner, _) => {
            TypeExprKind::Splice(Box::new(type_desc_to_type_expr(inner)?))
        }
        TypeDesc::TypeTable(fields) => TypeExprKind::Record(
            fields
                .iter()
                .map(|f: &TypeField| Ok((f.key.clone(), type_desc_to_type_expr(&f.ty)?)))
                .collect::<Result<Box<[_]>, DukaTypeParseError>>()?,
        ),
        TypeDesc::Expr(e) => return expr_to_type_expr(e),
        TypeDesc::NonNil(inner) => TypeExprKind::NonNil(Box::new(type_desc_to_type_expr(inner)?)),
        TypeDesc::Nilable(inner) => TypeExprKind::Nilable(Box::new(type_desc_to_type_expr(inner)?)),

        TypeDesc::Rec(inner) => TypeExprKind::Rec(Box::new(type_desc_to_type_expr(inner)?)),
        TypeDesc::SelfType(_) => TypeExprKind::SelfRef,

        td if td.is_kind() => {
            return Err((DukaSemanticError::TypePositionUnsupported, span));
        }
        TypeDesc::TypeOf(..) => return Err((DukaSemanticError::TypePositionUnsupported, span)),

        _ => unreachable!(),
    };
    Ok(TypeExpr(node, span))
}

fn type_path(path: &Path) -> Result<TypePath, DukaTypeParseError> {
    match path {
        Path::Base((name, span)) => Ok(TypePath::Base((name.clone().into_boxed_str(), *span))),
        Path::Chain(base, suffix) => {
            let base = Box::new(type_path(base)?);
            let s = match suffix {
                PathSuffix::NilCheck(_) => TypePathSuffix::NilCheck,
                PathSuffix::Dot((name, span)) => {
                    TypePathSuffix::Dot((name.clone().into_boxed_str(), *span))
                }
                PathSuffix::Index(e) => TypePathSuffix::Index(Box::new(expr_to_type_expr(e)?)),
                _ => return Err((DukaSemanticError::TypePositionUnsupported, path.get_span())),
            };
            Ok(TypePath::Chain(base, s))
        }
        Path::Expr(_) => Err((DukaSemanticError::TypePositionUnsupported, path.get_span())),
    }
}

pub fn make_fn_decl(body: &crate::parser::ast::FuncBody) -> Option<Box<FnDecl>> {
    use crate::parser::ast::TypeParam;
    let params = body
        .1
        .iter()
        .map(|TypeParam((name, span), bound, default, mode, literal)| {
            Some(FnTypeParam {
                name: (name.clone().into_boxed_str(), *span),
                bound: bound
                    .as_ref()
                    .map(|b| type_desc_to_type_expr(b))
                    .transpose()
                    .ok()?,
                default: default
                    .as_ref()
                    .map(|d| type_desc_to_type_expr(d))
                    .transpose()
                    .ok()?,
                mode: mode.type_var(),
                behavior: literal.into_type_var(),
            })
        })
        .collect::<Option<Box<[_]>>>()?;
    let wheres = where_to_fn_where(&body.3).ok()?;
    let ensure = body
        .2
        .as_ref()
        .and_then(|r| r.ensure.as_ref())
        .and_then(|(e, _)| expr_to_type_expr(e).ok());
    let returns = match body.2.as_ref() {
        Some(r) => Some(FnReturn {
            tys: r
                .tys
                .iter()
                .map(type_desc_to_type_expr)
                .collect::<Result<Box<[_]>, _>>()
                .ok()?,
            var_arg: r.var_arg,
            var_arg_bind: r
                .var_arg_bind
                .as_ref()
                .map(|(n, _)| n.clone().into_boxed_str()),
            ensure: r
                .ensure
                .as_ref()
                .and_then(|(e, _)| expr_to_type_expr(e).ok()),
            concept: r.concept,
        }),
        None => None,
    };
    Some(Box::new(FnDecl {
        params,
        wheres,
        ensure,
        returns,
    }))
}

pub fn where_to_fn_where(
    clauses: &[crate::parser::ast::WhereClause],
) -> Result<Box<[FnWhere]>, DukaTypeParseError> {
    use crate::parser::ast::WhereClause;
    clauses
        .iter()
        .map(|c| match c {
            WhereClause::Bound((name, _), ty, _) => Ok(FnWhere::Bound(
                name.clone().into_boxed_str(),
                type_desc_to_type_expr(ty)?,
            )),
            WhereClause::Bind(names, ty, _) => Ok(FnWhere::Bind(
                destructuring_to_type(names),
                type_desc_to_type_expr(ty)?,
            )),
            WhereClause::Require(expr, _) => Ok(FnWhere::Require(expr_to_type_expr(expr)?)),
            WhereClause::Match(names, expr, _) => Ok(FnWhere::Match(
                destructuring_to_type(names),
                expr_to_type_expr(expr)?,
            )),
        })
        .collect()
}

fn destructuring_to_type(d: &crate::parser::ast::Destructuring) -> TypeDestructuring {
    use crate::parser::ast::{DestructingTableTerm, Destructuring};
    match d {
        Destructuring::Name(n, _) => TypeDestructuring::Name((n.0.clone().into_boxed_str(), n.1)),
        Destructuring::Table(terms) => TypeDestructuring::Table(
            terms
                .iter()
                .map(|DestructingTableTerm(k, v)| {
                    ((k.0.clone().into_boxed_str(), k.1), term_to_type(v))
                })
                .collect(),
        ),
        Destructuring::Array(terms) => {
            TypeDestructuring::Array(terms.iter().map(term_to_type).collect())
        }
        Destructuring::Variant(_, _, terms) => {
            TypeDestructuring::Array(terms.iter().map(term_to_type).collect())
        }
    }
}

pub fn type_destructuring_to_ast(d: &TypeDestructuring) -> Destructuring {
    match d {
        TypeDestructuring::Name((name, span)) => {
            Destructuring::Name((name.to_string(), *span), None)
        }
        TypeDestructuring::Table(terms) => Destructuring::Table(
            terms
                .iter()
                .map(|((name, span), term)| {
                    DestructingTableTerm((name.to_string(), *span), type_term_to_ast(term))
                })
                .collect(),
        ),
        TypeDestructuring::Array(terms) => {
            Destructuring::Array(terms.iter().map(type_term_to_ast).collect())
        }
    }
}

fn type_term_to_ast(t: &TypeDestructTerm) -> DestructingTerm {
    match t {
        TypeDestructTerm::Bind((name, span)) => {
            DestructingTerm::Bind((name.to_string(), *span), None, None)
        }
        TypeDestructTerm::Ignored => {
            DestructingTerm::Ignored(duka_shared::errors::Span::EMPTY, None)
        }
        TypeDestructTerm::Rest(name) => DestructingTerm::Rest(
            name.as_ref().map(|(name, span)| (name.to_string(), *span)),
            duka_shared::errors::Span::EMPTY,
        ),
        TypeDestructTerm::Term(d) => DestructingTerm::Term(type_destructuring_to_ast(d)),
    }
}

fn term_to_type(t: &DestructingTerm) -> TypeDestructTerm {
    use crate::parser::ast::DestructingTerm;
    match t {
        DestructingTerm::Bind(n, _, _) => {
            TypeDestructTerm::Bind((n.0.clone().into_boxed_str(), n.1))
        }
        DestructingTerm::Ignored(..) => TypeDestructTerm::Ignored,
        DestructingTerm::Rest(n, _) => TypeDestructTerm::Rest(
            n.as_ref()
                .map(|name| (name.0.clone().into_boxed_str(), name.1)),
        ),
        DestructingTerm::Term(d) => TypeDestructTerm::Term(destructuring_to_type(d)),
        DestructingTerm::Group(d, _, _) => TypeDestructTerm::Term(destructuring_to_type(d)),
    }
}

/// Walks one expression and remembers the first node that is not part of the
/// type-level subset. The traversal comes from the derived visitor, so a node
/// added to the language later is covered without touching this.
pub struct TypeLevelGate {
    offender: Option<Span>,
}

impl TypeLevelGate {
    /// The span of the first construct in `expr` the type level cannot
    /// evaluate, if there is one.
    pub fn first_offender(expr: &Expr) -> Option<Span> {
        let mut gate = TypeLevelGate { offender: None };
        expr.visit(&mut gate);
        gate.offender
    }
}

impl Visitor for TypeLevelGate {
    fn visit_node(&mut self, stmt: &Stmt) {
        if self.offender.is_none() && !stmt.0.is_tcx() {
            self.offender = Some(stmt.1);
        }
    }
}

/// Renders a type-level expression back to something readable. This covers the
/// subset above, which is all that can reach a type position; anything else is
/// printed as its shape rather than guessed at. It is the display half of the
/// same question the gate answers on the checking half.
pub fn render(expr: &Expr) -> String {
    match &expr.0 {
        NodeKind::Empty => "never".into(),
        NodeKind::VarArg => "...".into(),
        NodeKind::Literal(cv) => cv.to_string(),
        NodeKind::TypeLit(td) => td.to_string(),
        NodeKind::Access(path) => render_path(path),
        NodeKind::Call(callee, args) => format!(
            "{}({})",
            render(callee),
            args.iter().map(render).collect::<Vec<_>>().join(", ")
        ),
        NodeKind::Unary(inner, op) => match op {
            UnOp::Not => format!("not {}", render(inner)),
            UnOp::BitNot => format!("~{}", render(inner)),
            UnOp::Minus => format!("-{}", render(inner)),
            UnOp::Length => format!("#{}", render(inner)),
        },
        NodeKind::Binary(l, r, op) => format!("{} {} {}", render(l), op.name(), render(r)),
        NodeKind::If(ifb) => render_if(ifb),
        NodeKind::Match(m) => render_match(m),
        NodeKind::Do(blk, ..) => render_block(blk),
        NodeKind::Table(fields) => format!(
            "{{{}}}",
            fields
                .iter()
                .map(|f| match f {
                    Field::NameValue((name, _), value, _) => format!("{name}: {}", render(value)),
                    Field::KeyValue(k, v, _) => format!("[{}] = {}", render(k), render(v)),
                    Field::Value(v) => render(v),
                })
                .collect::<Vec<_>>()
                .join(", ")
        ),
        NodeKind::Array(items) => {
            format!(
                "[{}]",
                items.iter().map(render).collect::<Vec<_>>().join(", ")
            )
        }
        other => format!("({other:?})"),
    }
}

fn render_path(path: &Path) -> String {
    match path {
        Path::Base((name, _)) => name.to_string(),
        Path::Expr(e) => render(e),
        Path::Chain(base, suffix) => match suffix {
            PathSuffix::Dot((name, _)) => format!("{}.{name}", render_path(base)),
            PathSuffix::Index(idx) => format!("{}[{}]", render_path(base), render(idx)),
            PathSuffix::Colon((name, _)) => format!("{}:{name}", render_path(base)),
            PathSuffix::TypeArgs(..) => format!("{}.<type(s)>", render_path(base)),
            PathSuffix::NilCheck(_) => format!("{}?", render_path(base)),
        },
    }
}

fn render_if(ifb: &If) -> String {
    // `IfClause` is (block, condition): `If.0` is the first `if`, `If.1` the
    // `elseif`s, and `If.2` the `else` block.
    let mut out = format!("if {} ", render(&ifb.0.1));
    out.push_str(&render_block(&ifb.0.0));
    out.push(' ');
    for clause in ifb.1.iter() {
        out.push_str(&format!("elseif {} ", render(&clause.1)));
        out.push_str(&render_block(&clause.0));
        out.push(' ');
    }
    if let Some(else_block) = &ifb.2 {
        out.push_str(&format!("else {} ", render_block(else_block)));
    }
    out.push_str("end");
    out
}

fn render_match(m: &Match) -> String {
    let mut out = format!("match {} then ", render(&m.0));
    for clause in m.1.iter() {
        out.push_str(&format!(
            "{} -> {}; ",
            render_pattern(&clause.0),
            render_block(&clause.1)
        ));
    }
    if let Some(else_block) = &m.2 {
        out.push_str(&format!("else {} ", render_block(else_block)));
    }
    out.push_str("end");
    out
}

fn render_pattern(pattern: &Pattern) -> String {
    match &pattern.0 {
        PatternTerm::Constant(cv) => render(cv),
        PatternTerm::Bind((name, _), _) => name.to_string(),
        PatternTerm::Type((name, _), _) => name.to_string(),
        other => format!("({other:?})"),
    }
}

#[inline]
/// The name of a declared name, off an `AttrName`, which is a name with its
/// attributes and its optional annotation, all inside a span.
fn attr_name(name: &AttrTypedName) -> String {
    let (((name, _), _, _), _) = name;
    name.to_string()
}

fn render_block(block: &Block) -> String {
    block
        .0
        .iter()
        .map(|stmt| match &stmt.0 {
            NodeKind::Expr(e) => render(e),
            NodeKind::Call(callee, args) => format!(
                "{}({})",
                render(callee),
                args.iter().map(render).collect::<Vec<_>>().join(", ")
            ),
            NodeKind::Return(items, ..) => format!(
                "return {}",
                items.iter().map(render).collect::<Vec<_>>().join(", ")
            ),
            NodeKind::Define(names, values, ..) => format!(
                "local {} = {}",
                names.iter().map(attr_name).collect::<Vec<_>>().join(", "),
                values.iter().map(render).collect::<Vec<_>>().join(", ")
            ),
            NodeKind::TypeAlias((name, _), ty) => format!("type {} = {ty}", name.0.0),
            NodeKind::Assign(paths, values) => format!(
                "{} = {}",
                paths.iter().map(render_path).collect::<Vec<_>>().join(", "),
                values.iter().map(render).collect::<Vec<_>>().join(", ")
            ),
            NodeKind::If(ifb) => render_if(ifb),
            NodeKind::Match(m) => render_match(m),
            NodeKind::Do(blk, ..) => format!("do {} end", render_block(blk)),
            NodeKind::While(cond, blk, ..) => {
                format!("while {} {} end", render(cond), render_block(blk))
            }
            NodeKind::Break(..) => "break".into(),
            NodeKind::Continue(..) => "continue".into(),
            NodeKind::Empty => String::new(),
            other => format!("({other:?})"),
        })
        .filter(|line| !line.is_empty())
        .collect::<Vec<_>>()
        .join("; ")
}

/// Renders a type-level expression back to something readable, for a hover and
/// for the `Display` of an annotation. This is not the original text, which is
/// not reachable from here; it covers the subset above, which is all that can

#[cfg(test)]
mod tests {
    use super::*;
    use crate::parser::ast::{
        BangCollected, BangCollectedSource, Block, FuncBody, Node, NodeKind, Path, TypeDesc,
    };
    use duka_shared::{
        dtype::Type,
        errors::Position,
        types::{BinOp, UnOp},
        value::ConstValue,
    };

    fn expr(kind: NodeKind) -> Expr {
        Node(kind, Span::EMPTY)
    }
    fn stmt(kind: NodeKind) -> Stmt {
        Node(kind, Span::EMPTY)
    }
    /// An expression-level `and`, which is what a predicate clause is made of
    fn and(l: NodeKind, r: NodeKind) -> NodeKind {
        NodeKind::Binary(Box::new(expr(l)), Box::new(expr(r)), BinOp::And)
    }
    fn call_of_a_value_closure() -> NodeKind {
        NodeKind::Call(
            Box::new(expr(NodeKind::Function(empty_body(), [].into()))),
            Box::new([expr(NodeKind::Literal(ConstValue::Int(1)))]),
        )
    }
    fn empty_body() -> FuncBody {
        FuncBody(
            Box::new([]),
            Box::new([]),
            None,
            Box::new([]),
            Box::new(Block::empty()),
        )
    }
    fn empty_block(stmts: Vec<Stmt>) -> Block {
        Block(stmts.into())
    }

    /// The type level is the expression language minus the constructs that only
    /// mean something at runtime.
    #[test]
    fn the_computable_forms_are_type_level() {
        for kind in [
            NodeKind::Literal(ConstValue::Int(1)),
            NodeKind::Literal(ConstValue::Bool(true)),
            NodeKind::Empty,
            NodeKind::VarArg,
            NodeKind::Access(Box::new(Path::Base(("T".into(), Span::EMPTY)))),
            NodeKind::Unary(
                Box::new(expr(NodeKind::Literal(ConstValue::Bool(true)))),
                UnOp::Not,
            ),
            NodeKind::Binary(
                Box::new(expr(NodeKind::Literal(ConstValue::Int(1)))),
                Box::new(expr(NodeKind::Literal(ConstValue::Int(2)))),
                BinOp::Add,
            ),
            and(
                NodeKind::Literal(ConstValue::Bool(true)),
                NodeKind::Literal(ConstValue::Bool(false)),
            ),
            NodeKind::TypeLit(TypeDesc::Pure(Type::Int)),
        ] {
            assert!(
                TypeLevelGate::first_offender(&expr(kind.clone())).is_none(),
                "{kind:?} should be type level"
            );
        }
    }

    /// The runtime-only forms are what the gate exists for: without it they
    /// reach the evaluator, which answers `any` instead of refusing.
    #[test]
    fn the_runtime_only_forms_are_refused() {
        for kind in [
            NodeKind::Function(empty_body(), [].into()),
            NodeKind::BangCollected(BangCollected {
                name: "x".into(),
                source: BangCollectedSource::Raw("1".into()),
            }),
        ] {
            assert!(
                TypeLevelGate::first_offender(&expr(kind.clone())).is_some(),
                "{kind:?} should be refused at the type level"
            );
        }
    }

    /// The gate has to look inside, not just at the root: the offending node is
    /// usually buried under a call or a comparison.
    #[test]
    fn an_offender_is_found_below_the_root() {
        let deep = and(
            call_of_a_value_closure(),
            NodeKind::Literal(ConstValue::Bool(true)),
        );
        assert!(TypeLevelGate::first_offender(&expr(deep)).is_some());
    }

    /// A type-level `do` block carries type-level statements, and the gate has
    /// to hold those to the same subset as the expressions around them.
    #[test]
    fn a_type_level_block_is_judged_by_its_statements() {
        let good = expr(NodeKind::Do(
            Box::new(empty_block(vec![stmt(NodeKind::Expr(Box::new(expr(
                NodeKind::Literal(ConstValue::Int(1)),
            ))))])),
            false,
            None,
        ));
        assert_eq!(TypeLevelGate::first_offender(&good), None);

        // a nested function declaration is not something a type position evaluates
        let bad = expr(NodeKind::Do(
            Box::new(empty_block(vec![stmt(NodeKind::FunctionDecl(
                Path::Base(("f".into(), Span::EMPTY)),
                Default::default(),
                Box::new(empty_body()),
                false,
            ))])),
            false,
            None,
        ));
        assert!(TypeLevelGate::first_offender(&bad).is_some());
    }

    /// The span reported is the offending node's own, so the diagnostic lands
    /// on the construct and not on the whole annotation.
    #[test]
    fn the_reported_span_is_the_offending_node() {
        let at = |line| Span {
            start: Position {
                line,
                column: 1,
                at_char: 0,
            },
            end: Position {
                line,
                column: 9,
                at_char: 8,
            },
        };
        let buried = Node(
            and(
                NodeKind::Call(
                    Box::new(Node(NodeKind::Function(empty_body(), [].into()), at(7))),
                    Box::new([expr(NodeKind::Literal(ConstValue::Int(1)))]),
                ),
                NodeKind::Literal(ConstValue::Bool(true)),
            ),
            at(1),
        );
        assert_eq!(
            TypeLevelGate::first_offender(&buried).map(|s| s.start.line),
            Some(7)
        );
    }
}
