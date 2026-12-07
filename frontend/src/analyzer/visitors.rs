use super::AnalyzerData;
use crate::analyzer::objects::is_metamethod_name;
use crate::analyzer::{VisitMut, Visitor, VisitorMut, destructuring};
use crate::lexer::span_mut::SpanMut;
use crate::parser::ast::{
    AttrData, AttrTypedName, BangDoNode, Block, DestructingTableTerm, DestructingTerm,
    Destructuring, DukaChunk, EnumDef, EnumVariant, Expr, Field, FuncBody, If, IfClause, Linq,
    LinqClause, Match, MatchClause, Name, Node, NodeKind, ObjectDef, ObjectProperty, Param, Path,
    PathSuffix, PatternArrayTerm, PatternFieldTerm, PatternOp, PatternTerm, QualKind, QualName,
    ReturnAnnotation, Stmt, TypeDesc, TypeField, TypeParam, get_attr, has_attr,
};
use duka_shared::constants::{MetaMethod, catt};
use duka_shared::dtype::{Type, TypeKind};
use duka_shared::types::Pipeline;
use duka_shared::utils::{DynBitSet, SymbolTableViewer};
use duka_shared::{
    constants::{cgen, cpar, csugar, ctype},
    errors::{DukaErrorKind, DukaSemanticError, DukaSpannedError, Span},
    types::{BinOp, SourceInfo, SourceName, Spanned, UnOp},
    value::{ConstValue, DukaFloat, DukaInt},
};
use std::cmp::Ordering;
use std::collections::HashMap;
use std::sync::Arc;
use std::{mem, vec};

macro_rules! checker {
    ($name: ident ($($var_name: ident : $var_type: ty = $var_val: expr),*), $($visitor: item),+) => {
        pub struct $name<'a> {
            $($var_name : $var_type),*,
            source_info: Arc<SourceInfo>,
            errors: Vec<DukaSpannedError>,
            #[allow(unused)]
            data: &'a AnalyzerData
        }
        impl<'a> $name<'a> {
            pub fn new(source_info: impl Into<Arc<SourceInfo>>, data: &'a AnalyzerData) -> Self {
                Self {
                    $($var_name: $var_val),*,
                    errors: vec![],
                    source_info: source_info.into(),
                    data
                }
            }
            fn error<const N: usize>(&mut self, kind: impl Into<DukaErrorKind>, span: Span, related: [(Box<str>, Span); N]) {
                self.errors.push(DukaSpannedError{
                    level: Default::default(),
                    kind: kind.into(),
                    span,
                    source_info: self.source_info.clone(),
                    related: related.into()
                })
            }
        }
        impl Visitor for $name<'_> {
            $($visitor)+
            fn report(&self) -> impl Iterator<Item = DukaSpannedError> {
                self.errors.iter().cloned().into_iter()
            }
        }
    };
}
macro_rules! transformer {
    ($name: ident ($($var_name: ident : $var_type: ty = $var_val: expr),*), $($visitor: item),+) => {
        pub struct $name {
            #[allow(unused)]
            source_info: Arc<SourceInfo>,
            #[allow(unused)]
            errors: Vec<DukaSpannedError>,
            $($var_name : $var_type),*
        }

        impl $name {
            pub fn new(source_info: impl Into<Arc<SourceInfo>>) -> Self {
                Self {
                    source_info: source_info.into(),
                    errors: vec![],
                    $($var_name: $var_val),*
                }
            }
            #[allow(unused)]
            fn error<const N: usize>(&mut self, kind: impl Into<DukaErrorKind>, span: Span, related: [(Box<str>, Span); N]) {
                self.errors.push(DukaSpannedError{
                    level: Default::default(),
                    kind: kind.into(),
                    span,
                    source_info: self.source_info.clone(),
                    related: related.into()
                })
            }
        }
        impl VisitorMut for $name {
            $($visitor)+
            fn report(&self) -> impl Iterator<Item = DukaSpannedError> {
                self.errors.iter().cloned().into_iter()
            }
        }
    };
}

macro_rules! adapting {
    (<- $input: expr) => {
        mem::take($input)
    };
    ($pattern: pat in $input: expr) => {
        let $pattern = mem::take($input) else {
            unreachable!()
        };
    };
    ($src: ident <- $val: expr) => {
        let _ = mem::replace($src, $val);
    };
    ($a: ident <-> $b: ident) => {
        mem::swap($a, $b);
    };
}

macro_rules! return_ {
    ($e: expr, $s: expr) => {
        Node(NodeKind::Return($e, false), $s)
    };
}
/// The exit of a `do`-expression, and with it the block's value
macro_rules! break_ {
    ($e: expr, $s: expr) => {
        Node(NodeKind::Break(None, $e, false), $s)
    };
}
macro_rules! path {
    () => {};
    (:{$e: expr}) => {
        PathSuffix::Colon($e)
    };
    ([$e: expr]) => {
        PathSuffix::Index($e)
    };
    (.{$e: expr}) => {
        PathSuffix::Dot($e)
    };
    ([$e: expr]$($right: tt)+) => {
        PathSuffix::Index($e) + path!($($right: tt)*)
    };
    (.{$e: expr}$($right: tt)+) => {
        PathSuffix::Dot($e) + path!($($right: tt)*)
    };
    (($e: expr)$($right: tt)*) => {
        boxed!(Path::Expr($e) + path!($($right)*))
    };
}
macro_rules! access {
    ($e: expr, $s: expr) => {
        Node(NodeKind::Access($e), $s)
    };
}
macro_rules! literal {
    ($e: expr, $s: expr) => {
        Node(NodeKind::Literal($e), $s)
    };
}
macro_rules! define {
    (local {$name: expr} = {$expr: expr}) => {
        NodeKind::Define([$name].into(), [$expr].into(), false, false)
    };
}
macro_rules! attrname {
    ($e: expr, $s: expr) => {
        ((name!($e, $s), [].into(), None), $s)
    };
}
macro_rules! name {
    ($e: expr, $s: expr) => {
        ($e.to_owned(), $s)
    };
}
macro_rules! assign {
    ({$target: expr} = {$expr: expr}, $s: expr) => {
        Node(NodeKind::Assign([$target].into(), [$expr].into()), $s)
    };
}
macro_rules! binary {
    ({$l:expr} $op:ident {$r:expr}, $s: expr) => {
        Node(NodeKind::Binary($l, $r, BinOp::$op), $s)
    };
}
macro_rules! boxed {
    ($e: expr) => {
        Box::new($e)
    };
}

/// What encloses the statement a checker is looking at.
///
/// A body carries the `::name::` it was declared under, so a jump that names
/// one can be matched against the stack instead of always taking the top of it.
#[derive(Debug, Clone, PartialEq)]
enum Enclosing {
    Loop(Option<Box<str>>),
    /// a `do` block: `break` leaves it and may carry a value doing so
    DoExpr(Option<Box<str>>),
    /// a function body. Neither a loop nor a block to leave: a `break` here
    /// names a body that does not exist, whatever the function sits inside.
    Function,
}

impl Enclosing {
    /// The name this body answers to, if it was declared under one
    fn name(&self) -> Option<&str> {
        match self {
            Enclosing::Loop(name) | Enclosing::DoExpr(name) => name.as_deref(),
            Enclosing::Function => None,
        }
    }

    fn is_loop(&self) -> bool {
        matches!(self, Enclosing::Loop(_))
    }
}

/// The `::name::` a loop or `do` statement was written with.
fn body_label(kind: &NodeKind) -> Option<Box<str>> {
    let label = match kind {
        NodeKind::While(_, _, _, label)
        | NodeKind::ForNumeric(_, _, _, _, _, label)
        | NodeKind::ForGeneric(_, _, _, _, label)
        | NodeKind::Do(_, _, label) => label,
        _ => return None,
    };
    label.as_ref().map(|name| name.0.clone().into_boxed_str())
}

checker! {
    // The breakable bodies in scope, innermost last. An unnamed `break` takes
    // the innermost one whatever it is; `continue` skips a `do` and takes the
    // innermost loop, which is what `Labels::get_loop` does at codegen. A name
    // picks one further out instead, which is the same walk either way.
    LoopChecker(bodies: Vec<Enclosing> = vec![]),
    fn visit_loop_stmt_block(&mut self, kind: &NodeKind, enter: bool) {
        if enter {
            self.bodies.push(Enclosing::Loop(body_label(kind)));
        } else {
            self.bodies.pop();
        }
    },
    fn visit_do_stmt_block(&mut self, block: &NodeKind, enter: bool) {
        // a `do` the desugarer invented is not a body: a `break` written in it
        // belongs to whatever encloses the fold
        if !block.is_breakable_do() {
            return;
        }
        if enter {
            self.bodies.push(Enclosing::DoExpr(body_label(block)));
        } else {
            self.bodies.pop();
        }
    },
    fn visit_func_block(&mut self, _: &FuncBody, enter: bool) {
        // A closure is compiled as its own function, so a `break` written in it
        // is looking for a body the enclosing one does not have. Codegen finds
        // none and says `OutOfLoop`; saying it here instead keeps the reason and
        // the place to point at.
        if enter {
            self.bodies.push(Enclosing::Function);
        } else {
            self.bodies.pop();
        }

    },
    fn visit_node(&mut self, stmt: &Stmt) {
        let (to, is_break) = match &stmt.0 {
            NodeKind::Break(to, _, false) => (to.as_ref(), true),
            NodeKind::Continue(to) => (to.as_ref(), false),
            _ => return,
        };

        if let Some(name) = to {
            // a jump cannot leave the function it is written in, so the search
            // stops at the innermost body of one
            let limit = self
                .bodies
                .iter()
                .rposition(|b| matches!(b, Enclosing::Function))
                .unwrap_or(self.bodies.len());
            let Some(hit) = self.bodies[..limit]
                .iter()
                .rev()
                .find(|b| b.name() == Some(name.0.as_str()))
            else {
                self.error(DukaSemanticError::InvalidLoopFlowControl, stmt.1, []);
                return;
            };
            if !is_break && !hit.is_loop() {
                // restarting a `do` would re-enter it, which nothing here can
                // express
                self.error(DukaSemanticError::InvalidLoopFlowControl, stmt.1, []);
            }
            return;
        }

        if !is_break {
            // restarting a `do` would re-enter it, which nothing here can
            // express, so a `continue` looks past one for the loop around it
            if self.bodies.last() == Some(&Enclosing::Function)
                || !self.bodies.iter().any(Enclosing::is_loop)
            {
                self.error(DukaSemanticError::InvalidLoopFlowControl, stmt.1, []);
            }
            return;
        }
        if matches!(self.bodies.last(), None | Some(Enclosing::Function)) {
            self.error(DukaSemanticError::InvalidLoopFlowControl, stmt.1, [])
        }
    }
}

pub struct LabelChecker<'a> {
    pending_goto: Vec<Vec<Spanned<Box<str>>>>,
    viewer: SymbolTableViewer<'a>,
    errors: Vec<DukaSpannedError>,
    source_info: Arc<SourceInfo>,
}
impl<'a> LabelChecker<'a> {
    pub fn new(source_info: impl Into<Arc<SourceInfo>>, data: &'a AnalyzerData) -> Self {
        Self {
            pending_goto: vec![vec![]],
            errors: vec![],
            source_info: source_info.into(),
            viewer: SymbolTableViewer::new(&data.1.symbols),
        }
    }
}
impl Visitor for LabelChecker<'_> {
    fn visit_node(&mut self, stmt: &Stmt) {
        if let NodeKind::Goto(ref label) = stmt.0 {
            self.pending_goto
                .last_mut()
                .expect("WTF")
                .push((label.0.as_str().into(), label.1));
        }
    }
    fn after(&mut self) {
        self.check_pending_goto();
    }
    fn visit_func_block(&mut self, _block: &FuncBody, enter: bool) {
        if enter {
            self.pending_goto.push(vec![]);
        } else {
            self.check_pending_goto();
        }
    }
    fn visit_block(&mut self, enter: bool) {
        if enter {
            self.viewer.enter();
        } else {
            self.viewer.exit();
        }
    }
    fn report(&self) -> impl Iterator<Item = DukaSpannedError> {
        self.errors.clone().into_iter()
    }
}
impl LabelChecker<'_> {
    fn error<const N: usize>(
        &mut self,
        kind: impl Into<DukaErrorKind>,
        span: Span,
        related: [(Box<str>, Span); N],
    ) {
        self.errors.push(DukaSpannedError {
            level: Default::default(),
            kind: kind.into(),
            span,
            source_info: self.source_info.clone(),
            related: related.into(),
        })
    }
    fn check_pending_goto(&mut self) {
        if let Some(ps) = self.pending_goto.pop() {
            ps.into_iter().for_each(|(label, span)| {
                if self.viewer.lookup_label(&label).is_none() {
                    self.error(DukaSemanticError::InvisibleGotoLabel(label), span, []);
                }
            });
        }
    }
}

checker! {
    VarArgChecker(
        marks: DynBitSet = DynBitSet::new(),
        places: Vec<Vec<Span>> = vec![],
        collected: Vec<(Span, Option<Span>)> = vec![]
    ),
    fn visit_node(&mut self, expr: &Expr) {
        if matches!(expr.0, NodeKind::VarArg) {
            if matches!(self.marks.last(), Some(false))
                && let Some(cur) = self.places.last_mut() {
                cur.push(expr.1)
            }
        }
        else if matches!(expr.0, NodeKind::Function(..))
            && let Some(spans) = self.places.pop() {
                for span in spans {
                    self.collected.push((span, None));
                }
            }
        // its content had been visited before this is invoked
        else if let NodeKind::FunctionDecl(ref p, ..) = expr.0
            && let Some(spans) = self.places.pop() {
                let func_span = p.get_span();
                for span in spans {
                    self.collected.push((span, Some(func_span)));
                }
            }
    },
    fn visit_func_block(&mut self, func: &FuncBody, enter: bool) {
        if enter {
            self.places.push(vec![]);
            self.marks.push(func.has_var_arg());
        } else {
            self.marks.pop();
        };
    },
    fn after(&mut self) {
        self.check_invalid_var_arg();
    }
}

impl VarArgChecker<'_> {
    fn check_invalid_var_arg(&mut self) {
        for (at, func) in mem::take(&mut self.collected) {
            if let Some(func) = func {
                self.error(
                    DukaSemanticError::InvalidVarArg,
                    at,
                    [("in this function without ...".into(), func)],
                );
            } else {
                self.error(DukaSemanticError::InvalidVarArg, at, []);
            }
        }
    }
}

transformer! {
    CalcFoldTransformer(seq: usize = 0),
    fn visit_node(&mut self, expr: &mut Expr) {
        // `a ?? b` is read once from `a`; `b` only when that was nil.
        if matches!(&expr.0, NodeKind::Binary(_, _, BinOp::NilOr)) {
            let span = expr.1;
            let NodeKind::Binary(l, r, _) = &mut expr.0 else {
                unreachable!()
            };
            let l = adapting!(<- l);
            let r = adapting!(<- r);
            self.seq += 1;
            let temp = (format!("{}{}", csugar::NIL_OR, self.seq), span);
            let path = Path::Base(temp.clone());
            let read = Node(NodeKind::Access(Box::new(path.clone())), span);
            // Testing the runtime kind, rather than `== nil`, keeps the test
            // exact when the left side is a table: `==` may run a metatable's
            // `__eq`, but `typeof` looks at the value itself.
            let cond = Node(
                type_to_checker(
                    Type::Nil,
                    Node(NodeKind::Access(Box::new(path)), span),
                ),
                span,
            );
            // Each branch breaks its own value, so the condition's facts are in
            // force while that value is read: the else arm knows the temp is not
            // nil, which is what removes the nil from the result type.
            let when_nil = break_!([*r].into(), span);
            let when_some = break_!([read].into(), span);
            let branch = If(
                IfClause(Box::new(Block([when_nil].into())), Box::new(cond)),
                [].into(),
                Some(Box::new(Block([when_some].into()))),
            );
            let def = Node(
                NodeKind::Define(
                    [((temp.clone(), [].into(), None), span)].into(),
                    [*l].into(),
                    false,
                    false,
                ),
                span,
            );
            expr.0 = NodeKind::Do(
                Box::new(Block([def, Node(NodeKind::If(branch), span)].into())),
                false,
                None,
            );
            return;
        }

        match &mut expr.0 {
            NodeKind::Binary(l, r, op @ BinOp::Pipeline(_) | op @ BinOp::PipelineL) => {
                if let BinOp::Pipeline(pl) = op {
                    // `data |> f(args)` -> `f(data, args)`：数据前插
                    let (func, mut params) = match &mut **r {
                        Node(NodeKind::Call(func, params), _) => {
                            (*adapting!(<- func), adapting!(<- params).to_vec())
                        }
                        node => (adapting!(<- node), vec![])
                    };

                    let l = adapting!(<- l);
                    let at = match pl {
                        Pipeline::At(a) => *a,
                        Pipeline::Tail => params.len()
                    };

                    match at.cmp(&params.len()) {
                        Ordering::Less => params.insert(at, *l),
                        Ordering::Equal => params.push(*l),
                        Ordering::Greater => {
                            params.extend(std::iter::repeat_n(
                                Node(NodeKind::Literal(
                                    ConstValue::Nil
                                ), l.1),
                                at - params.len()
                            ));
                            params.push(*l);
                        }
                    };
                    expr.0 = NodeKind::Call(Box::new(func), params.into());
                } else {
                    // `f(args) <| data` -> `f(args, data)`：数据后追加
                    let NodeKind::Call(func, params) = &mut l.0 else {
                        let r = adapting!(<- r);
                        let l = adapting!(<- l);
                        expr.0 = NodeKind::Call(l, [*r].into());
                        return;
                    };
                    let r = adapting!(<- r);
                    let func = adapting!(<- func);
                    let mut params = adapting!(<- params).into_vec();
                    params.push(*r);
                    expr.0 = NodeKind::Call(func, params.into());
                }
            },
            NodeKind::Binary(l, r, op) => {
                if let Some(new_expr) = Self::fold_binary(&mut l.0, &mut r.0, op) {
                    expr.0 = new_expr
                }
            },
            NodeKind::Unary(e, op) => {
                if let Some(new_expr) = Self::fold_unary(&e.0, op) {
                    expr.0 = new_expr
                }
            }
            _ => ()
        }
    }
}
impl CalcFoldTransformer {
    fn fold_unary(e: &NodeKind, op: &UnOp) -> Option<NodeKind> {
        fn do_unary(e: &ConstValue, op: &UnOp) -> Option<ConstValue> {
            match op {
                UnOp::BitNot => {
                    if let ConstValue::Int(i) = e {
                        Some(ConstValue::Int(!i))
                    } else {
                        None
                    }
                }
                UnOp::Minus => Some(match e {
                    ConstValue::Int(i) => ConstValue::Int(-i),
                    ConstValue::Float(f) => ConstValue::Float(-f),
                    _ => return None,
                }),
                UnOp::Not => Some(ConstValue::Bool(!e.eval_to_bool())),
                UnOp::Length => match e {
                    ConstValue::String(..) => Some(ConstValue::Int({
                        e.get_string().unwrap().len() as DukaInt
                    })),
                    // ConstValue::ConstTable(table) if e.is_const() => {
                    //     Some(ConstValue::Int(table.len() as DukaInt))
                    // }
                    _ => None,
                },
            }
        }

        match e {
            NodeKind::Literal(e) => do_unary(e, op).map(NodeKind::Literal),
            _ => None,
        }
    }

    fn fold_binary(l: &mut NodeKind, r: &mut NodeKind, op: &BinOp) -> Option<NodeKind> {
        fn do_binary(lv: &ConstValue, rv: &ConstValue, op: &BinOp) -> Option<ConstValue> {
            fn do_cmp(
                lv: &ConstValue,
                rv: &ConstValue,
                fi: fn(&DukaInt, &DukaInt) -> bool,
                ff: fn(&DukaFloat, &DukaFloat) -> bool,
            ) -> Option<ConstValue> {
                Some(ConstValue::Bool(match (lv, rv) {
                    (ConstValue::Int(i1), ConstValue::Int(i2)) => fi(i1, i2),
                    (ConstValue::Float(f1), ConstValue::Float(f2)) => ff(f1, f2),
                    (ConstValue::Int(i), ConstValue::Float(f)) => ff(&(*i as DukaFloat), f),
                    (ConstValue::Float(f), ConstValue::Int(i)) => ff(f, &(*i as DukaFloat)),
                    _ => return None,
                }))
            }
            fn do_arith(
                lv: &ConstValue,
                rv: &ConstValue,
                fi: fn(DukaInt, DukaInt) -> DukaInt,
                ff: fn(DukaFloat, DukaFloat) -> DukaFloat,
            ) -> Option<ConstValue> {
                Some(match (lv, rv) {
                    (ConstValue::Int(i1), ConstValue::Int(i2)) => ConstValue::Int(fi(*i1, *i2)),
                    (ConstValue::Float(f1), ConstValue::Float(f2)) => {
                        ConstValue::Float(ff(*f1, *f2))
                    }
                    (ConstValue::Int(i), ConstValue::Float(f)) => {
                        ConstValue::Float(ff(*i as DukaFloat, *f))
                    }
                    (ConstValue::Float(f), ConstValue::Int(i)) => {
                        ConstValue::Float(ff(*f, *i as DukaFloat))
                    }
                    _ => return None,
                })
            }

            fn do_arith_i(
                lv: &ConstValue,
                rv: &ConstValue,
                fi: fn(DukaInt, DukaInt) -> DukaInt,
            ) -> Option<ConstValue> {
                let (a, b) = match (lv, rv) {
                    (ConstValue::Int(i1), ConstValue::Int(i2)) => (*i1, *i2),
                    (ConstValue::Float(f1), ConstValue::Float(f2)) => {
                        (*f1 as DukaInt, *f2 as DukaInt)
                    }
                    (ConstValue::Int(i), ConstValue::Float(f)) => (*i, *f as DukaInt),
                    (ConstValue::Float(f), ConstValue::Int(i)) => (*f as DukaInt, *i),
                    _ => return None,
                };
                Some(ConstValue::Int(fi(a, b)))
            }

            fn do_arith_f(
                lv: &ConstValue,
                rv: &ConstValue,
                ff: fn(DukaFloat, DukaFloat) -> DukaFloat,
            ) -> Option<ConstValue> {
                let (a, b) = match (lv, rv) {
                    (ConstValue::Int(i1), ConstValue::Int(i2)) => {
                        (*i1 as DukaFloat, *i2 as DukaFloat)
                    }
                    (ConstValue::Float(f1), ConstValue::Float(f2)) => (*f1, *f2),
                    (ConstValue::Int(i), ConstValue::Float(f)) => (*i as DukaFloat, *f),
                    (ConstValue::Float(f), ConstValue::Int(i)) => (*f, *i as DukaFloat),
                    _ => return None,
                };
                Some(ConstValue::Float(ff(a, b)))
            }

            match op {
                BinOp::Add => do_arith(lv, rv, DukaInt::wrapping_add, std::ops::Add::add),
                BinOp::Sub => do_arith(lv, rv, DukaInt::wrapping_sub, std::ops::Sub::sub),
                BinOp::Multiply => do_arith(lv, rv, DukaInt::wrapping_mul, std::ops::Mul::mul),
                BinOp::Divide => do_arith_f(lv, rv, std::ops::Div::div),
                BinOp::Pow => do_arith_f(lv, rv, |a, b| a.powf(b)),
                BinOp::IDivide => do_arith(
                    lv,
                    rv,
                    |a, b| {
                        // floor 除:向负无穷取整
                        let mut r = a / b;
                        if (a % b) != 0 && (a < 0) != (b < 0) {
                            r -= 1;
                        }
                        r
                    },
                    |a, b| (a / b).floor(),
                ),
                BinOp::Mod => do_arith(
                    lv,
                    rv,
                    |a, b| {
                        // floor 取模:满足 a == (a//b)*b + (a%b)
                        let mut r = a / b;
                        if (a % b) != 0 && (a < 0) != (b < 0) {
                            r -= 1;
                        }
                        a - r * b
                    },
                    |a, b| a - (a / b).floor() * b,
                ),

                BinOp::BitAnd => do_arith_i(lv, rv, std::ops::BitAnd::bitand),
                BinOp::BitOr => do_arith_i(lv, rv, std::ops::BitOr::bitor),
                BinOp::BitXor => do_arith_i(lv, rv, std::ops::BitXor::bitxor),
                BinOp::ShiftL => do_arith_i(lv, rv, std::ops::Shl::shl),
                BinOp::ShiftR => do_arith_i(lv, rv, std::ops::Shr::shr),

                BinOp::Greater => do_cmp(lv, rv, PartialOrd::gt, PartialOrd::gt),
                BinOp::GreaterEqual => do_cmp(lv, rv, PartialOrd::ge, PartialOrd::ge),
                BinOp::Less => do_cmp(lv, rv, PartialOrd::lt, PartialOrd::lt),
                BinOp::LessEqual => do_cmp(lv, rv, PartialOrd::le, PartialOrd::le),

                BinOp::Equal => {
                    let eq = match (lv, rv) {
                        (ConstValue::Int(i1), ConstValue::Int(i2)) => i1 == i2,
                        (ConstValue::Float(f1), ConstValue::Float(f2)) => f1 == f2,
                        (ConstValue::Int(i), ConstValue::Float(f)) => (*i as DukaFloat) == *f,
                        (ConstValue::Float(f), ConstValue::Int(i)) => *f == (*i as DukaFloat),
                        _ => lv.eq(rv),
                    };
                    Some(ConstValue::Bool(eq))
                }
                BinOp::NotEqual => {
                    let eq = match (lv, rv) {
                        (ConstValue::Int(i1), ConstValue::Int(i2)) => i1 == i2,
                        (ConstValue::Float(f1), ConstValue::Float(f2)) => f1 == f2,
                        (ConstValue::Int(i), ConstValue::Float(f)) => (*i as DukaFloat) == *f,
                        (ConstValue::Float(f), ConstValue::Int(i)) => *f == (*i as DukaFloat),
                        _ => lv.eq(rv),
                    };
                    Some(ConstValue::Bool(!eq))
                }

                BinOp::And => Some(if lv.eval_to_bool() {
                    rv.clone()
                } else {
                    lv.clone()
                }),
                BinOp::Or => Some(if lv.eval_to_bool() {
                    lv.clone()
                } else {
                    rv.clone()
                }),
                BinOp::Xor => Some(ConstValue::Bool(lv.eval_to_bool() ^ rv.eval_to_bool())),

                BinOp::Concat => {
                    if let (Some(a), Some(b)) = (lv.get_string(), rv.get_string()) {
                        let mut result = Vec::with_capacity(a.len() + b.len());
                        result.extend_from_slice(a.as_bytes());
                        result.extend_from_slice(b.as_bytes());
                        Some(ConstValue::String(result.as_slice().into()))
                    } else {
                        None
                    }
                }
                _ => None,
            }
        }

        match (l, r) {
            (NodeKind::Literal(lv), NodeKind::Literal(rv)) => {
                do_binary(lv, rv, op).map(NodeKind::Literal)
            }
            _ => None,
        }
    }
}

transformer! {
    MeaninglessTransformer(),
    fn visit_node(&mut self, stmt: &mut Stmt) {
        match stmt.0 {
            NodeKind::If(ref mut if_) => {
                let target = adapting!(<- if_);
                let result = match self.adapt_if(target) {
                    AdaptedIf::Empty => NodeKind::Empty,
                    AdaptedIf::Do(block) => NodeKind::Do(block, false, Some((cpar::NOLAB.into(), stmt.1))),
                    AdaptedIf::If(if_) => NodeKind::If(if_),
                    _ => unimplemented!()
                };
                stmt.0 = result
            },
            NodeKind::While(ref cond, ..) if matches!(**cond, Node(NodeKind::Literal(ConstValue::Bool(false)), _)) => {
                stmt.0 = NodeKind::default()
            },
            NodeKind::Do(ref v, ..) if v.is_empty() => {
                stmt.0 = NodeKind::Literal(ConstValue::Nil);
            },
            NodeKind::Assign(..) => {
                let NodeKind::Assign(left, right) = adapting!(<- &mut stmt.0) else {
                    unreachable!()
                };

                let l_len = left.len();
                let r_len = right.len();
                let mut iter_a = left.into_iter();
                let mut iter_b = right.into_iter();

                let mut left = Vec::with_capacity(l_len);
                let mut right = Vec::with_capacity(r_len);

                loop {
                    match (iter_a.next(), iter_b.next()) {
                        (Some(a), Some(b)) => {
                            if let Node(NodeKind::Access(ref path2), _) = b && a == **path2 {
                                continue
                            }

                            left.push(a);
                            right.push(b);
                        }
                        (Some(a), None) => {
                            left.push(a);
                        },
                        (None, Some(b)) => {
                            right.push(b);
                        },
                        (None, None) => break,
                    }
                }

                stmt.0 = NodeKind::Assign(left.into(), right.into());
            },
            _ => ()
        }
    }
}

enum AdaptedIf {
    If(If),
    Do(Box<Block>),
    Empty,
    InsertStmts(Box<Stmt>, Box<Stmt>),
}

impl MeaninglessTransformer {
    fn adapt_if(&self, target: If) -> AdaptedIf {
        fn adapt_if_inner(
            if_clause: IfClause,
            else_if_clauses: Box<[IfClause]>,
            else_clause: Option<Box<Block>>,
        ) -> AdaptedIf {
            enum AdaptedClause {
                Never,
                Always,
                Keep,
            }
            fn adapt_if_clause(clause: &IfClause) -> AdaptedClause {
                let IfClause(block, cond) = clause;
                match cond.0 {
                    NodeKind::Literal(ref cv) => cv
                        .eval_to_bool()
                        .then_some(if block.is_empty() {
                            AdaptedClause::Never
                        } else {
                            AdaptedClause::Always
                        })
                        .unwrap_or(AdaptedClause::Never),
                    _ => AdaptedClause::Keep,
                }
            }

            match adapt_if_clause(&if_clause) {
                AdaptedClause::Always => AdaptedIf::Do(if_clause.0),
                AdaptedClause::Never => {
                    if else_if_clauses.is_empty() {
                        else_clause.map(AdaptedIf::Do).unwrap_or(AdaptedIf::Empty)
                    } else {
                        let mut iter = else_if_clauses.into_iter();
                        let if_clause = iter.next().unwrap();
                        let else_if_clauses = iter.collect();
                        adapt_if_inner(if_clause, else_if_clauses, else_clause)
                    }
                }
                AdaptedClause::Keep => {
                    let mut new_else_if = vec![];
                    let mut has_always = false;

                    for else_if in else_if_clauses {
                        match adapt_if_clause(&else_if) {
                            AdaptedClause::Never => continue,
                            AdaptedClause::Always if has_always => continue,
                            AdaptedClause::Always => {
                                new_else_if.push(else_if);
                                has_always = true;
                            }
                            _ => new_else_if.push(else_if),
                        }
                    }

                    AdaptedIf::If(If(if_clause, new_else_if.into(), else_clause))
                }
            }
        }

        let If(if_clause, else_if_clauses, else_clause) = target;
        adapt_if_inner(if_clause, else_if_clauses, else_clause)
    }
}

transformer! {
    SuperReplacer(super_name: Option<String> = None),
    fn visit_node(&mut self, expr: &mut Expr) {
        match &mut expr.0 {
            NodeKind::Call(callee, params) => {
                if let NodeKind::Access(path) = &callee.0
                && let Some((name, tys)) = self.is_super_colon_call(path)
                    && let Some(sn) = self.super_name.clone() {
                        let mut method =
                            boxed!(Path::Base((sn, callee.1)) + PathSuffix::Dot(name));
                        if let Some((tys, span)) = tys {
                            method = boxed!(*method + PathSuffix::TypeArgs(tys, span));
                        }
                        *callee = boxed!(callee.1 * NodeKind::Access(method));
                        let mut vec = vec![callee.1 * NodeKind::Access(boxed!(
                            Path::Base((cgen::SELF.to_owned(), callee.1))
                        ))];
                        vec.extend(mem::take(params));
                        *params = vec.into_boxed_slice();
                    }
            }
            NodeKind::Access(path) => {
                if self.is_super_colon_call(path).is_none()
                    && let Some(sn) = self.super_name.clone() {
                        rewrite_super_base(path, &sn);
                    }
            }
            _ => {}
        }
    }
}
impl SuperReplacer {
    fn is_super_colon_call(&self, path: &Path) -> Option<(Name, Option<(Box<[TypeDesc]>, Span)>)> {
        let Path::Chain(parent, suffix) = path else {
            return None;
        };
        if let PathSuffix::TypeArgs(tys, span) = suffix {
            return self
                .is_super_colon_call(parent)
                .map(|(name, _)| (name, Some((tys.clone(), *span))));
        }
        match suffix {
            PathSuffix::Colon(name) => match &**parent {
                Path::Base((c, _)) if c == cgen::SUPER => Some((name.clone(), None)),
                _ => None,
            },
            _ => None,
        }
    }
}

fn rewrite_super_base(path: &mut Path, sn: &str) {
    match path {
        Path::Base((name, _)) if name == cgen::SUPER => *name = sn.to_owned(),
        Path::Chain(p, _) => rewrite_super_base(p, sn),
        _ => {}
    }
}

transformer! {
    ParamDefaultDesugar(),
    fn visit_node(&mut self, stmt: &mut Stmt) {
        let func = match &mut stmt.0 {
            NodeKind::Function(func, _) => Some(func),
            NodeKind::FunctionDecl(_, _, func, _) => Some(&mut **func),
            _ => None,
        };
        let Some(func) = func else { return };
        let span = stmt.1;
        let mut guards = vec![];
        for param in func.0.iter() {
            let (name, default) = match param {
                Param::Named(name, _, Some(default)) => (name, default),
                _ => continue,
            };
            let at = boxed!(access!(boxed!(Path::Base(name.clone())), span));
            let nil = boxed!(literal!(ConstValue::Nil, span));
            let cond = binary!({ at } Equal { nil }, span);
            let target = Path::Base(name.clone());
            let assign = assign!({ target } = { *default.clone() }, span);
            let clause = IfClause(Box::new(Block([assign].into())), Box::new(cond));
            guards.push(Node(NodeKind::If(If(clause, [].into(), None)), span));
        }
        if guards.is_empty() {
            return;
        }
        let body = &mut func.4;
        let stmts = std::mem::take(&mut body.0).into_vec();
        guards.extend(stmts);
        body.0 = guards.into_boxed_slice();
    }
}

transformer! {
    ParamDestructureDesugar(seq: usize = 0),
    fn visit_node(&mut self, stmt: &mut Stmt) {
        let span = stmt.1;
        match &mut stmt.0 {
            NodeKind::Function(func, _) => self.rewrite(func, span),
            NodeKind::FunctionDecl(_, _, func, _) => self.rewrite(func, span),
            NodeKind::Object(object) => {
                for (_, _, func) in object.methods.iter_mut().chain(object.static_methods.iter_mut())
                {
                    self.rewrite(func, span);
                }
            }
            _ => {}
        }
    }
}

impl ParamDestructureDesugar {
    /// A destructured parameter keeps its slot: a synthetic name is bound to the
    /// whole value, and the pattern reads it at the head of the body, before any
    /// statement the user wrote.
    fn rewrite(&mut self, func: &mut FuncBody, span: Span) {
        let mut leading = vec![];
        for param in func.0.iter_mut() {
            if !matches!(param, Param::Destructure(..)) {
                continue;
            }
            let placeholder = Param::Named((String::new(), span), None, None);
            let Param::Destructure(pattern, ty, default) = mem::replace(param, placeholder) else {
                unreachable!()
            };
            self.seq += 1;
            let name: Name = (format!("{}{}", csugar::PARAM, self.seq), span);
            let value = Node(NodeKind::Access(Box::new(Path::Base(name.clone()))), span);
            leading.push(Node(
                NodeKind::Destructing(pattern, Box::new(value), false),
                span,
            ));
            // The pattern itself is the parameter's shape: a missing annotation
            // reads as `any`, exactly as a directly written destructured
            // parameter did before it was lowered. Spelling that out keeps the
            // synthetic name from being reported as an implicit-any parameter.
            let ty = ty.or(Some(TypeDesc::Pure(Type::Any)));
            *param = Param::Named(name, ty, default);
        }
        if leading.is_empty() {
            return;
        }
        let body = mem::take(&mut func.4.0).into_vec();
        func.4.0 = leading.into_iter().chain(body).collect::<Vec<_>>().into();
    }
}

transformer! {
    DesugarTransformer(objects: Vec<ObjectDef> = vec![], enums: Vec<EnumDef> = vec![], seq: usize = 0),
    fn visit_block(&mut self, block: &mut Block) {
        let stmts = std::mem::take(&mut block.0);
        let mut res = vec![];
        for mut b in stmts {
            if let NodeKind::Destructing(destruct, expr, global) = &b.0 {
                let (destruct, expr, global, span) = (destruct.clone(), (**expr).clone(), *global, b.1);
                for mut stmt in self.desugar_destruct(destruct, expr, global, span) {
                    stmt.visit_mut(self);
                    res.push(stmt);
                }
                continue;
            }
            if let NodeKind::Match(_) = &b.0 {
                adapting!(Node(NodeKind::Match(m), span) in &mut b);
                match self.desugar_match(m, false) {
                    AdaptedIf::InsertStmts(mut a, mut b) => {
                        a.1 = span;
                        b.1 = span;
                        a.visit_mut(self);
                        b.visit_mut(self);
                        res.push(*a);
                        res.push(*b);
                    },
                    AdaptedIf::Do(blk) => res.push(Node(NodeKind::Do(blk, false, None), span)),
                    AdaptedIf::If(if_) => {
                        let mut node = Node(NodeKind::If(if_), span);
                        node.visit_mut(self);
                        res.push(node);
                    }
                    AdaptedIf::Empty => (),
                }
            } else {
                b.visit_mut(self);
                res.push(b);
            }
        }
        block.0 = res.into();
    },
    fn visit_node(&mut self, stmt: &mut Stmt) {
        if !stmt.0.is_sugar() {
            return
        }
        match &stmt.0 {
            NodeKind::Object(_) => {
                adapting!(Node(NodeKind::Object(od), span) in stmt);
                self.objects.push((*od).clone());
                let new_ek = if has_attr(&od.attrs, catt::DECLARE) {
                    NodeKind::Empty
                } else {
                    self.desugar_object(*od, span)
                };
                adapting!(stmt <- Node(new_ek, span));
            },
            NodeKind::Enum(_) => {
                adapting!(Node(NodeKind::Enum(ed), span) in stmt);
                self.enums.push((*ed).clone());
                let new_ek = self.desugar_enum(*ed, span);
                adapting!(stmt <- Node(new_ek, span));
            },
            NodeKind::Destructing(..) => {},
            NodeKind::BangDo(_) => {
                adapting!(Node(NodeKind::BangDo(bd), span) in stmt);
                let new_ek = self.desugar_bang_do(bd, span);
                adapting!(stmt <- Node(new_ek, span));
            },
            NodeKind::Linq(_) => {
                adapting!(Node(NodeKind::Linq(linq), span) in stmt);
                let new_ek = self.desugar_linq(linq, span);
                adapting!(stmt <- Node(new_ek, span));
            },
            NodeKind::Match(_) => {
                adapting!(Node(NodeKind::Match(m), span) in stmt);
                let r#if = self.desugar_match(m, true);
                adapting!(stmt <- Node(match r#if {
                    AdaptedIf::Do(b) => NodeKind::Do(b, false, None),
                    AdaptedIf::Empty => NodeKind::Empty,
                    AdaptedIf::If(r#if) => NodeKind::If(r#if),
                    _ => unimplemented!(),
                }, span));
            },
            // A statement `match` is `visit_block`'s to read, and statement-only
            // sugar the desugarer does not read is left alone, as it always was;
            // the guard below is for a sugar form with no case.
            NodeKind::Export(_) | NodeKind::BangCollected(_) => (),
            ek if ek.is_sugar() => unimplemented!(),
            _ => ()
        }
    }
}

fn type_name_eq(target: Expr, name: &str) -> NodeKind {
    let span = target.1;
    NodeKind::Binary(
        boxed!(
            span * NodeKind::Call(
                boxed!(access!(
                    boxed!(Path::Base((ctype::TYPEOF.to_owned(), span))),
                    span
                )),
                [target].into(),
            )
        ),
        boxed!(literal!(ConstValue::String(name.as_bytes().into()), span)),
        BinOp::Equal,
    )
}

// Convert type to `typeof() == ...`
pub(crate) fn type_to_checker(ty: Type, target: Expr) -> NodeKind {
    let span = target.1;
    // A bare `nil` is its own test; there is no non-nil core to read.
    if matches!(ty.kind, TypeKind::Nil) {
        return type_name_eq(target, ctype::NIL);
    }
    // `T?` adds nil to the values the test accepts. The modifier is read here
    // rather than in the kind match so a nilable union, and a union with a
    // nilable member, both end up as one `... or typeof(x) == "nil"` test.
    let nilable = ty.is_nilable();
    let (core, _) = ty.strip_nilability();
    let test = type_to_checker_kind(core, target.clone());
    if nilable {
        let nil_test = type_name_eq(target, ctype::NIL);
        ((span * test) | (span * nil_test)).0
    } else {
        test
    }
}

fn type_to_checker_kind(ty: Type, target: Expr) -> NodeKind {
    let span = target.1;
    match &(ty).kind {
        // a label or a promise is not in the value, so the runtime name is the
        // one the value underneath carries
        TypeKind::Array(_) => type_name_eq(target, ctype::ARR),
        TypeKind::Never => NodeKind::Literal(ConstValue::Bool(false)),
        TypeKind::Any => NodeKind::Literal(ConstValue::Bool(true)),
        TypeKind::Unknown => NodeKind::Literal(ConstValue::Bool(true)),
        TypeKind::Union(u) => {
            let mut iter = u.clone().into_vec().into_iter();
            let Some(mut acc) = iter.next().map(|t| type_to_checker(t, target.clone())) else {
                return NodeKind::Literal(ConstValue::Bool(false));
            };
            for t in iter {
                acc = ((span * acc) | (span * type_to_checker(t, target.clone()))).0;
            }
            acc
        }
        TypeKind::Nil => type_name_eq(target, ctype::NIL),
        TypeKind::Bool => type_name_eq(target, ctype::BOO),
        TypeKind::Int => type_name_eq(target, ctype::INT),
        TypeKind::Float => NodeKind::Binary(
            boxed!(span * type_name_eq(target.clone(), ctype::FLO)),
            boxed!(span * type_name_eq(target, ctype::INT)),
            BinOp::Or,
        ),
        TypeKind::String => type_name_eq(target, ctype::STR),
        TypeKind::Coroutine => type_name_eq(target, ctype::COR),
        // a userdata answers with the name its payload carries
        TypeKind::UserData { name, .. } => type_name_eq(target, name.as_ref()),
        TypeKind::Table(..) | TypeKind::Object { .. } | TypeKind::Enum { .. } => {
            type_name_eq(target, ctype::TAB)
        }
        TypeKind::Function(_) => type_name_eq(target, ctype::FUN),
        // a record is stored as a table and a fixed tuple as an array: the
        // shape is all the runtime can answer, fields and elements are not
        // carried in the value's kind
        TypeKind::Record(..) => type_name_eq(target, ctype::TAB),
        TypeKind::Tuple(_, _) => type_name_eq(target, ctype::ARR),
        // 以下类型均不支持具体值比较
        TypeKind::Param(_) | TypeKind::Var(_) | TypeKind::Recursive(_) | TypeKind::Ext(_) => {
            NodeKind::Literal(ConstValue::Bool(true))
        }
        TypeKind::Literal(lv) => NodeKind::Binary(
            //字面量类型则相当于与常量比较
            boxed!(target.clone()),
            boxed!(span * NodeKind::Literal(lv.clone())),
            BinOp::Equal,
        ),
    }
}

fn path_base_name(path: &Path) -> Option<&str> {
    match path {
        Path::Base((n, _)) => Some(n.as_str()),
        Path::Chain(b, _) => path_base_name(b),
        _ => None,
    }
}

impl DesugarTransformer {
    pub fn objects(&self) -> &[ObjectDef] {
        &self.objects
    }

    pub fn enums(&self) -> &[EnumDef] {
        &self.enums
    }

    fn desugar_destruct(
        &mut self,
        destruct: Destructuring,
        expr: Expr,
        global: bool,
        span: Span,
    ) -> Vec<Stmt> {
        let value_span = expr.1;
        let who_name: Name = (csugar::DESTRUCT_TABLE.to_owned(), value_span);
        let who_base = Path::Base(who_name.clone());

        if let Destructuring::Variant(path, ..) = &destruct {
            let want = self.path_last_name(path);
            let got = match &expr.0 {
                NodeKind::Call(callee, _) => match &callee.0 {
                    NodeKind::Access(p) => self.path_last_name(p),
                    _ => None,
                },
                _ => None,
            };
            if let (Some(want), Some(got)) = (want, got)
                && want != got
            {
                self.error(
                    DukaSemanticError::InvalidEnumVariant(
                        want,
                        format!("cannot destructure variant {got}"),
                    ),
                    expr.1,
                    [].into(),
                );
            }
        }
        let mut prelude: Vec<Stmt> = vec![];
        if let Destructuring::Variant(path, targs, _) = &destruct
            && !targs.is_empty()
            && let Some(en) = path_base_name(path)
        {
            let span = expr.1;
            let td = TypeDesc::Qualified(
                QualKind::Enum,
                QualName {
                    modules: [].into(),
                    name: en.to_owned().into_boxed_str(),
                },
                targs.clone(),
                span,
            );
            let check_name = (csugar::MATCHEE_CHECK.to_owned(), span);
            prelude.push(Node(
                NodeKind::Define(
                    [(((check_name, [].into(), Some(td)), span))].into(),
                    [Node(
                        NodeKind::Access(Box::new(Path::Base((csugar::MATCHEE.to_owned(), span)))),
                        span,
                    )]
                    .into(),
                    false,
                    false,
                ),
                span,
            ));
        }
        if let Destructuring::Variant(path, ..) = &destruct {
            let tag = self.variant_tag(path, expr.1);
            let got = expr.1
                * NodeKind::Access(boxed!(
                    Path::Base(who_name.clone()) + PathSuffix::Dot(name!(csugar::ENUM_TAG, expr.1))
                ));
            let want = expr.1 * NodeKind::Literal(ConstValue::String(tag.into_bytes().into()));
            let ok = expr.1 * NodeKind::Binary(boxed!(got), boxed!(want), BinOp::Equal);
            let call = Node(
                NodeKind::Call(
                    boxed!(access!(
                        boxed!(Path::Base(name!(cpar::ASSERT, expr.1))),
                        expr.1
                    )),
                    [
                        ok,
                        expr.1
                            * NodeKind::Literal(ConstValue::String(
                                "destructuring variant mismatch".as_bytes().to_vec().into(),
                            )),
                    ]
                    .into(),
                ),
                expr.1,
            );
            prelude.push(call);
        }
        let mut stmts: Vec<Stmt> = vec![Node(
            NodeKind::Define(
                [((who_name, [].into(), None), span)].into(),
                [expr].into(),
                false,
                false,
            ),
            span,
        )];
        stmts.extend(prelude);
        self.walk_destruct(who_base, destruct, &mut stmts, global, value_span);
        stmts
    }

    fn walk_destruct(
        &mut self,
        base: Path,
        destruct: Destructuring,
        stmts: &mut Vec<Stmt>,
        global: bool,
        span: Span,
    ) {
        match destruct {
            Destructuring::Name((n, s), ty) => {
                self.destruct_bind(base, (n, s), ty, None, stmts, global)
            }
            Destructuring::Variant(path, _, terms) => {
                let param_types = self.variant_param_types(&path);
                let value = base + PathSuffix::Dot((csugar::ENUM_VALUE.to_owned(), span));
                for (i, term) in terms.into_iter().enumerate() {
                    let at = value.clone()
                        + PathSuffix::Index(Box::new(
                            span * NodeKind::Literal(ConstValue::Int(i as DukaInt)),
                        ));
                    let fallback = param_types.get(i).cloned().flatten();
                    self.walk_destruct_term(at, term, stmts, global, span, fallback);
                }
            }
            Destructuring::Array(terms) => {
                for (i, term) in terms.into_iter().enumerate() {
                    let at = if matches!(term, DestructingTerm::Rest(..)) {
                        base.clone()
                    } else {
                        base.clone()
                            + PathSuffix::Index(Box::new(
                                span * NodeKind::Literal(ConstValue::Int(i as DukaInt)),
                            ))
                    };
                    self.walk_destruct_term(at, term, stmts, global, span, None);
                }
            }
            Destructuring::Table(terms) => {
                for DestructingTableTerm(name, term) in terms {
                    let at = base.clone() + PathSuffix::Dot(name);
                    self.walk_destruct_term(at, term, stmts, global, span, None);
                }
            }
        }
    }

    fn walk_destruct_term(
        &mut self,
        base: Path,
        term: DestructingTerm,
        stmts: &mut Vec<Stmt>,
        global: bool,
        span: Span,
        fallback: Option<TypeDesc>,
    ) {
        match term {
            DestructingTerm::Bind((n, s), ty, dv) => {
                self.destruct_bind(base, (n, s), ty.or(fallback), dv, stmts, global)
            }
            DestructingTerm::Ignored(..) => {}
            DestructingTerm::Rest(name, s) => {
                if let Some((n, _)) = name {
                    self.destruct_bind(base, (n, s), fallback, None, stmts, global);
                }
            }
            DestructingTerm::Term(inner) => self.walk_destruct(base, inner, stmts, global, span),
            DestructingTerm::Group(inner, ty, dv) => {
                if ty.is_some() || dv.is_some() || fallback.is_some() {
                    self.seq += 1;
                    let temp: Name = (format!("{}{}", csugar::DESTRUCT, self.seq), span);
                    let value = self.destruct_value(base, dv, span);
                    stmts.push(self.destruct_define(
                        temp.clone(),
                        ty.or(fallback),
                        value,
                        false,
                        span,
                    ));
                    self.walk_destruct(Path::Base(temp), *inner, stmts, global, span);
                } else {
                    self.walk_destruct(base, *inner, stmts, global, span);
                }
            }
        }
    }

    fn destruct_bind(
        &mut self,
        base: Path,
        name: Name,
        ty: Option<TypeDesc>,
        dv: Option<Box<Expr>>,
        stmts: &mut Vec<Stmt>,
        global: bool,
    ) {
        let (n, s) = name;
        if n == cpar::DISCARD {
            return;
        }
        let value = self.destruct_value(base, dv, s);
        stmts.push(self.destruct_define((n, s), ty, value, global, s));
    }

    fn destruct_value(&self, base: Path, dv: Option<Box<Expr>>, span: Span) -> Expr {
        let access = Node(NodeKind::Access(Box::new(base)), span);
        match dv {
            Some(dv) => Node(NodeKind::Binary(Box::new(access), dv, BinOp::NilOr), span),
            None => access,
        }
    }

    fn destruct_define(
        &self,
        name: Name,
        ty: Option<TypeDesc>,
        value: Expr,
        global: bool,
        span: Span,
    ) -> Stmt {
        Node(
            NodeKind::Define(
                [(((name.0, name.1), [].into(), ty), name.1)].into(),
                [value].into(),
                global,
                false,
            ),
            span,
        )
    }

    fn desugar_bang_do(&mut self, node: BangDoNode, _span: Span) -> NodeKind {
        let context = node.context;
        let mut body = node.body;

        struct BangDoVisitor(Expr, Arc<SourceInfo>, Vec<DukaSpannedError>);
        impl BangDoVisitor {
            fn error(&mut self, kind: impl Into<DukaErrorKind>, span: Span) {
                self.2.push(DukaSpannedError {
                    level: Default::default(),
                    kind: kind.into(),
                    span,
                    source_info: self.1.clone(),
                    related: [].into(),
                });
            }
            fn call(&self, name: &str, params: Box<[Expr]>, span: Span) -> Expr {
                // the context methods are methods of the context value, so they
                // are called with `:` — that passes the receiver the wrappers
                // read before their own parameters
                span * NodeKind::Call(
                    boxed!(
                        span * NodeKind::Access(boxed!(
                            Path::Expr(boxed!(self.0.clone()))
                                + PathSuffix::Colon((name.to_owned(), span))
                        ))
                    ),
                    params,
                )
            }
        }
        impl VisitorMut for BangDoVisitor {
            fn visit_stmt(&mut self, _stmt: &mut Stmt) {}
            fn visit_block(&mut self, block: &mut Block)
            where
                Self: Sized,
            {
                let mut tails = vec![];
                let mut stmts = std::mem::take(&mut block.0).into_vec();
                let mut ret_span = Span::EMPTY;
                // the block's own `return` is what it hands back, not one of the
                // statements the loop below rewrites
                let own_return = matches!(stmts.last(), Some(Node(NodeKind::Return(..), _)))
                    .then(|| stmts.pop())
                    .flatten();
                let mut rets =
                    if let Some(Node(NodeKind::Return(mut exprs, banged), span)) = own_return {
                        ret_span = span;
                        exprs.visit_mut(self);
                        if banged {
                            exprs
                        } else {
                            [self.call(csugar::BANG_DO_RETURN, exprs.clone(), span)].into()
                        }
                    } else {
                        [self.call(csugar::BANG_DO_ZERO, [].into(), Span::EMPTY)].into()
                    };
                for stmt in stmts.into_iter().rev() {
                    match stmt {
                        Node(kind, span) if kind.is_banged() => match kind {
                            NodeKind::While(mut expr, mut body, ..) => {
                                expr.visit_mut(self);
                                body.visit_mut(self);

                                let whil = self.call(
                                    csugar::BANG_DO_WHILE,
                                    [
                                        span * NodeKind::Function(
                                            FuncBody(
                                                [].into(),
                                                [].into(),
                                                None,
                                                [].into(),
                                                boxed!(Block(
                                                    [span
                                                        * NodeKind::Return([*expr].into(), false)]
                                                    .into()
                                                )),
                                            ),
                                            [].into(),
                                        ),
                                        span * NodeKind::Function(
                                            FuncBody([].into(), [].into(), None, [].into(), body),
                                            [].into(),
                                        ),
                                    ]
                                    .into(),
                                    span,
                                );

                                rets = [self.call(
                                    csugar::BANG_DO_COMBINE,
                                    [
                                        // __combine 收两个 thunk: a 先跑, [true] 才跑 b
                                        span * NodeKind::Function(
                                            FuncBody(
                                                [].into(),
                                                [].into(),
                                                None,
                                                [].into(),
                                                boxed!(Block(
                                                    [span * NodeKind::Return([whil].into(), false)]
                                                        .into()
                                                )),
                                            ),
                                            [].into(),
                                        ),
                                        ret_span
                                            * NodeKind::Function(
                                                FuncBody(
                                                    [].into(),
                                                    [].into(),
                                                    None,
                                                    [].into(),
                                                    boxed!(Block(
                                                        std::mem::take(&mut tails)
                                                            .into_iter()
                                                            .rev()
                                                            .chain([Node(
                                                                // ????? why clippy error
                                                                NodeKind::Return(rets, false),
                                                                stmt.1
                                                            )])
                                                            .collect()
                                                    )),
                                                ),
                                                [].into(),
                                            ),
                                    ]
                                    .into(),
                                    span,
                                )]
                                .into()
                            }
                            NodeKind::ForGeneric(paths, mut exprs, mut body, ..) => {
                                exprs.visit_mut(self);
                                body.visit_mut(self);

                                let names = paths
                                    .into_iter()
                                    .filter_map(|i| match i {
                                        Path::Base(name) => Some(name),
                                        _ => {
                                            self.error(
                                                DukaSemanticError::Unsupported(
                                                    "for! supports simple names only".to_owned(),
                                                ),
                                                i.get_span(),
                                            );
                                            None
                                        }
                                    })
                                    .collect::<Vec<_>>();

                                let forin = self.call(
                                    csugar::BANG_DO_FORIN,
                                    [
                                        span * NodeKind::Function(
                                            FuncBody(
                                                [].into(),
                                                [].into(),
                                                None,
                                                [].into(),
                                                boxed!(Block(
                                                    [span * NodeKind::Return(exprs, false)].into()
                                                )),
                                            ),
                                            [].into(),
                                        ),
                                        span * NodeKind::Function(
                                            FuncBody(
                                                names
                                                    .into_iter()
                                                    .map(|name| Param::Named(name, None, None))
                                                    .collect(),
                                                [].into(),
                                                None,
                                                [].into(),
                                                body,
                                            ),
                                            [].into(),
                                        ),
                                    ]
                                    .into(),
                                    span,
                                );

                                rets = [self.call(
                                    csugar::BANG_DO_COMBINE,
                                    [
                                        // __combine 收两个 thunk: a 先跑, [true] 才跑 b
                                        span * NodeKind::Function(
                                            FuncBody(
                                                [].into(),
                                                [].into(),
                                                None,
                                                [].into(),
                                                boxed!(Block(
                                                    [span
                                                        * NodeKind::Return([forin].into(), false)]
                                                    .into()
                                                )),
                                            ),
                                            [].into(),
                                        ),
                                        ret_span
                                            * NodeKind::Function(
                                                FuncBody(
                                                    [].into(),
                                                    [].into(),
                                                    None,
                                                    [].into(),
                                                    boxed!(Block(
                                                        std::mem::take(&mut tails)
                                                            .into_iter()
                                                            .rev()
                                                            .chain([Node(
                                                                NodeKind::Return(rets, false),
                                                                stmt.1
                                                            )])
                                                            .collect()
                                                    )),
                                                ),
                                                [].into(),
                                            ),
                                    ]
                                    .into(),
                                    span,
                                )]
                                .into()
                            }
                            NodeKind::Do(mut body, ..) => {
                                body.visit_mut(self);

                                rets = [self.call(
                                    csugar::BANG_DO_BIND,
                                    [
                                        span * NodeKind::Function(
                                            FuncBody([].into(), [].into(), None, [].into(), body),
                                            [].into(),
                                        ),
                                        span * NodeKind::Function(
                                            FuncBody(
                                                [].into(),
                                                [].into(),
                                                None,
                                                [].into(),
                                                boxed!(Block(
                                                    std::mem::take(&mut tails)
                                                        .into_iter()
                                                        .rev()
                                                        .chain([
                                                            stmt.1 * NodeKind::Return(rets, false)
                                                        ])
                                                        .collect()
                                                )),
                                            ),
                                            [].into(),
                                        ),
                                    ]
                                    .into(),
                                    span,
                                )]
                                .into();
                            }
                            NodeKind::Define(names, mut exprs, ..) => {
                                if exprs.len() != 1 {
                                    self.error(
                                        DukaSemanticError::Unsupported(
                                            "local! can only define variables with one expression"
                                                .to_owned(),
                                        ),
                                        span,
                                    );
                                }

                                exprs.visit_mut(self);

                                rets = [self.call(
                                    csugar::BANG_DO_BIND,
                                    [
                                        span * NodeKind::Function(
                                            FuncBody(
                                                [].into(),
                                                [].into(),
                                                None,
                                                [].into(),
                                                boxed!(Block(
                                                    [span * NodeKind::Return(exprs, false)].into()
                                                )),
                                            ),
                                            [].into(),
                                        ),
                                        span * NodeKind::Function(
                                            FuncBody(
                                                names
                                                    .into_iter()
                                                    .map(|v| Param::Named(v.0.0, None, None))
                                                    .collect(),
                                                [].into(),
                                                None,
                                                [].into(),
                                                boxed!(Block(
                                                    std::mem::take(&mut tails)
                                                        .into_iter()
                                                        .rev()
                                                        .chain([
                                                            stmt.1 * NodeKind::Return(rets, false)
                                                        ])
                                                        .collect()
                                                )),
                                            ),
                                            [].into(),
                                        ),
                                    ]
                                    .into(),
                                    span,
                                )]
                                .into();
                            }
                            // `return!` answers with its own values, no context
                            // method: what stands after it can never run
                            NodeKind::Return(mut exprs, _) => {
                                exprs.visit_mut(self);
                                tails.clear();
                                rets = exprs;
                            }
                            _ => unimplemented!(),
                        },
                        // Along with return
                        mut stmt => {
                            stmt.visit_mut(self);
                            tails.push(stmt)
                        }
                    }
                }

                block.0 = tails
                    .into_iter()
                    .chain([ret_span * NodeKind::Return(rets, false)])
                    .collect::<Vec<_>>()
                    .into();
            }
        }

        let mut visitor = BangDoVisitor(*context, self.source_info.clone(), vec![]);
        body.visit_mut(&mut visitor);
        self.errors.extend(visitor.2);

        // Every block the visitor walked keeps its combined tail as a `return`,
        // because all but one of them ends up a closure body. This one is the
        // `do`-expression itself, so its tail leaves the block and *is* the
        // block's value.
        let mut stmts = std::mem::take(&mut body.0).into_vec();
        if let Some(Node(NodeKind::Return(values, _), span)) = stmts.pop() {
            stmts.push(Node(NodeKind::Break(None, values, false), span));
        }
        body.0 = stmts.into();

        NodeKind::Do(body, false, None)
    }

    fn desugar_linq(&self, linq: Linq, span: Span) -> NodeKind {
        let Linq(clauses, select) = linq;

        let target_name = attrname!(csugar::LINQ_TABLE, span);
        let target_def = span
            * define!(local { target_name.clone() } = { Node(NodeKind::Table([].into()), span) });
        let index_name = attrname!(csugar::LINQ_INDEX, span);
        let index_def =
            span * define!(local { index_name.clone() } = { literal!(ConstValue::Int(1), span) });

        let mut iter = clauses.into_iter().rev();

        let inner = iter
            .next() // this won't happen, im sure if parser is working correctly
            .expect("NO, it must contain at lease one clause!");
        let init = span
            * make_stmt(
                inner,
                Block(
                    [
                        assign!(
                            {
                                Path::Base(target_name.0.0.clone())
                                    + PathSuffix::Index(boxed!(access!(
                                        boxed!(Path::Base(index_name.0.0.clone())),
                                        span
                                    )))
                            } = { *select },
                            span
                        ),
                        assign!(
                            { Path::Base(index_name.0.0.clone()) } = {
                                access!(boxed!(Path::Base(index_name.0.0)), span)
                                    + literal!(ConstValue::Int(1), span)
                            },
                            span
                        ),
                    ]
                    .into(),
                ),
                span,
            );

        let body = iter.fold(init, |acc, clause| {
            span * make_stmt(clause, Block([acc].into()), span)
        });

        fn make_stmt(clause: LinqClause, block: Block, span: Span) -> NodeKind {
            match clause {
                LinqClause::From(name, src) => {
                    // `from x in arr` -> `for _, x in ipairs(arr) do ... end`
                    let discard = Path::Base(name!(cpar::DISCARD, span));
                    let pairs_call = span
                        * NodeKind::Call(
                            boxed!(access!(boxed!(Path::Base(name!("ipairs", span))), span)),
                            [*src].into(),
                        );
                    NodeKind::ForGeneric(
                        [discard, Path::Base(name)].into(),
                        [pairs_call].into(),
                        Box::new(block),
                        false,
                        None,
                    )
                }
                LinqClause::Where(cond) => {
                    NodeKind::If(If(IfClause(Box::new(block), cond), Box::new([]), None))
                }
            }
        }

        NodeKind::Do(
            Box::new(Block(
                [
                    target_def,
                    index_def,
                    body,
                    break_!(
                        [access!(Box::new(Path::Base(target_name.0.0)), span)].into(),
                        span
                    ),
                ]
                .into(),
            )),
            false,
            None,
        )
    }

    fn enum_ty_desc(&self, name: &Name, type_params: &[TypeParam]) -> TypeDesc {
        let name_str = name.0.clone().into_boxed_str();
        if type_params.is_empty() {
            TypeDesc::Named(name_str, name.1)
        } else {
            let args = type_params
                .iter()
                .map(|TypeParam((n, sp), ..)| TypeDesc::Named(n.clone().into_boxed_str(), *sp))
                .collect();
            TypeDesc::Generic(name_str, args, name.1)
        }
    }

    fn as_enum(&self, name: &Name, type_params: &[TypeParam], value: Expr, span: Span) -> Expr {
        let path = Path::Base(name!(cpar::AS, span))
            + PathSuffix::TypeArgs([self.enum_ty_desc(name, type_params)].into(), span);
        Node(
            NodeKind::Call(
                boxed!(Node(NodeKind::Access(boxed!(path)), span)),
                [value].into(),
            ),
            span,
        )
    }

    fn enum_payload(&self, tag: &Name, prefix: &str, value: Option<Expr>, span: Span) -> Expr {
        let qualified = if prefix.is_empty() {
            tag.0.to_string()
        } else {
            format!("{prefix}::{}", tag.0)
        };
        let mut fields = vec![Field::NameValue(
            name!(csugar::ENUM_TAG, span),
            span * NodeKind::Literal(ConstValue::String(qualified.into_bytes().into())),
            None,
        )];
        if let Some(value) = value {
            fields.push(Field::NameValue(
                name!(csugar::ENUM_VALUE, span),
                value,
                None,
            ));
        }
        span * NodeKind::Table(fields.into())
    }

    fn desugar_enum(&mut self, r#enum: EnumDef, span: Span) -> NodeKind {
        let EnumDef {
            global,
            name,
            type_params,
            repr,
            params,
            variants,
            attrs,
        } = r#enum;
        let object_like = !params.is_empty();

        let mut seen: HashMap<Box<str>, Span> = HashMap::new();
        for variant in variants.iter() {
            let (vname, vspan) = match variant {
                EnumVariant::Field(n, _)
                | EnumVariant::Function(n, _, _)
                | EnumVariant::Value(n, _) => (n, n.1),
            };
            if let Some(first) = seen.insert(vname.0.clone().into_boxed_str(), vspan) {
                self.error(
                    DukaSemanticError::DuplicatedItem(
                        "variant".into(),
                        vname.0.clone().into_boxed_str(),
                    ),
                    vspan,
                    [("already declared here".into(), first)],
                );
            }
        }

        let flags_attr = get_attr(&attrs, catt::FLAGS);
        let module_id = match &self.source_info.name {
            SourceName::File(_, path) => path.to_string_lossy().replace('\\', "/"),
            SourceName::Virtual(name) => name.to_string(),
            SourceName::Unnamed => String::new(),
        };
        let tag_prefix = if module_id.is_empty() {
            name.0.to_string()
        } else {
            format!("{module_id}::{}", name.0)
        };

        let table = attrname!(csugar::ENUM_TABLE, span);
        let table_path = table.0.0.clone();
        let mut stmts: Vec<Stmt> =
            vec![span * define!(local {table.clone()} = { span * NodeKind::Table([].into()) })];

        for (idx, variant) in variants.into_vec().into_iter().enumerate() {
            match variant {
                EnumVariant::Field(vname, value) => {
                    if object_like {
                        self.error(
                            DukaSemanticError::InvalidEnumVariant(
                                vname.0.into_boxed_str(),
                                "an enum with fields needs a value for every variant".to_owned(),
                            ),
                            vname.1,
                            [].into(),
                        );
                        continue;
                    }
                    if let Some(repr) = &repr {
                        if let Some(AttrData(related, _)) = flags_attr
                            && value.is_some()
                        {
                            self.error(
                                DukaSemanticError::InvalidEnumVariant(
                                    vname.0.into_boxed_str(),
                                    format!(
                                        "attribute @{} can only accept variants without predefined values",
                                        catt::FLAGS
                                    ),
                                ),
                                vname.1,
                                [("For this attribute".to_owned().into_boxed_str(), related)],
                            );
                            continue;
                        }

                        let value = if let Some(v) = value {
                            *v
                        } else {
                            let n = if flags_attr.is_some() {
                                1 << (idx as DukaInt)
                            } else if matches!(&repr, TypeDesc::Pure(t) if t.is_numeric()) {
                                idx as DukaInt
                            } else {
                                self.error(
                                    DukaSemanticError::InvalidEnumVariant(
                                        vname.0.clone().into_boxed_str(),
                                        format!(
                                            "Enum with repr {repr} must have explicit value given"
                                        ),
                                    ),
                                    span,
                                    [("In this enum".into(), span)],
                                );

                                0
                            };
                            span * NodeKind::Literal(ConstValue::Int(n))
                        };

                        let cast = self.as_enum(&name, &type_params, value, span);
                        stmts.push(assign!(
                            { Path::Base(table_path.clone()) + PathSuffix::Dot(vname) } = { cast },
                            span
                        ));
                        continue;
                    }

                    let payload = self.enum_payload(&vname, &tag_prefix, value.map(|v| *v), span);
                    let cast = self.as_enum(&name, &type_params, payload, span);

                    let local_name: AttrTypedName = attrname!(format!("_ev{idx}"), span);
                    let local_path = local_name.0.0.clone();
                    let call_body = FuncBody(
                        [Param::Named(
                            name!("self", span),
                            Some(TypeDesc::Pure(Type::Any)),
                            None,
                        )]
                        .into(),
                        [].into(),
                        None,
                        [].into(),
                        Box::new(Block(
                            [return_!(
                                [access!(boxed!(Path::Base(name!("self", span))), span)].into(),
                                span
                            )]
                            .into(),
                        )),
                    );
                    let meta = span
                        * NodeKind::Table(
                            [Field::NameValue(
                                name!(MetaMethod::Call.name(), span),
                                span * NodeKind::Function(call_body, [].into()),
                                None,
                            )]
                            .into(),
                        );
                    stmts.push(span * define!(local {local_name.clone()} = {cast}));
                    stmts.push(Node(
                        NodeKind::Call(
                            boxed!(access!(
                                boxed!(Path::Base(name!(cpar::SET_METATABLE, span))),
                                span
                            )),
                            [access!(boxed!(Path::Base(local_path.clone())), span), meta].into(),
                        ),
                        span,
                    ));
                    stmts.push(assign!(
                        { Path::Base(table_path.clone()) + PathSuffix::Dot(vname) } =
                            { access!(boxed!(Path::Base(local_path)), span) },
                        span
                    ));
                }
                EnumVariant::Value(vname, args) => {
                    if !object_like {
                        self.error(
                            DukaSemanticError::InvalidEnumVariant(
                                vname.0.into_boxed_str(),
                                "a value needs an enum declared with fields".to_owned(),
                            ),
                            vname.1,
                            [].into(),
                        );
                        continue;
                    }
                    let mut args = args.into_vec();
                    if args.len() == 1
                        && let NodeKind::Array(items) = &args[0].0
                    {
                        args = items.to_vec();
                    }
                    let value = if args.len() == 1 && matches!(args[0].0, NodeKind::Table(_)) {
                        args.into_iter().next().unwrap()
                    } else {
                        let fields = params
                            .iter()
                            .zip(args.into_iter())
                            .filter_map(|(p, v)| {
                                p.name()
                                    .map(|n| Field::NameValue(name!(n.0.clone(), n.1), v, None))
                            })
                            .collect::<Vec<_>>();
                        span * NodeKind::Table(fields.into())
                    };
                    let cast = self.as_enum(&name, &type_params, value, span);
                    stmts.push(assign!(
                        { Path::Base(table_path.clone()) + PathSuffix::Dot(vname) } = { cast },
                        span
                    ));
                }
                EnumVariant::Function(vname, params, named) => {
                    if repr.is_some() {
                        self.error(
                            DukaSemanticError::InvalidEnumVariant(
                                vname.0.into_boxed_str(),
                                format!("a constant enum cannot have a variant with a payload"),
                            ),
                            vname.1,
                            [(
                                "For this enum's representation".to_owned().into_boxed_str(),
                                vname.1,
                            )],
                        );
                        continue;
                    }
                    if let Some(AttrData(related, _)) = flags_attr {
                        self.error(
                            DukaSemanticError::InvalidEnumVariant(
                                vname.0.into_boxed_str(),
                                format!(
                                    "attribute @{} can only be applied on simple enum with variants like `A, B, C` without values",
                                    catt::FLAGS
                                ),
                            ),
                            span,
                            [("For this attribute".to_owned().into_boxed_str(), related)],
                        );
                        continue;
                    }

                    let params = params.into_vec();
                    let (fn_params, value) = if named {
                        let fields = params
                            .iter()
                            .filter_map(|p| match p {
                                Param::Named(n, ty, _) => Some(TypeField::new(
                                    n.0.clone().into_boxed_str(),
                                    n.1,
                                    ty.clone().unwrap_or(TypeDesc::Pure(Type::Any)),
                                )),
                                _ => None,
                            })
                            .collect::<Vec<_>>();
                        let ty = TypeDesc::TypeTable(fields.into());
                        let arg: Name = name!(csugar::ENUM_VALUE, span);
                        (
                            vec![Param::Named(arg.clone(), Some(ty), None)],
                            Some(access!(boxed!(Path::Base(arg)), span)),
                        )
                    } else {
                        let items = params
                            .iter()
                            .filter_map(|p| p.name().cloned())
                            .map(|n| access!(boxed!(Path::Base(n)), span))
                            .collect::<Vec<_>>();
                        let arr = if items.is_empty() {
                            span * NodeKind::Table([].into())
                        } else {
                            span * NodeKind::Array(items.into())
                        };
                        (params, Some(arr))
                    };
                    let payload = self.enum_payload(&vname, &tag_prefix, value, span);
                    let cast = self.as_enum(&name, &type_params, payload, span);
                    let ret = ReturnAnnotation {
                        tys: [self.enum_ty_desc(&name, &type_params)].into(),
                        var_arg: false,
                        var_arg_bind: None,
                        span,
                        ensure: None,
                        concept: false,
                    };
                    let body = FuncBody(
                        fn_params.into(),
                        type_params.clone(),
                        Some(ret),
                        [].into(),
                        Box::new(Block([return_!([cast].into(), span)].into())),
                    );
                    stmts.push(Node(
                        NodeKind::FunctionDecl(
                            Path::Base(table_path.clone()) + PathSuffix::Dot(vname),
                            [].into(),
                            Box::new(body),
                            false,
                        ),
                        span,
                    ));
                }
            }
        }

        if flags_attr.is_some() {
            let self_name: Name = name!("self", span);
            let flag_name: Name = name!("flag", span);
            let self_ref = access!(boxed!(Path::Base(name!(self_name.0.clone(), span))), span);
            let flag_ref = access!(boxed!(Path::Base(name!(flag_name.0.clone(), span))), span);
            let both = Node(
                NodeKind::Binary(boxed!(self_ref), boxed!(flag_ref.clone()), BinOp::BitAnd),
                span,
            );
            let holds = Node(
                NodeKind::Binary(boxed!(both), boxed!(flag_ref), BinOp::Equal),
                span,
            );
            let body = FuncBody(
                [
                    Param::Named(self_name, None, None),
                    Param::Named(flag_name, None, None),
                ]
                .into(),
                [].into(),
                None,
                [].into(),
                Box::new(Block([return_!([holds].into(), span)].into())),
            );
            stmts.push(Node(
                NodeKind::FunctionDecl(
                    Path::Base(table_path.clone()) + PathSuffix::Dot(name!("has", span)),
                    [].into(),
                    Box::new(body),
                    false,
                ),
                span,
            ));
        }

        let block = Block(
            stmts
                .into_iter()
                .chain(std::iter::once(Node(
                    NodeKind::Break(
                        None,
                        [access!(boxed!(Path::Base(table_path)), span)].into(),
                        false,
                    ),
                    span,
                )))
                .collect::<Vec<_>>()
                .into_boxed_slice(),
        );
        NodeKind::Define(
            [attrname!(name.0, name.1)].into(),
            [span * NodeKind::Do(Box::new(block), false, None)].into(),
            global,
            false,
        )
    }

    fn desugar_object(&self, object: ObjectDef, span: Span) -> NodeKind {
        let ObjectDef {
            global,
            name,
            attrs,
            base,
            base_args,
            properties,
            type_params,
            static_methods,
            methods,
            ..
        } = object;

        // function init(...)不带冒号也是实例构造器,
        // `__` 开头的 metamethod 同样作用于实例(self 注入)
        // parser 把无冒号函数归为 static,这里把它们转成实例方法
        let mut static_methods = static_methods.into_vec();
        let mut methods = methods.into_vec();
        {
            let mut i = 0;
            while i < static_methods.len() {
                let name = &static_methods[i].0.0;
                if name == csugar::INIT_FUNC || is_metamethod_name(name) {
                    let func = static_methods.remove(i);
                    methods.push(func);
                } else {
                    i += 1;
                }
            }
        }

        let data_attr = get_attr(&attrs, catt::DATA);
        let is_data_object = data_attr.is_some();
        let is_data_object_frozen =
            data_attr.is_some_and(|i| i.1.iter().any(|v| v.0.0 == "frozen" && v.1.eval_to_bool()));
        let base_super = base.as_ref().map(|(n, _)| n.clone());

        /*
          @data(frozen = false)
          Data Object:
            - 自动init, 自动new
            - 自动 __eq, 自动__tostring

          类表构造块:
           global A = do
               local _obj = {}
               _obj.__index = _obj                       -- 实例方法委托
               set_metatable(_obj, {__index = Base})      -- 若继承:类级方法链

               _obj.property = expr                      -- 类级默认属性

               function _obj:init(...) ... end           -- 构造器(用户 function :init 或默认空)
               function _obj.static() ... end            -- 静态方法
               function _obj:method() ... end            -- 实例方法(self 注入)
               function _obj.new(...)                    -- 自动生成工厂
                   local self = set_metatable({}, _obj)
                   self:init(...)                        -- 沿 __index 链自动串联祖先构造
                   return self
               end
               return _obj
           end
        */
        let obj_name = attrname!(csugar::OBJECT_TABLE, span);
        let has_base = base.is_some();

        let mut stmts: Vec<Stmt> = vec![
            span * define!(local { obj_name.clone() } = {
                Node(NodeKind::Table([].into()), span)
            }),
            assign!(
                {
                    Path::Base(obj_name.0.0.clone())
                        + PathSuffix::Dot(name!(MetaMethod::Index.name(), span))
                } = { access!(boxed!(Path::Base(obj_name.0.0.clone())), span) },
                span
            ),
        ];

        if let Some((base_name, base_span)) = &base {
            let callee = access!(boxed!(Path::Base(name!(cpar::SET_METATABLE, span))), span);
            let meta = Node(
                NodeKind::Table(
                    [Field::NameValue(
                        name!(MetaMethod::Index.name(), *base_span),
                        access!(
                            boxed!(Path::Base((base_name.clone(), *base_span))),
                            *base_span
                        ),
                        None,
                    )]
                    .into(),
                ),
                *base_span,
            );
            let args = [
                access!(boxed!(Path::Base(obj_name.0.0.clone())), span),
                meta,
            ]
            .into();
            stmts.push(Node(NodeKind::Call(boxed!(callee), args), span));
        }

        // 收集属性, NameValue 有名字可作为 data 的 init 参数, KeyValue 保留 key 表达式
        let props: Vec<(
            Option<Name>,
            Option<Box<Expr>>,
            Expr,
            Option<TypeDesc>,
            bool,
        )> = properties
            .into_iter()
            .map(|prop| match prop {
                ObjectProperty::NameValue((pname, pspan), val, ty) => {
                    let has_default = val.is_some();
                    (
                        Some((pname, pspan)),
                        None,
                        val.map(|e| *e).unwrap_or(literal!(ConstValue::Nil, pspan)),
                        ty,
                        has_default,
                    )
                }
                ObjectProperty::KeyValue(key, val, ty) => {
                    let has_default = val.is_some();
                    (
                        None,
                        Some(key),
                        val.map(|e| *e).unwrap_or(literal!(ConstValue::Nil, span)),
                        ty,
                        has_default,
                    )
                }
            })
            .collect();

        for (name, key, val, _, _) in &props {
            let path = match (name, key) {
                (Some((n, ns)), _) => {
                    Path::Base(obj_name.0.0.clone()) + PathSuffix::Dot((n.clone(), *ns))
                }
                (None, Some(k)) => Path::Base(obj_name.0.0.clone()) + PathSuffix::Index(k.clone()),
                (None, None) => unreachable!(),
            };
            stmts.push(assign!({ path } = { val.clone() }, span));
        }

        let has_init = methods
            .iter()
            .any(|(func_name, _, _)| func_name.0 == csugar::INIT_FUNC);
        let has_new = static_methods
            .iter()
            .any(|(func_name, _, _)| func_name.0 == csugar::NEW_FUNC);
        let has_eq = methods
            .iter()
            .chain(static_methods.iter())
            .any(|(func_name, _, _)| func_name.0 == MetaMethod::Eq.name());
        let has_to_string = methods
            .iter()
            .chain(static_methods.iter())
            .any(|(func_name, _, _)| func_name.0 == MetaMethod::ToString.name());

        // 无:init 时生成兜底构造器; data object 则以属性名为参数逐个赋值
        if !has_init && (is_data_object || !has_base || base_args.is_some()) {
            let mut base_init: Option<Stmt> = None;
            if let (Some((base_name, base_span)), Some(args)) = (&base, &base_args) {
                let callee = boxed!(access!(
                    boxed!(
                        Path::Base((base_name.clone(), *base_span))
                            + PathSuffix::Dot(name!(csugar::INIT_FUNC, *base_span))
                    ),
                    *base_span
                ));
                let mut call_args =
                    vec![access!(boxed!(Path::Base(name!(cgen::SELF, span))), span)];
                call_args.extend(args.iter().cloned());
                base_init = Some(Node(
                    NodeKind::Call(callee, call_args.into_boxed_slice()),
                    *base_span,
                ));
            }
            let (params, mut body_stmts): (Vec<Param>, Vec<Stmt>) = if !props.is_empty() {
                let params = props
                    .iter()
                    .filter_map(|(name, _, _, ty, _)| {
                        name.clone()
                            .map(|name| Param::Named(name, ty.clone(), None))
                    })
                    .collect();
                let mut stmts = vec![];
                for (name, _, value, _, has_default) in &props {
                    let Some((n, ns)) = name.clone() else {
                        continue;
                    };
                    let param = access!(boxed!(Path::Base((n.clone(), ns))), span);
                    if *has_default {
                        let cond = binary!({ boxed!(param.clone()) } Equal { boxed!(literal!(ConstValue::Nil, span)) }, span);
                        let assign =
                            assign!({ Path::Base((n.clone(), ns)) } = { value.clone() }, span);
                        let clause = IfClause(Box::new(Block([assign].into())), Box::new(cond));
                        stmts.push(Node(NodeKind::If(If(clause, [].into(), None)), span));
                    }
                    let target =
                        Path::Base(name!(cgen::SELF, span)) + PathSuffix::Dot((n.clone(), ns));
                    stmts.push(assign!({ target } = { param }, span));
                }
                (params, stmts)
            } else {
                (vec![], vec![])
            };
            if let Some(init) = base_init {
                body_stmts.insert(0, init);
            }
            let body = FuncBody(
                params.into(),
                type_params.clone(),
                None,
                [].into(),
                Box::new(Block(body_stmts.into())),
            );
            stmts.push(Node(
                NodeKind::FunctionDecl(
                    Path::Base(obj_name.0.0.clone())
                        + PathSuffix::Colon(name!(csugar::INIT_FUNC, span)),
                    [].into(),
                    Box::new(body),
                    false,
                ),
                span,
            ));
        }

        // data object: 未定义 __eq 时自动比较所有属性
        if is_data_object && !has_eq {
            let other_name = name!("other", span);
            let mut cond: Option<Expr> = None;
            for (name, key, _, _, _) in &props {
                let member = |base: &(String, Span)| match (name, key) {
                    (Some((n, ns)), _) => {
                        Path::Base(base.clone()) + PathSuffix::Dot((n.clone(), *ns))
                    }
                    (None, Some(k)) => Path::Base(base.clone()) + PathSuffix::Index(k.clone()),
                    (None, None) => unreachable!(),
                };
                let lhs = access!(boxed!(member(&name!(cgen::SELF, span))), span);
                let rhs = access!(boxed!(member(&other_name)), span);
                let cmp = Node(
                    NodeKind::Binary(boxed!(lhs), boxed!(rhs), BinOp::Equal),
                    span,
                );
                cond = Some(match cond {
                    None => cmp,
                    Some(prev) => Node(
                        NodeKind::Binary(boxed!(prev), boxed!(cmp), BinOp::And),
                        span,
                    ),
                });
            }
            let body = FuncBody(
                [Param::Named(other_name, None, None)].into(),
                [].into(),
                None,
                [].into(),
                Box::new(Block(
                    cond.map(|c| return_!([c].into(), span))
                        .into_iter()
                        .collect(),
                )),
            );
            stmts.push(Node(
                NodeKind::FunctionDecl(
                    Path::Base(obj_name.0.0.clone())
                        + PathSuffix::Colon(name!(MetaMethod::Eq.name(), span)),
                    [].into(),
                    Box::new(body),
                    false,
                ),
                span,
            ));
        }

        // data object: 未定义 __tostring 时自动拼接所有属性
        if is_data_object && !has_to_string {
            let concat = |left: Expr, right: Expr| {
                Node(
                    NodeKind::Binary(boxed!(left), boxed!(right), BinOp::Concat),
                    span,
                )
            };
            let to_string_call = |target: Expr| {
                Node(
                    NodeKind::Call(
                        boxed!(access!(boxed!(Path::Base(name!("to_string", span))), span)),
                        [target].into(),
                    ),
                    span,
                )
            };
            let lit = |s: &str| literal!(ConstValue::String(s.as_bytes().to_vec().into()), span);

            let mut chain = lit(&format!("{}{{", name.0));
            let prop_count = props.len();
            for (idx, (name, key, _, _, _)) in props.iter().enumerate() {
                let self_path = match (name, key) {
                    (Some((n, ns)), _) => {
                        Path::Base(name!(cgen::SELF, span)) + PathSuffix::Dot((n.clone(), *ns))
                    }
                    (None, Some(k)) => {
                        Path::Base(name!(cgen::SELF, span)) + PathSuffix::Index(k.clone())
                    }
                    (None, None) => unreachable!(),
                };
                let value_part = to_string_call(access!(boxed!(self_path), span));
                let prefix = match name {
                    Some((n, _)) => lit(&format!("{n}=")),
                    None => {
                        let key_expr = key.as_deref().cloned().expect("NO");
                        concat(lit("["), concat(to_string_call(key_expr), lit("]=")))
                    }
                };
                chain = concat(chain, concat(prefix, value_part));
                if idx + 1 < prop_count {
                    chain = concat(chain, lit(", "));
                }
            }
            chain = concat(chain, lit("}"));
            let body = FuncBody(
                [].into(),
                [].into(),
                None,
                [].into(),
                Box::new(Block([return_!([chain].into(), span)].into())),
            );
            stmts.push(Node(
                NodeKind::FunctionDecl(
                    Path::Base(obj_name.0.0.clone())
                        + PathSuffix::Colon(name!(MetaMethod::ToString.name(), span)),
                    [].into(),
                    Box::new(body),
                    false,
                ),
                span,
            ));
        }

        if is_data_object_frozen {
            let body = FuncBody(
                [].into(),
                [].into(),
                None,
                [].into(),
                Box::new(Block::empty()),
            );
            stmts.push(Node(
                NodeKind::FunctionDecl(
                    Path::Base(obj_name.0.0.clone())
                        + PathSuffix::Colon(name!(MetaMethod::NewIndex.name(), span)),
                    [].into(),
                    Box::new(body),
                    false,
                ),
                span,
            ))
        }

        let init_params = methods
            .iter()
            .find(|(n, _, _)| n.0.as_str() == csugar::INIT_FUNC)
            .map(|(_, _, b)| b.0.clone());

        for (func_name, attrs, mut body) in static_methods {
            if !type_params.is_empty() {
                let mut tps = type_params.to_vec();
                tps.extend(body.1.iter().cloned());
                body.1 = tps.into();
            }
            if let Some(sn) = &base_super {
                let mut replacer = SuperReplacer::new(self.source_info.clone());
                replacer.super_name = Some(sn.clone());
                body.visit_mut(&mut replacer);
            }
            let path = Path::Base(obj_name.0.0.clone()) + PathSuffix::Dot(func_name);
            stmts.push(Node(
                NodeKind::FunctionDecl(path, attrs, Box::new(body), false),
                span,
            ));
        }

        for (func_name, attrs, mut body) in methods {
            if !type_params.is_empty() {
                let mut tps = type_params.to_vec();
                tps.extend(body.1.iter().cloned());
                body.1 = tps.into();
            }
            if let Some(sn) = &base_super {
                let mut replacer = SuperReplacer::new(self.source_info.clone());
                replacer.super_name = Some(sn.clone());
                body.visit_mut(&mut replacer);
            }
            let path = Path::Base(obj_name.0.0.clone()) + PathSuffix::Colon(func_name);
            stmts.push(Node(
                NodeKind::FunctionDecl(path, attrs, Box::new(body), false),
                span,
            ));
        }

        // 自动工厂:`function _obj.new(...) local <self> = set_metatable({}, _obj); <self>:init(...); return self end`
        //
        // The receiver is `self` under a generated name: the scope pass reads
        // this tree after it was written into, and `self` is a name it reserves.
        if !has_new {
            let self_name = attrname!(csugar::NEW_SELF, span);
            let new_ret = if type_params.is_empty() {
                None
            } else {
                let args = type_params
                    .iter()
                    .map(|TypeParam((n, sp), ..)| TypeDesc::Named(n.clone().into_boxed_str(), *sp))
                    .collect();
                Some(ReturnAnnotation {
                    tys: [TypeDesc::Generic(
                        name.0.clone().into_boxed_str(),
                        args,
                        name.1,
                    )]
                    .into(),
                    var_arg: false,
                    var_arg_bind: None,
                    span,
                    ensure: None,
                    concept: false,
                })
            };
            let new_params: Box<[Param]> = init_params
                .clone()
                .unwrap_or_else(|| vec![Param::Var(span, None)].into());
            let init_args: Vec<Expr> = if init_params.is_some() {
                new_params
                    .iter()
                    .filter_map(|p| p.name().cloned())
                    .map(|n| access!(boxed!(Path::Base(n)), span))
                    .collect()
            } else {
                vec![Node(NodeKind::VarArg, span)]
            };
            let new_body = FuncBody(
                new_params.into(),
                type_params.clone(),
                new_ret,
                [].into(),
                Box::new(Block(
                    [
                        span * define!(local { self_name.clone() } = {
                            Node(
                                NodeKind::Call(
                                    boxed!(access!(
                                        boxed!(Path::Base(name!(cpar::SET_METATABLE, span))),
                                        span
                                    )),
                                    [
                                        Node(NodeKind::Table([].into()), span),
                                        access!(boxed!(Path::Base(obj_name.0.0.clone())), span),
                                    ]
                                    .into(),
                                ),
                                span,
                            )
                        }),
                        span * NodeKind::Call(
                            boxed!(access!(
                                boxed!(
                                    Path::Base(name!(csugar::NEW_SELF, span))
                                        + PathSuffix::Colon(name!(csugar::INIT_FUNC, span))
                                ),
                                span
                            )),
                            init_args.into(),
                        ),
                        return_!(
                            [access!(
                                boxed!(Path::Base(name!(csugar::NEW_SELF, span))),
                                span
                            )]
                            .into(),
                            span
                        ),
                    ]
                    .into(),
                )),
            );
            stmts.push(Node(
                NodeKind::FunctionDecl(
                    Path::Base(obj_name.0.0.clone())
                        + PathSuffix::Dot(name!(csugar::NEW_FUNC, span)),
                    [].into(),
                    Box::new(new_body),
                    false,
                ),
                span,
            ));
        }

        let block = Block(
            stmts
                .into_iter()
                .chain(std::iter::once(Node(
                    NodeKind::Break(
                        None,
                        [access!(boxed!(Path::Base(obj_name.0.0.clone())), span)].into(),
                        false,
                    ),
                    span,
                )))
                .collect::<Vec<_>>()
                .into_boxed_slice(),
        );

        NodeKind::Define(
            [attrname!(name.0, name.1)].into(),
            [span * NodeKind::Do(Box::new(block), false, None)].into(),
            global,
            false,
        )
    }

    fn variant_param_types(&self, path: &Path) -> Vec<Option<TypeDesc>> {
        let (Some(en), Some(variant)) = (path_base_name(path), self.path_last_name(path)) else {
            return vec![];
        };
        let Some(ed) = self.enums.iter().find(|e| e.name.0.as_str() == en) else {
            return vec![];
        };
        let Some(EnumVariant::Function(_, params, _)) = ed.variants.iter().find(|v| match v {
            EnumVariant::Field(n, _)
            | EnumVariant::Function(n, _, _)
            | EnumVariant::Value(n, _) => n.0.as_str() == variant.as_ref(),
        }) else {
            return vec![];
        };
        params
            .iter()
            .map(|p| {
                let ty = match p {
                    Param::Named(_, ty, _) => ty.clone()?,
                    _ => return None,
                };
                let rendered = ty.to_string();
                let generic = ed.type_params.iter().any(|tp| {
                    rendered
                        .split(|c: char| !c.is_alphanumeric() && c != '_')
                        .any(|s| s == tp.0.0.as_str())
                });
                (!generic).then_some(ty)
            })
            .collect()
    }

    fn path_last_name(&self, path: &Path) -> Option<Box<str>> {
        match path {
            Path::Base((n, _)) => Some(n.clone().into_boxed_str()),
            Path::Chain(_, PathSuffix::Dot((n, _))) => Some(n.clone().into_boxed_str()),
            _ => None,
        }
    }

    fn variant_tag(&self, path: &Path, span: Span) -> String {
        fn parts(path: &Path, out: &mut Vec<String>) {
            match path {
                Path::Base((n, _)) => out.push(n.clone()),
                Path::Chain(base, PathSuffix::Dot((n, _))) => {
                    parts(base, out);
                    out.push(n.clone());
                }
                _ => {}
            }
        }
        let mut segs = vec![];
        parts(path, &mut segs);
        let module = match &self.source_info.name {
            SourceName::File(_, p) => p.to_string_lossy().replace('\\', "/"),
            SourceName::Virtual(n) => n.to_string(),
            SourceName::Unnamed => String::new(),
        };
        let tail = segs.join(cpar::TYPE_PATH_DEL);
        let _ = span;
        if module.is_empty() {
            tail
        } else {
            format!("{module}::{tail}")
        }
    }

    fn desugar_term(&self, target: Expr, term: PatternTerm, binds: &mut Vec<(Name, Expr)>) -> Expr {
        use PatternTerm::*;
        let span = target.1;
        Node(
            match term {
                Constant(expr) => NodeKind::Binary(Box::new(target), expr, BinOp::Equal),
                Type(..) => NodeKind::Literal(ConstValue::Bool(true)),
                Bind(name, ty) => {
                    // `_` reads a place and drops it. A name pushed here becomes
                    // a `local`, so an unguarded one leaves a `_` in scope.
                    if !destructuring::binds(&name.0) {
                        return Node(NodeKind::Literal(ConstValue::Bool(true)), span);
                    }
                    binds.push((name, target.clone())); // FIXME `local c if c > 0 -> print(c);`
                    if let Some(ty) = ty {
                        let base = match ty {
                            TypeDesc::SelfType(_) => None,
                            ty => ty.base_type(),
                        };
                        if let Some(t) = base {
                            type_to_checker(t, target)
                        } else {
                            NodeKind::Literal(ConstValue::Bool(true))
                        }
                    } else {
                        NodeKind::Literal(ConstValue::Bool(true))
                    }
                }
                Variant(path, _, terms) => {
                    let tag = self.variant_tag(&path, span);
                    let base_path = match &target.0 {
                        NodeKind::Access(p) => (**p).clone(),
                        _ => Path::Expr(Box::new(target.clone())),
                    };
                    let tag_expr = span
                        * NodeKind::Access(boxed!(
                            base_path.clone() + PathSuffix::Dot(name!(csugar::ENUM_TAG, span))
                        ));
                    let tag_value =
                        span * NodeKind::Literal(ConstValue::String(tag.into_bytes().into()));
                    let mut cond =
                        span * NodeKind::Binary(boxed!(tag_expr), boxed!(tag_value), BinOp::Equal);
                    for (index, term) in terms.into_vec().into_iter().enumerate() {
                        let value = span
                            * NodeKind::Access(boxed!(
                                base_path.clone()
                                    + PathSuffix::Dot(name!(csugar::ENUM_VALUE, span))
                                    + PathSuffix::Index(boxed!(
                                        span * NodeKind::Literal(ConstValue::Int(index as DukaInt))
                                    ))
                            ));
                        let next = self.desugar_term(value, term, binds);
                        cond = span * NodeKind::Binary(boxed!(cond), boxed!(next), BinOp::And);
                    }
                    cond.0
                }
                Call(pl, expr, sub) => {
                    let (callee, mut params) = match expr.0 {
                        NodeKind::Call(callee, params) => (*callee, params.into_vec()),
                        e => (expr.1 * e, vec![]),
                    };

                    let at = match pl {
                        Pipeline::At(at) => at,
                        Pipeline::Tail => params.len(),
                    };

                    match at.cmp(&params.len()) {
                        Ordering::Equal => params.push(target),
                        Ordering::Greater => {
                            params.extend(std::iter::repeat_n(
                                Node(NodeKind::Literal(ConstValue::Nil), target.1),
                                at - params.len(),
                            ));
                            params.push(target);
                        }
                        Ordering::Less => params.insert(at, target),
                    }

                    if let Some(sub) = sub {
                        let acc = expr.1
                            * NodeKind::Access(boxed!(Path::Base((
                                csugar::MATCH_PIPELINE.to_owned(),
                                expr.1
                            ))));
                        let target_expr = expr.1
                            * NodeKind::Array(
                                [expr.1 * NodeKind::Call(Box::new(callee), params.into())].into(),
                            );
                        let def = expr.1
                            * NodeKind::Define(
                                [(
                                    ((csugar::MATCH_PIPELINE.to_owned(), expr.1), [].into(), None),
                                    expr.1,
                                )]
                                .into(),
                                [target_expr].into(),
                                false,
                                false,
                            );
                        let ret = self.desugar_term(acc, *sub, binds);
                        NodeKind::Do(
                            boxed!(Block([def, break_!([ret].into(), expr.1)].into())),
                            false,
                            None,
                        )
                    } else {
                        NodeKind::Call(Box::new(callee), params.into())
                    }
                }
                Compare(op, expr) => NodeKind::Binary(Box::new(target), expr, op),
                Array(items) => {
                    let mut first_discard_many: Option<usize> = None;
                    let mut array_suffix_offset: usize = 0;
                    let mut array_index: usize = 0;
                    let mut exprs = vec![
                        span * NodeKind::Call(
                            boxed!(access!(
                                Box::new(Path::Base((csugar::TYPE_IS_TABLE.to_owned(), span))),
                                span
                            )),
                            [target.clone()].into(),
                        ),
                    ];

                    let len = items.len();
                    for term in items {
                        let target = access!(
                            path!(
                                (boxed!(target.clone()))[boxed!(
                                    if let Some(i) = first_discard_many {
                                        (span
                                            * NodeKind::Unary(boxed!(target.clone()), UnOp::Length))
                                            - (span
                                                * NodeKind::Literal(ConstValue::Int(
                                                    ((len - i) - array_suffix_offset) as DukaInt,
                                                )))
                                    } else {
                                        span * NodeKind::Literal(ConstValue::Int(
                                            array_index as DukaInt,
                                        ))
                                    }
                                )]
                            ),
                            span
                        );
                        match term {
                            PatternArrayTerm::Discard(n) => {
                                if first_discard_many.is_some() {
                                    array_suffix_offset += n;
                                } else {
                                    array_index += n;
                                }
                            }
                            PatternArrayTerm::DiscardMany => {
                                first_discard_many = Some(array_index);
                            }
                            PatternArrayTerm::Term(term) => {
                                exprs.push(self.desugar_term(target, term, binds));
                                if first_discard_many.is_some() {
                                    array_suffix_offset += 1;
                                } else {
                                    array_index += 1;
                                }
                            }
                        }
                    }

                    let final_len = array_index + array_suffix_offset;

                    exprs.push(binary!(
                        {boxed!(span * NodeKind::Unary(boxed!(target), UnOp::Length))}
                        GreaterEqual
                        {boxed!(
                            span * NodeKind::Literal(ConstValue::Int(final_len as DukaInt))
                        )},
                        span
                    ));

                    // checked
                    return exprs.into_iter().reduce(|acc, item| acc & item).unwrap();
                }
                Table(fields) => {
                    let mut first_discard_many: Option<usize> = None;
                    let mut array_index: usize = 0;
                    let mut item_count: usize = 0;
                    let mut array_suffix_offset: usize = 0;
                    let mut exprs = vec![
                        span * NodeKind::Call(
                            boxed!(access!(
                                Box::new(Path::Base((csugar::TYPE_IS_TABLE.to_owned(), span))),
                                span
                            )),
                            [target.clone()].into(),
                        ),
                    ];

                    let len = fields.len();
                    for field in fields {
                        match field {
                            PatternFieldTerm::Named((key, key_span), term) => {
                                let target = access!(
                                    path!((boxed!(target.clone())).{(key, key_span)}),
                                    key_span
                                );
                                item_count += 1;
                                exprs.push(self.desugar_term(target, term, binds));
                            }
                            PatternFieldTerm::Expr(key, term) => {
                                let key_span = key.1;
                                let target =
                                    access!(path!((boxed!(target.clone()))[boxed!(key)]), key_span);
                                item_count += 1;
                                exprs.push(self.desugar_term(target, term, binds));
                            }
                            PatternFieldTerm::Array(term) => {
                                let target = access!(
                                    path!(
                                        (boxed!(target.clone()))[boxed!(if let Some(i) =
                                            first_discard_many
                                        {
                                            (span
                                                * NodeKind::Unary(
                                                    boxed!(target.clone()),
                                                    UnOp::Length,
                                                ))
                                                - (span
                                                    * NodeKind::Literal(ConstValue::Int(
                                                        ((len - i) - array_suffix_offset)
                                                            as DukaInt,
                                                    )))
                                        } else {
                                            span * NodeKind::Literal(ConstValue::Int(
                                                array_index as DukaInt,
                                            ))
                                        })]
                                    ),
                                    span
                                );
                                match term {
                                    PatternArrayTerm::Discard(n) => {
                                        if first_discard_many.is_some() {
                                            array_suffix_offset += n;
                                        } else {
                                            array_index += n;
                                        }
                                    }
                                    PatternArrayTerm::DiscardMany => {
                                        first_discard_many = Some(array_index);
                                    }
                                    PatternArrayTerm::Term(term) => {
                                        exprs.push(self.desugar_term(target, term, binds));
                                        if first_discard_many.is_some() {
                                            array_suffix_offset += 1;
                                        } else {
                                            array_index += 1;
                                        }
                                    }
                                }
                            }
                        }
                    }

                    let final_len = array_index + item_count + array_suffix_offset;

                    exprs.push(binary!(
                        {boxed!(span * NodeKind::Unary(boxed!(target), UnOp::Length))}
                        GreaterEqual
                        {boxed!(
                            span * NodeKind::Literal(ConstValue::Int(final_len as DukaInt))
                        )},
                        span
                    ));

                    // checked
                    return exprs.into_iter().reduce(|acc, item| acc & item).unwrap();
                }
                Compound(left, right, op) => NodeKind::Binary(
                    Box::new(self.desugar_term(target.clone(), *left, binds)),
                    Box::new(self.desugar_term(target, *right, binds)),
                    match op {
                        PatternOp::And => BinOp::And,
                        PatternOp::Or => BinOp::Or,
                        PatternOp::Xor => BinOp::Xor,
                    },
                ),
                Not(term) => {
                    NodeKind::Unary(Box::new(self.desugar_term(target, *term, binds)), UnOp::Not)
                }
            },
            span,
        )
    }
    fn desugar_clause(&self, target: Expr, clause: MatchClause) -> Vec<IfClause> {
        let MatchClause((term, guard), block) = clause;

        // `or` alternatives bind different things: each one becomes a clause
        // of its own over the same body, so only the alternative that matched
        // emits its bindings and a bind from a failed one cannot shadow them
        split_or(&term)
            .into_iter()
            .map(|term| {
                let mut binds = vec![];
                let cond = self.desugar_term(target.clone(), term.clone(), &mut binds);
                // A guard reads the names the pattern binds, but the body's
                // bindings are written inside the branch, after the condition
                // has been read. So the guard is answered in a `do` that binds
                // the same names first: the condition stays one expression (a
                // failed guard has to fall through to the next clause), and the
                // names it reads are the ones the pattern just matched.
                let guard_cond = guard.as_ref().map(|guard| {
                    if binds.is_empty() {
                        return *guard.clone();
                    }
                    let mut stmts: Vec<Stmt> = binds
                        .iter()
                        .map(|(name, value)| {
                            let span = name.1;
                            Node(
                                NodeKind::Define(
                                    [attrname!(name.0, span)].into(),
                                    [value.clone()].into(),
                                    false,
                                    false,
                                ),
                                span,
                            )
                        })
                        .collect();
                    stmts.push(Node(
                        NodeKind::Break(None, [*guard.clone()].into(), false),
                        target.1,
                    ));
                    Node(
                        NodeKind::Do(Box::new(Block(stmts.into())), false, None),
                        target.1,
                    )
                });
                let mut type_checks: Vec<Stmt> = vec![];
                if let PatternTerm::Variant(path, targs, _) = &term
                    && !targs.is_empty()
                    && let Some((en, span)) = path_base_name(path).map(|e| (e, target.1))
                {
                    let td = TypeDesc::Qualified(
                        QualKind::Enum,
                        QualName {
                            modules: [].into(),
                            name: en.to_owned().into_boxed_str(),
                        },
                        targs.clone(),
                        span,
                    );
                    let check_name = (csugar::MATCHEE_CHECK.to_owned(), span);
                    type_checks.push(Node(
                        NodeKind::Define(
                            [(((check_name, [].into(), Some(td)), span))].into(),
                            [target.clone()].into(),
                            false,
                            false,
                        ),
                        span,
                    ));
                }
                let if_block = if binds.is_empty() && type_checks.is_empty() {
                    block.clone()
                } else {
                    let mut new_stmts: Vec<Stmt> = type_checks;
                    new_stmts.extend(
                        binds
                            .into_iter()
                            .map(|(name, value)| {
                                let span = name.1;
                                Node(
                                    // local name = value
                                    NodeKind::Define(
                                        [attrname!(name.0, span)].into(),
                                        [value].into(),
                                        false,
                                        false,
                                    ),
                                    span,
                                )
                            })
                            .collect::<Vec<Stmt>>(),
                    );
                    let Block(stmts) = *block.clone();
                    new_stmts.extend(stmts.to_vec());
                    Box::new(Block(new_stmts.into()))
                };
                IfClause(
                    if_block,
                    Box::new(match guard_cond {
                        Some(guard) => cond & guard,
                        None => cond,
                    }),
                )
            })
            .collect()
    }
    /// Reports a `match` over an enum that leaves variants out, and clauses
    /// that can never be reached.
    ///
    /// Only the enum case is decided here: the variants are known from the
    /// declaration and the patterns name them, so nothing has to be inferred.
    /// A match that mixes kinds of patterns is left alone rather than guessed
    /// at -- an `int` pattern says nothing about which enum variant is left.
    fn check_match(&mut self, m: &Match) {
        let Match(target, clauses, else_block) = m;
        // The enum the match is about: the prefix of a variant pattern, or the
        // enum named in the target when the patterns leave it out.
        let named_enums: Vec<String> = expr_segments(target)
            .into_iter()
            .filter(|seg| self.enums.iter().any(|e| e.name.0 == *seg))
            .collect();
        let mut about: Option<Box<str>> = named_enums.first().map(|n| n.clone().into_boxed_str());
        // A catch-all clause covers the rest. The `else` is written after the
        // clauses, so it only closes the match at the end.
        let mut open = false;
        let mut covered: Vec<Box<str>> = vec![];
        for MatchClause((term, guard), _) in clauses.iter() {
            let clause_span = pattern_span(term);
            if open {
                self.error(DukaSemanticError::UnreachableMatchClause, clause_span, []);
                continue;
            }
            let mut catch_all = false;
            let mut variants: Vec<Box<str>> = vec![];
            for alt in split_or(term) {
                match &alt {
                    // A binding matches whatever came, so it covers the rest.
                    PatternTerm::Bind(..) => catch_all = true,
                    PatternTerm::Variant(path, _, _) => {
                        let segs = path_segments(path);
                        let (en, v) = match segs.as_slice() {
                            [.., en, v] => (Some(en.clone()), v.clone()),
                            [v] => (named_enums.first().cloned(), v.clone()),
                            _ => continue,
                        };
                        let Some(en) = en else { continue };
                        match &about {
                            None => about = Some(en.clone().into_boxed_str()),
                            Some(n) if n.as_ref() == en.as_str() => {}
                            // Two enums in one match: not something this decides.
                            Some(_) => return,
                        }
                        variants.push(v.into_boxed_str());
                    }
                    // Types, constants and shapes cover only some values; they
                    // neither close the match nor name a variant.
                    _ => {}
                }
            }
            if guard.is_some() {
                // A guard may fail, so it proves nothing about what is covered.
                continue;
            }
            if catch_all {
                open = true;
            }
            for v in variants {
                if covered.contains(&v) {
                    self.error(DukaSemanticError::UnreachableMatchClause, clause_span, []);
                } else {
                    covered.push(v);
                }
            }
        }
        if open || else_block.is_some() {
            return;
        }
        let Some(name) = about else { return };
        let Some(def) = self.enums.iter().find(|e| e.name.0.as_str() == &*name) else {
            return;
        };
        let missing: Vec<String> = def
            .variants
            .iter()
            .filter_map(variant_name)
            .filter(|v| !covered.iter().any(|c| &**c == *v))
            .map(|v| v.to_string())
            .collect();
        if !missing.is_empty() {
            self.error(
                DukaSemanticError::NonExhaustiveMatch(missing.join(", ").into_boxed_str()),
                target.1,
                [],
            );
        }
    }

    fn desugar_match(&mut self, r#match: Match, for_expr: bool) -> AdaptedIf {
        self.check_match(&r#match);
        let Match(target, clauses, else_block) = r#match;
        let else_block = else_block.or_else(|| {
            for_expr.then(|| {
                Box::new(Block(
                    [break_!(
                        [target.1 * NodeKind::Literal(ConstValue::Nil)].into(),
                        target.1
                    )]
                    .into(),
                ))
            })
        });

        let span = target.1;
        let direct =
            matches!(&target.0, NodeKind::Access(p) if matches!(p.as_ref(), Path::Base(_)));
        let matchee = if direct {
            *target.clone()
        } else {
            access!(boxed!(Path::Base((csugar::MATCHEE.to_owned(), span))), span)
        };
        let def = (!direct)
            .then(|| span * define!(local {attrname!(csugar::MATCHEE, span)} = {*target.clone()}));

        let mut desugareds = clauses
            .into_iter()
            .flat_map(|clause| self.desugar_clause(matchee.clone(), clause));

        let Some(head) = desugareds.next() else {
            return else_block.map(AdaptedIf::Do).unwrap_or(AdaptedIf::Empty);
        };

        let cond = If(head, desugareds.collect(), else_block);
        if for_expr {
            let mut stmts = vec![];
            if let Some(def) = def {
                stmts.push(def);
            }
            stmts.push(break_!([span * NodeKind::If(cond)].into(), span));
            AdaptedIf::Do(boxed!(Block(stmts.into())))
        } else {
            match def {
                Some(def) => {
                    AdaptedIf::InsertStmts(Box::new(def), Box::new(Node(NodeKind::If(cond), span)))
                }
                None => AdaptedIf::If(cond),
            }
        }
    }
}

/// The alternatives of an `or` pattern, in the order they were written.
///
/// Only the top level is split: an `or` nested inside `and`, `not`, an array
/// or a table keeps its shape and is lowered as one condition.
/// The names a path is written with, in order: `a.b.c` is `["a", "b", "c"]`.
fn path_segments(path: &Path) -> Vec<String> {
    match path {
        Path::Base((n, _)) => vec![n.clone()],
        Path::Chain(base, PathSuffix::Dot((n, _))) => {
            let mut segments = path_segments(base);
            segments.push(n.clone());
            segments
        }
        Path::Chain(base, _) => path_segments(base),
        Path::Expr(_) => vec![],
    }
}

fn expr_segments(expr: &Expr) -> Vec<String> {
    match &expr.0 {
        NodeKind::Access(p) => path_segments(p),
        NodeKind::Call(callee, _) => expr_segments(callee),
        _ => vec![],
    }
}

fn variant_name(v: &EnumVariant) -> Option<&str> {
    match v {
        EnumVariant::Field(n, _) | EnumVariant::Function(n, ..) | EnumVariant::Value(n, _) => {
            Some(n.0.as_str())
        }
    }
}

/// The span a pattern covers, read from its own parts.
fn pattern_span(term: &PatternTerm) -> Span {
    let mut copy = term.clone();
    let mut found = Span::EMPTY;
    copy.span_mut(&mut |s| {
        found = if found == Span::EMPTY {
            *s
        } else {
            found.cover(*s)
        };
    });
    found
}

fn split_or(term: &PatternTerm) -> Vec<PatternTerm> {
    match term {
        PatternTerm::Compound(left, right, PatternOp::Or) => {
            let mut alternatives = split_or(left);
            alternatives.extend(split_or(right));
            alternatives
        }
        other => vec![other.clone()],
    }
}

/// Desugar `export ...` sugar into writes against a synthetic module table.
///
/// Every `export` statement collects its declared value into a (module-local
/// global) table and a trailing `return <table>` is appended to the root block,
/// unless the module already returns explicitly.
pub struct ExportDesugarer {
    exports: Option<Name>,
    has_export: bool,
    exported: Vec<Node>,
}
impl Default for ExportDesugarer {
    fn default() -> Self {
        Self::new()
    }
}

impl ExportDesugarer {
    pub fn new() -> Self {
        Self {
            exports: None,
            has_export: false,
            exported: vec![],
        }
    }

    pub fn exported(&self) -> &[Node] {
        &self.exported
    }

    pub fn run(&mut self, chunk: &mut DukaChunk) {
        self.desugar_block(&mut chunk.block);
        // the table is handed back only when the module says nothing about what
        // it returns. A `return` anywhere at the top level of the block counts,
        // which is the rule the tail slot used to carry on its own.
        let returns_itself = chunk
            .block
            .0
            .iter()
            .any(|stmt| matches!(stmt.0, NodeKind::Return(..)));
        if self.has_export && !returns_itself {
            let span = chunk.span;
            let exports = Path::Base(self.exports.as_ref().unwrap().clone());
            let mut stmts = std::mem::take(&mut chunk.block.0).into_vec();
            stmts.push(Node(
                NodeKind::Return([access!(boxed!(exports), span)].into(), false),
                span,
            ));
            chunk.block.0 = stmts.into();
        }
    }

    fn desugar_block(&mut self, block: &mut Block) {
        let stmts = mem::take(&mut block.0);
        let mut out = Vec::with_capacity(stmts.len());
        for stmt in stmts {
            self.desugar_stmt(&mut out, stmt);
        }
        block.0 = out.into();
    }

    fn desugar_stmt(&mut self, out: &mut Vec<Stmt>, mut stmt: Stmt) {
        match &mut stmt.0 {
            NodeKind::Export(inner) => {
                let span = stmt.1;
                let inner = mem::take(inner);
                self.exported.push((*inner).clone());
                let first = self.exports.is_none();
                let export_name = (csugar::EXPORT_TABLE.to_owned(), span);
                let exports = self.exports.get_or_insert(export_name).clone();
                self.has_export = true;
                let ispan = inner.1;
                let mut collected = vec![];
                match &inner.0 {
                    NodeKind::Define(names, ..) => {
                        for (((key, kspan), attrs, _), _) in names.iter() {
                            if has_attr(attrs, catt::DECLARE) {
                                continue;
                            }
                            collected.push((key.clone(), *kspan));
                        }
                    }
                    NodeKind::FunctionDecl(name, attrs, _, _) => {
                        if !has_attr(attrs, catt::DECLARE) {
                            collected.push((name.to_string(), name.get_span()));
                        }
                    }
                    NodeKind::Assign(names, _) => {
                        for name in names.iter() {
                            collected.push((name.to_string(), name.get_span()));
                        }
                    }
                    NodeKind::Object(obj) => {
                        collected.push((obj.name.0.clone(), obj.name.1));
                    }
                    NodeKind::Enum(en) => {
                        collected.push((en.name.0.clone(), en.name.1));
                    }
                    _ => (), // ignored,
                }
                out.push(*inner);
                // The table is made whether or not anything lands in it. A
                // module whose exports are all declarations still hands back a
                // table, and the name in it is a promise rather than a value --
                // so the write is what is left out, not the table.
                if first {
                    out.push(Self::ensure_init(exports.clone(), ispan));
                }
                for (key, kspan) in collected {
                    out.push(Self::write_export(exports.clone(), key, kspan, ispan));
                }
            }
            _ => {
                match &mut stmt.0 {
                    NodeKind::If(if_) => {
                        let If(first, rest, els) = if_;
                        self.desugar_block(&mut first.0);
                        for clause in rest.iter_mut() {
                            self.desugar_block(&mut clause.0);
                        }
                        if let Some(els) = els {
                            self.desugar_block(els);
                        }
                    }
                    NodeKind::Do(b, ..) => self.desugar_block(b),
                    NodeKind::While(_, b, ..) => self.desugar_block(b),
                    NodeKind::ForNumeric(.., b, _) => self.desugar_block(b),
                    NodeKind::ForGeneric(_, _, b, ..) => self.desugar_block(b),
                    NodeKind::FunctionDecl(_, _, body, _) => self.desugar_block(&mut body.4),
                    _ => (),
                }
                out.push(stmt);
            }
        }
    }

    fn ensure_init(exports: Name, span: Span) -> Stmt {
        let target = Path::Base(exports.clone());
        let cond = Node(
            NodeKind::Unary(boxed!(access!(boxed!(target), span)), UnOp::Not),
            span,
        );
        // The table is a global on purpose: an `export` inside a nested block
        // has to reach the same one, and the name must not become a fresh local
        // wherever the assignment happens to be written.
        let name: AttrTypedName = ((exports, Box::from([]), None), span);
        let decl = Node(
            NodeKind::Define(
                [name].into(),
                [Node(NodeKind::Table(Box::from([])), span)].into(),
                true,
                false,
            ),
            span,
        );
        let block = Block([decl].into());
        Node(
            NodeKind::If(If(
                IfClause(Box::new(block), Box::new(cond)),
                Box::new([]),
                None,
            )),
            span,
        )
    }

    fn write_export(exports: Name, key: String, kspan: Span, span: Span) -> Stmt {
        let target = Path::Base(exports) + PathSuffix::Dot((key.clone(), kspan));
        let value = access!(boxed!(Path::Base((key, kspan))), span);
        assign!({ target } = { value }, span)
    }
}
