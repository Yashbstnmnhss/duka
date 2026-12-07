use std::{collections::HashSet, iter, ops::Range};

use crate::parser::ast::{
    Block, DukaChunk, Expr, Field, FuncBody, If, IfClause, MatchClause, Name, Node, NodeKind,
    Param, Path, PathSuffix, Stmt, has_attr,
};
use duka_shared::{
    config::DukaIRConfig,
    constants::{catt, ccallish, cgen, csugar},
    errors::{DukaIRError, DukaIRErrorKind, Span},
    ir::{
        Allocator, Constants, Cst, DukaIR, ExpDesc, IR, Lab, Labels, LocalName, Place, Reg,
        RegLifetime, Scope, Scopes, TablePlace, UpIndex, ValuePlace,
    },
    types::{BinOp, DebugInfo, DukaGenerator, SourceInfo, ValueCount, current_debug_time},
    utils::{OrError, is_consecutive},
    value::ConstValue,
};

#[derive(Debug)]
pub struct IRGenerator {
    source_info: SourceInfo,
    config: DukaIRConfig,

    allocator: Allocator,
    labels: Labels,

    instructions: Vec<IR>,
    nesteds: Vec<DukaIR>,
    constants: Constants,
    scopes: Scopes,

    inst_spans: Vec<(Range<usize>, Span)>,

    using_regs: Vec<Box<[Reg]>>,
    used_reg_count: usize,
    expr_blocks: Vec<ExprBlock>,
    globals: HashSet<Box<str>>,
}

/// Where a `break` carrying values leaves them for the `do`-expression it
/// leaves. `name` is what a `break ::name::` has to match to land here instead
/// of in whatever `do` sits between it and the one it means.
#[derive(Debug)]
struct ExprBlock {
    base: Reg,
    arity: usize,
    name: Option<Box<str>>,
}

#[derive(Debug)]
enum LValue {
    Local(Reg),
    NewLocal(String),
    UpVal(usize),
    /// (env, key)
    Global(TablePlace, Cst),
    /// (table, key)
    SetByKey(TablePlace, Cst),
    /// (table, index)
    SetByIndex(TablePlace, ValuePlace),
}

#[derive(Debug, Clone, Copy, Default)]
enum ToReg {
    To(Reg),
    Temp,
    #[default]
    New,
}

impl Default for IRGenerator {
    fn default() -> Self {
        Self::new(Default::default(), Default::default())
    }
}

impl IRGenerator {
    pub fn new(config: DukaIRConfig, source_info: SourceInfo) -> Self {
        Self {
            source_info,
            constants: Constants::default(),
            scopes: Scopes::new(),
            allocator: Allocator::new(),
            labels: Labels::new(),
            instructions: vec![],
            nesteds: vec![],
            inst_spans: vec![],
            using_regs: vec![],
            used_reg_count: 0,
            expr_blocks: vec![],
            globals: HashSet::new(),
            config,
        }
    }

    #[inline]
    fn emit(&mut self, ir: IR) {
        self.instructions.push(ir);
        self.using_regs
            .push(self.allocator.get_allocated_regs().into())
    }
    #[inline]
    fn emit_placeholder(&mut self) -> usize {
        self.emit(IR::Void);
        self.instructions.len() - 1
    }
    #[inline]
    fn emit_fixup(&mut self, who: usize, ir: IR) {
        assert!(who < self.instructions.len());
        self.instructions[who] = ir;
    }

    fn gen_stmts(&mut self, stmts: Vec<Stmt>) -> Result<(), DukaIRError> {
        for Node(stmt, span) in stmts {
            let start = self.instructions.len();
            let from = self.allocator.top();

            self.gen_stmt(Node(stmt, span))?;
            // 只回收本语句分配的非局部寄存器
            // 不能全收,否则会吃掉外层 for 的框架寄存器(生成器/状态/控制)
            self.recycle_anonymous_from(from);

            let end = self.instructions.len();
            self.inst_spans.push((start..end, span));
        }
        Ok(())
    }

    /// 归还 [from, top) 内不再被局部作用域绑定的寄存器
    /// 与 RegLifetime 一致,不被局部持有的都是死寄存器
    #[inline]
    fn recycle_anonymous_from(&mut self, from: Reg) {
        let dead: Vec<Reg> = self
            .allocator
            .get_allocated_regs()
            .iter()
            .copied()
            .filter(|&r| r >= from && !self.scopes.is_local_reg(r) && !self.scopes.is_captured(r))
            .collect();
        for r in dead {
            self.allocator.free(r);
        }
    }

    fn do_consecutive_from(
        &mut self,
        exprs: Vec<Expr>,
        start_at: Reg,
    ) -> Result<ExpDesc, DukaIRError> {
        let len = exprs.len();
        let mut tail_many = None;
        let mut exps = vec![];

        for (i, expr) in exprs.into_iter().enumerate() {
            // 先释放死寄存器
            if i == len - 1 && len > 1 {
                let expected = start_at + len - 1;
                let top = self.allocator.top();
                for r in expected..top {
                    if !self.scopes.is_local_reg(r) && !self.scopes.is_captured(r) {
                        self.allocator.free(r);
                    }
                }
            }
            let to_reg = ToReg::To(start_at + i);
            let ed = self.do_expr_to(expr, to_reg)?;
            if matches!(ed, ExpDesc::Many(..)) && i == len - 1 {
                tail_many = Some(ed);
            } else {
                let val = self.take_first(ed)?;
                let reg = self.must_allocated_at(val, to_reg)?;
                exps.push(reg);
            }
        }

        Ok(if let Some(ExpDesc::Many(fixed, start)) = tail_many {
            exps.extend(fixed);
            ExpDesc::Many(exps, start)
        } else {
            ExpDesc::Many(exps, None)
        })
    }

    #[inline(always)]
    fn do_consecutive_top(&mut self, exprs: Vec<Expr>) -> Result<ExpDesc, DukaIRError> {
        self.do_consecutive_from(exprs, self.allocator.top())
    }

    fn gen_return(&mut self, items: Vec<Expr>) -> Result<(), DukaIRError> {
        // 直接从top开始分配
        let eds = self.do_consecutive_from(items, self.allocator.top())?;
        let (start_reg, count) = self.take_all(eds)?;

        if let Some(min) = self
            .scopes
            .min_close_reg_from(self.scopes.current_func_depth())
        {
            self.emit(IR::Close(min));
        }

        self.emit(IR::Return(start_reg, count));
        Ok(())
    }

    fn gen_block_with_locals(
        &mut self,
        Block(stmts): Block,
        is_func: bool,
        locals: Vec<(String, Reg)>,
    ) -> Result<Option<(Box<[UpIndex]>, Box<[LocalName]>)>, DukaIRError> {
        self.enter(is_func);

        for local in locals {
            self.scopes.declare_local(&local.0, local.1)?;
        }

        self.gen_stmts(stmts.to_vec())?;

        Ok(if is_func {
            Some(self.exit_func()?)
        } else {
            self.exit_block()?;
            None
        })
    }

    #[inline(always)]
    /// always call this for block generation
    fn gen_block_scoped(
        &mut self,
        block: Block,
        is_func: bool,
    ) -> Result<Option<(Box<[UpIndex]>, Box<[LocalName]>)>, DukaIRError> {
        self.gen_block_with_locals(block, is_func, vec![])
    }

    fn load_nil(&mut self) -> Result<Reg, DukaIRError> {
        let reg = self.allocator.alloc()?;
        self.emit(IR::LoadNil(reg));
        Ok(reg)
    }
    #[inline(always)]
    fn load_nil_to(&mut self, to: Reg) {
        self.emit(IR::LoadNil(to));
    }
    fn load_const_to(&mut self, cv: ConstValue, reg: Reg) {
        match cv {
            ConstValue::Nil => self.load_nil_to(reg),
            ConstValue::Int(i) => {
                self.emit(IR::LoadInt(reg, i));
            }
            ConstValue::Float(f) => {
                self.emit(IR::LoadFloat(reg, f));
            }
            ConstValue::Bool(b) => {
                self.emit(if b {
                    IR::LoadTrue(reg)
                } else {
                    IR::LoadFalse(reg)
                });
            }
            ConstValue::String(items) => {
                self.emit(IR::LoadString(reg, items));
            }
            // Aggregate constants go through the pool: the backend materialises
            // them once at module load, so a literal schema is not rebuilt on
            // every evaluation.
            ConstValue::Table(_) | ConstValue::Array(_) => {
                let idx = self.constants.push(cv);
                self.emit(IR::LoadConst(reg, idx));
            }
        }
    }

    fn take_first(&mut self, exp: ExpDesc) -> Result<Place, DukaIRError> {
        match exp {
            ExpDesc::Single(pl) => Ok(pl),
            ExpDesc::Many(fixed, var_arg) => {
                let mut fixed = fixed.into_iter();
                if let Some(reg) = fixed.next() {
                    self.allocator.free_many(fixed);
                    Ok(Place::R(reg))
                } else if let Some(start) = var_arg {
                    self.emit(IR::Take(1));
                    Ok(Place::R(start))
                } else {
                    Ok(Place::R(self.load_nil()?))
                }
            }
        }
    }

    /// # Consecutive
    fn take_many(&mut self, exp: ExpDesc, needs: usize) -> Result<Vec<Place>, DukaIRError> {
        let mut many = Vec::with_capacity(needs);
        match exp {
            ExpDesc::Single(pl) => many.push(pl),
            ExpDesc::Many(fixed, var_arg) => {
                let fixed_count = fixed.len();
                many.extend(fixed.into_iter().take(needs).map(Place::R));

                if let Some(start) = var_arg {
                    if fixed_count < needs {
                        let rest = needs - fixed_count;
                        many.extend(
                            self.allocator
                                .alloc_consecutive_from(start, rest)?
                                .map(Place::R),
                        );
                        self.emit(IR::Take(rest));
                        return Ok(many);
                    } else {
                        self.allocator.free(start);
                    }
                }
            }
        }

        if many.len() < needs {
            let rest = needs - many.len();
            for _ in 0..rest {
                many.push(Place::R(self.load_nil()?));
            }
        }
        Ok(many)
    }

    /// # Consecutive
    fn take_all(&mut self, exp: ExpDesc) -> Result<(Reg, ValueCount), DukaIRError> {
        match exp {
            ExpDesc::Single(pl) => match pl {
                Place::R(r) => {
                    let reg = self.allocator.alloc()?;
                    self.gen_move(reg, r);
                    Ok((reg, ValueCount::Exact(1)))
                }
                pl => {
                    let reg = self.ensure_allocated(pl, ToReg::New)?;
                    Ok((reg, ValueCount::Exact(1)))
                }
            },
            ExpDesc::Many(fixed, var_arg) => {
                let fixed_count = fixed.len();
                if let Some(start) = var_arg {
                    assert!(is_consecutive(&[fixed.as_slice(), &[start]].concat()));
                    let fixed_start = fixed.iter().min().cloned();
                    self.emit(IR::TakeAll);
                    Ok((fixed_start.unwrap_or(start), ValueCount::VarArg))
                } else {
                    assert!(is_consecutive(&fixed), "{fixed:?}");
                    let fixed_start = fixed.iter().min().cloned();
                    Ok((
                        fixed_start.unwrap_or_default(),
                        ValueCount::Exact(fixed_count),
                    ))
                }
            }
        }
    }

    fn take_none(&mut self, exp: ExpDesc) {
        match exp {
            ExpDesc::Many(fixeds, var_arg) => {
                self.allocator.free_many(fixeds.into_iter());
                if let Some(start) = var_arg {
                    self.emit(IR::Take(0));
                    self.allocator.free(start);
                }
            }
            ExpDesc::Single(pl) => {
                if let Place::R(r) = pl {
                    self.allocator.free(r);
                }
            }
        }
    }

    fn set_to_path(&mut self, path: Path, global_first: bool) -> Result<LValue, DukaIRError> {
        Ok(match path {
            Path::Base((name, _)) => {
                // push name into constant pool
                if !global_first {
                    if let Some(pl) = self.scopes.find(&name) {
                        match pl {
                            Place::K(_) | Place::I(_) => {
                                return Err(DukaIRError::from(DukaIRErrorKind::TryAssignConst(
                                    name.into(),
                                )));
                            }
                            Place::R(r) => LValue::Local(r),
                            Place::U(u) => LValue::UpVal(u),
                        }
                    } else if self.globals.contains(name.as_str()) {
                        let env = self.scopes.ensure_global();
                        LValue::Global(self.only_modifiable(env)?, self.constants.push(name.into()))
                    } else {
                        LValue::NewLocal(name)
                    }
                } else {
                    let env = self.scopes.ensure_global();
                    LValue::Global(self.only_modifiable(env)?, self.constants.push(name.into()))
                }
            }
            Path::Chain(parent, suffix) => {
                let base = self.get_path_to(*parent, false, ToReg::New)?;
                let table = self.only_modifiable(base)?;
                match suffix {
                    PathSuffix::NilCheck(_) => {
                        return Err(DukaIRError::from(DukaIRErrorKind::UnsupportedFeature(
                            "'?' cannot be assigned through".into(),
                        )));
                    }
                    PathSuffix::TypeArgs(..) => {
                        return Err(DukaIRError::from(DukaIRErrorKind::InvalidAST(
                            "cannot assign through generic instantiation".into(),
                        )));
                    }
                    PathSuffix::Colon((func, _)) | PathSuffix::Dot((func, _)) => {
                        // `function t:m()...` 等价于 `t.m = function(self, ...)`
                        LValue::SetByKey(table, self.constants.push(func.into()))
                    }
                    PathSuffix::Index(idx) => {
                        let idx = self.do_expr_to(*idx, ToReg::New)?;
                        let pl = self.take_first(idx)?;
                        let val = self.without_up_val(pl, ToReg::Temp)?;
                        LValue::SetByIndex(table, val)
                    }
                }
            }
            Path::Expr(_) => {
                return Err(DukaIRError::from(DukaIRErrorKind::InvalidAST(
                    "trying to assign value(s) to an expression".into(),
                )));
            }
        })
    }

    fn get_path_to(
        &mut self,
        path: Path,
        global_first: bool,
        to_reg: ToReg,
    ) -> Result<Place, DukaIRError> {
        Ok(match path {
            Path::Base((name, _)) => {
                if !global_first && let Some(idx) = self.scopes.find(&name) {
                    idx
                } else {
                    // _ENV
                    let idx = self.constants.push(name.into());
                    let env = self.scopes.ensure_global();
                    let tab = self.only_modifiable(env)?;
                    let reg = self.get_reg(to_reg)?;
                    self.emit(IR::GetField(reg, tab, ValuePlace::K(idx)));
                    Place::R(reg)
                }
            }
            Path::Expr(expr) => {
                let exp = self.do_expr_to(*expr, to_reg)?;
                // for expression, we don't reuse the register
                self.take_first(exp)?
            }
            Path::Chain(parent, suffix) => {
                let mut place = self.get_path_to(*parent, global_first, to_reg)?;
                if matches!(&suffix, PathSuffix::TypeArgs(..)) {
                    return Ok(place);
                }
                // A constant aggregate is a table too: load it into a register
                // before reading a member. It stays read-only -- mutating it
                // would have to go through `only_modifiable`.
                if let Place::K(k) = place {
                    let reg = self.allocator.alloc()?;
                    self.emit(IR::LoadConst(reg, k));
                    place = Place::R(reg);
                }
                let table = self.only_modifiable(place)?;
                match suffix {
                    // NOTICE: this is special, it only appears in function calling, but we don't deal it here
                    PathSuffix::Colon((key, _)) |
                    // We can reuse the register, reuse table register is perfect
                    PathSuffix::Dot((key, _)) => {
                        let key = self.constants.push(key.into());
                        let reg = self.get_reg(to_reg)?;
                        self.emit(IR::GetField(reg, table, ValuePlace::K(key)));
                        Place::R(reg)
                    }
                    PathSuffix::Index(idx) => {
                        let exp = self.do_expr_to(*idx, ToReg::New)?;
                        let reg = self.get_reg(to_reg)?;

                        let idx_pl = self.take_first(exp)?;
                        let idx = self.without_up_val(idx_pl, ToReg::New)?;

                        self.emit(IR::GetField(reg, table, idx));
                        Place::R(reg)
                    }
                    PathSuffix::NilCheck(_) => {
                        return Err(DukaIRError::from(DukaIRErrorKind::UnsupportedFeature(
                            "'?' cannot be assigned through".into(),
                        )));
                    }
                    PathSuffix::TypeArgs(..) => unreachable!(),
                }
            }
        })
    }

    fn get_path_nilchecked(&mut self, path: Path, to_reg: ToReg) -> Result<Place, DukaIRError> {
        let mut suffixes = vec![];
        let mut base = path;
        while let Path::Chain(b, s) = base {
            suffixes.push(s);
            base = *b;
        }

        let mut place = self.get_path_to(base, false, ToReg::New)?;
        let nil_lab = self.labels.new_label(None)?;
        let done_lab = self.labels.new_label(None)?;
        let mut pending: Vec<PathSuffix> = vec![];

        for suf in suffixes.into_iter().rev() {
            if matches!(suf, PathSuffix::NilCheck(_)) {
                let probe = self.get_reg(ToReg::New)?;
                let flushed =
                    self.path_flush(place, std::mem::take(&mut pending), ToReg::To(probe))?;
                self.path_materialize(flushed, probe)?;
                place = Place::R(probe);

                let test = self.get_reg(ToReg::Temp)?;
                let nil_k = self.constants.push(ConstValue::Nil);
                self.emit(IR::Binary(
                    test,
                    ValuePlace::R(probe),
                    ValuePlace::K(nil_k),
                    BinOp::Equal,
                ));
                self.emit(IR::SkipNext(test, false));
                self.emit(IR::Jump(nil_lab));
                self.allocator.free(test);
            } else {
                pending.push(suf);
            }
        }

        let reg = self.get_reg(to_reg)?;
        let flushed = self.path_flush(place, pending, ToReg::To(reg))?;
        self.path_materialize(flushed, reg)?;
        self.emit(IR::Jump(done_lab));
        self.emit(IR::Label(nil_lab));
        self.emit(IR::LoadNil(reg));
        self.emit(IR::Label(done_lab));
        Ok(Place::R(reg))
    }

    /// Jump to `label` when `reg` holds nil: `reg == nil` is computed into a
    /// temp, and the jump sits one instruction after a skip.
    fn gen_jump_if_nil(&mut self, reg: Reg, label: Lab) -> Result<(), DukaIRError> {
        let test = self.get_reg(ToReg::Temp)?;
        let nil_k = self.constants.push(ConstValue::Nil);
        self.emit(IR::Binary(
            test,
            ValuePlace::R(reg),
            ValuePlace::K(nil_k),
            BinOp::Equal,
        ));
        self.emit(IR::SkipNext(test, false));
        self.emit(IR::Jump(label));
        self.allocator.free(test);
        Ok(())
    }

    fn path_flush(
        &mut self,
        mut place: Place,
        suffixes: Vec<PathSuffix>,
        to_reg: ToReg,
    ) -> Result<Place, DukaIRError> {
        for suf in suffixes {
            match suf {
                PathSuffix::TypeArgs(..) => continue,
                PathSuffix::NilCheck(_) => {
                    return Err(DukaIRError::from(DukaIRErrorKind::InvalidAST(
                        "unexpected '?' in a flushed path".into(),
                    )));
                }
                PathSuffix::Colon((key, _)) | PathSuffix::Dot((key, _)) => {
                    let table = self.only_modifiable(place)?;
                    let key = self.constants.push(key.into());
                    let reg = self.get_reg(to_reg)?;
                    self.emit(IR::GetField(reg, table, ValuePlace::K(key)));
                    place = Place::R(reg);
                }
                PathSuffix::Index(idx) => {
                    let exp = self.do_expr_to(*idx, ToReg::New)?;
                    let table = self.only_modifiable(place)?;
                    let reg = self.get_reg(to_reg)?;
                    let idx_pl = self.take_first(exp)?;
                    let idx = self.without_up_val(idx_pl, ToReg::New)?;
                    self.emit(IR::GetField(reg, table, idx));
                    place = Place::R(reg);
                }
            }
        }
        Ok(place)
    }

    fn path_materialize(&mut self, place: Place, to: Reg) -> Result<(), DukaIRError> {
        if !matches!(place, Place::R(r) if r == to) {
            self.must_allocated_at(place, ToReg::To(to))?;
        }
        Ok(())
    }

    fn must_allocated_at(&mut self, pl: Place, to_reg: ToReg) -> Result<Reg, DukaIRError> {
        let to = self.get_reg(to_reg)?;
        match pl {
            Place::K(k) => {
                self.emit(IR::LoadConst(to, k));
            }
            Place::U(u) => {
                self.emit(IR::GetUpVal(to, u));
            }
            Place::R(r) => {
                self.gen_move(to, r);
            }
            Place::I(i) => {
                self.emit(IR::LoadInt(to, i));
            }
        }
        Ok(to)
    }

    fn only_modifiable(&mut self, pl: Place) -> Result<TablePlace, DukaIRError> {
        Ok(match pl {
            Place::R(r) => TablePlace::R(r),
            Place::U(u) => TablePlace::U(u),
            pl => {
                return Err(DukaIRError {
                    kind: DukaIRErrorKind::TryModifyReadonly(pl.to_string().into()),
                });
            }
        })
    }

    fn without_up_val(&mut self, pl: Place, if_up_val: ToReg) -> Result<ValuePlace, DukaIRError> {
        Ok(match pl {
            Place::R(r) => ValuePlace::R(r),
            Place::K(k) => ValuePlace::K(k),
            Place::U(..) => ValuePlace::R(self.must_allocated_at(pl, if_up_val)?),
            Place::I(i) => ValuePlace::I(i),
        })
    }

    /// # Ensure pl has been allocated, which means if pl is already in a register
    fn ensure_allocated(&mut self, pl: Place, if_not: ToReg) -> Result<Reg, DukaIRError> {
        if let Place::R(r) = pl {
            self.allocator.ensure_allocated(r)?;
            Ok(r)
        } else {
            self.must_allocated_at(pl, if_not)
        }
    }

    fn gen_params(&mut self, params: Vec<Expr>, start_at: Reg) -> Result<ValueCount, DukaIRError> {
        let exp = self.do_consecutive_from(params, start_at)?;
        let (start, count) = self.take_all(exp)?;
        // clear register
        match count {
            ValueCount::Exact(n) => self.allocator.free_many(start..start + n),
            ValueCount::VarArg => self.allocator.free_many(start..),
        }
        Ok(count)
    }

    fn gen_call_to(
        &mut self,
        callee: Expr,
        params: Vec<Expr>,
        tailcall: bool,
    ) -> Result<ExpDesc, DukaIRError> {
        let is_callish = callee.0.is_callish();
        let is_fake_call = callee.0.is_fake_call();
        let self_call = callee.0.is_self_call();

        let expr_len = params.len();

        // `f?(...)` / `a?:m(...)`: a nil callee yields nil instead of a call
        let nil_safe = matches!(&callee.0, NodeKind::Access(p) if path_ends_with_nilcheck(p));
        let nil_safe_method = self_call
            && matches!(&callee.0, NodeKind::Access(p) if path_self_call_is_nilchecked(p));
        let nil_branch = if nil_safe || nil_safe_method {
            Some((self.labels.new_label(None)?, self.labels.new_label(None)?))
        } else {
            None
        };

        let callee = if is_callish.is_some() || is_fake_call {
            self.allocator.alloc_temp()?
        } else if self_call {
            // `a:b(args)` 脱糖为 `a.b(a, args)`
            // 接收者直接求值到 self 实参槽 top+1,避免在 top 之下留下
            // 死寄存器(否则外层调用会把残留的接收者当成额外实参)
            let (parent, key) = match &callee.0 {
                NodeKind::Access(path) => path
                    .self_call_parts()
                    .expect("a self call carries the receiver and the method name"),
                _ => unreachable!(),
            };
            let top = self.allocator.alloc_fresh()?;
            let pl = if path_has_nilcheck(&parent) {
                self.get_path_nilchecked(parent, ToReg::To(top + 1))?
            } else {
                self.get_path_to(parent, false, ToReg::To(top + 1))?
            };
            match pl {
                Place::R(r) if r != top + 1 => self.gen_move(top + 1, r),
                _ => {
                    self.ensure_allocated(pl, ToReg::To(top + 1))?;
                }
            }
            if let Some((nil_lab, _)) = nil_branch {
                self.gen_jump_if_nil(top + 1, nil_lab)?;
            }
            let key_c = self.constants.push(key.into());
            self.emit(IR::GetField(
                top,
                TablePlace::R(top + 1),
                ValuePlace::K(key_c),
            ));
            top
        } else {
            // The callee (and therefore the call frame) must sit above every
            // live register: both user and native frames resolve arguments
            // from `func+1..` up to the current stack top, so values still
            // live below `func` survive the call untouched.
            let top = self.allocator.alloc_fresh()?;
            let exp = self.do_expr_to(callee, ToReg::To(top))?;
            let pl = self.take_first(exp)?;
            match pl {
                Place::R(r) if r != top => self.gen_move(top, r),
                _ => {
                    self.ensure_allocated(pl, ToReg::To(top))?;
                }
            }
            if let Some((nil_lab, _)) = nil_branch {
                self.gen_jump_if_nil(top, nil_lab)?;
            }
            top
        };

        if let Some(ccallish::SPAWN) = is_callish {
            (expr_len != 1).then_error(|| {
                DukaIRError::from(DukaIRErrorKind::InvalidParams(
                    ccallish::SPAWN.into(),
                    1,
                    expr_len,
                ))
            })?;

            let func = self.do_consecutive_top(params)?;
            let one = self.take_first_allocated(func)?;

            self.emit(IR::Spawn(callee, one));
            return Ok(ExpDesc::Single(Place::R(callee)));
        }

        // Params: place arguments right after the callee (`func+1..`), which is
        // what both user and native call frames expect. 对方法调用,self 已位于 callee+1。
        // self 槽必须高于 allocator 高水位:alloc_fresh 只从 current.top 分配,
        // 否则参数表达式内部(如 concat 的搬移寄存器)会复用 self 槽位。参数槽则
        // 允许被复用——结果最终会写回该槽。
        let count = if self_call {
            self.allocator.ensure_allocated(callee + 1)?;
            match self.gen_params(params, callee + 2)? {
                ValueCount::Exact(n) => ValueCount::Exact(n + 1),
                ValueCount::VarArg => ValueCount::VarArg,
            }
        } else if is_fake_call {
            // 伪调用不生成 Call 指令, 结果就是第一个实参本身;
            // 返回 Single 让消费方不再发出孤儿 Take
            if params.is_empty() {
                let reg = self.get_reg(ToReg::To(callee))?;
                self.emit(IR::LoadNil(reg));
                return Ok(ExpDesc::Single(Place::R(reg)));
            }
            self.gen_params(params, callee)?;
            return Ok(ExpDesc::Single(Place::R(callee)));
        } else {
            self.gen_params(params, callee + 1)?
        };

        // Call
        if let Some((nil_lab, done_lab)) = nil_branch {
            // exactly one result either way, so the two arms share `callee`
            self.emit(IR::Call(callee, count));
            self.emit(IR::Take(1));
            self.emit(IR::Jump(done_lab));
            self.emit(IR::Label(nil_lab));
            self.emit(IR::LoadNil(callee));
            self.emit(IR::Label(done_lab));
            return Ok(ExpDesc::Single(Place::R(callee)));
        }
        if let Some(kw) = is_callish {
            (expr_len < 1).then_error(|| {
                DukaIRError::from(DukaIRErrorKind::InvalidParams(
                    ccallish::SPAWN.into(),
                    1,
                    expr_len,
                ))
            })?;
            self.allocator.ensure_allocated(callee)?;
            self.emit(match kw {
                ccallish::GO => IR::Go(callee, count - 1),
                ccallish::YIELD => IR::Yield(callee, count),
                _ => unreachable!(),
            });
        } else {
            self.emit(if tailcall {
                IR::TailCall(callee, count)
            } else {
                IR::Call(callee, count)
            });
        }
        Ok(ExpDesc::Many(vec![], Some(callee)))
    }

    // return the start reg
    #[inline(always)]
    fn gen_call(
        &mut self,
        callee: Expr,
        params: Vec<Expr>,
        tailcall: bool,
    ) -> Result<ExpDesc, DukaIRError> {
        self.gen_call_to(callee, params, tailcall)
    }

    /// DO NOT INPUT EMPTY EXPR
    /// # Always allocate new register
    #[inline(always)]
    fn do_expr(&mut self, expr: Expr) -> Result<ExpDesc, DukaIRError> {
        self.do_expr_to(expr, ToReg::New)
    }
    fn get_reg(&mut self, reg: ToReg) -> Result<Reg, DukaIRError> {
        match reg {
            ToReg::Temp => self.allocator.alloc_temp(),
            ToReg::New => self.allocator.alloc(),
            ToReg::To(reg) => {
                self.allocator.ensure_allocated(reg)?;
                Ok(reg)
            }
        }
    }

    /// - reg: target register (if it has, or allocate new one)
    /// - keep_im: whether `ConstValue` should be allocated or not
    fn do_expr_to(&mut self, Node(expr, span): Expr, reg: ToReg) -> Result<ExpDesc, DukaIRError> {
        use NodeKind::*;

        expr.is_user().then_error(|| {
            DukaIRErrorKind::InvalidUserDefined(expr.to_string().into_boxed_str())
        })?;

        expr.is_sugar().then_error(|| {
            DukaIRError::from(DukaIRErrorKind::UnsupportedFeature(expr.to_string().into()))
        })?;

        if matches!(expr, While(..) | ForNumeric(..) | ForGeneric(..)) {
            return Ok(self.gen_loop_of(expr)?);
        }

        Ok(ExpDesc::Single(match expr {
            Empty => {
                let reg = self.get_reg(reg)?;
                self.emit(IR::LoadNil(reg));
                Place::R(reg)
            }
            VarArg => {
                let reg = self.get_reg(reg)?;
                self.emit(IR::VarArg(reg));
                return Ok(ExpDesc::Many(vec![], Some(reg)));
            }
            Literal(cv) => {
                if let ConstValue::Int(val) = cv {
                    Place::I(val)
                } else {
                    let reg = self.get_reg(reg)?;
                    self.load_const_to(cv, reg);
                    Place::R(reg)
                }
            }
            Do(block, _, label) => return self.gen_expr_block(label_name(label.as_ref()), *block),
            Access(path) => {
                if path_has_nilcheck(&path) {
                    self.get_path_nilchecked(*path, reg)?
                } else {
                    self.get_path_to(*path, false, reg)?
                }
            }
            Call(callee, params) => {
                // the tailcall place is already processed
                return self.gen_call_to(*callee, params.to_vec(), false);
            }
            SysCall(sys_call) => {
                let reg = self.get_reg(reg)?;
                self.emit(IR::SysCall(reg, sys_call));
                return Ok(ExpDesc::Many(vec![], Some(reg)));
            }
            Table(fields) => self.do_table_to(reg, fields.to_vec(), false)?,
            Array(items) => {
                self.do_table_to(reg, items.iter().cloned().map(Field::Value).collect(), true)?
            }
            Function(func_body, _) => {
                let mut ir = self.gen_func_block(func_body, false, None, span)?;
                ir.debug_info.all_span = span;
                self.nesteds.push(ir);
                let reg = self.get_reg(reg)?;
                self.emit(IR::Closure(reg, self.nesteds.len() - 1));
                Place::R(reg)
            }
            Unary(expr, un_op) => {
                let ed = self.do_expr(*expr)?;
                let reg = self.get_reg(reg)?;
                let operand_pl = self.take_first(ed)?;
                let operand = self.without_up_val(operand_pl, ToReg::To(reg))?;

                self.emit(IR::Unary(reg, operand, un_op));

                Place::R(reg)
            }
            Binary(le, re, BinOp::Concat) => {
                let le = self.do_expr(*le)?;
                let start = self.take_first_allocated(le)?;

                let mut current = *re;
                let mut exprs = vec![];
                loop {
                    // Take the kind out of `current` WITHOUT destroying it:
                    // `std::mem::take` in the match scrutinee used to empty the
                    // whole expr, so a non-concat operand (`a .. b` with
                    // variables) was pushed as `Empty` and lost.
                    let kind = std::mem::take(&mut current.0);
                    if let NodeKind::Binary(le2, re2, BinOp::Concat) = kind {
                        exprs.push(*le2);
                        current = *re2;
                    } else {
                        current.0 = kind;
                        exprs.push(std::mem::take(&mut current));
                        break;
                    }
                }

                let count = exprs.len();

                // The Concat instruction needs every operand in one consecutive
                // run starting at the left operand's register. That only holds
                // when no live register sits above `start`; otherwise the right
                // operands would clobber it (e.g. `s = s .. "a"` with a local
                // `i` living right after `s`). In that case relocate the left
                // operand above everything live first.
                let left_at_top = self
                    .allocator
                    .get_allocated_regs()
                    .iter()
                    .max()
                    .is_none_or(|m| *m <= start);
                let base = if left_at_top {
                    start
                } else {
                    let fresh = self.allocator.alloc_fresh()?;
                    if fresh != start {
                        self.emit(IR::Move(fresh, start));
                    }
                    fresh
                };

                let ed = self.do_consecutive_from(exprs, base + 1)?;
                let ic = is_consecutive(
                    &self
                        .take_many(ed, count)?
                        .into_iter()
                        .enumerate()
                        .map(|(i, pl)| self.must_allocated_at(pl, ToReg::To(base + i + 1)))
                        .collect::<Result<Vec<_>, _>>()?,
                );
                assert!(ic);

                let reg = self.get_reg(reg)?;
                // `count + 1` total operands: the left operand sits at `base`,
                // the rest at `base + 1..`, so the run includes the left too.
                self.emit(IR::Concat(reg, base, count + 1));

                Place::R(reg)
            }
            Binary(le, re, bin_op) => self.do_binary_to(reg, *le, *re, bin_op)?,
            If(ifs) => self.do_if_to(reg, ifs)?,
            _ => unreachable!(),
        }))
    }

    fn do_binary_to(
        &mut self,
        reg: ToReg,
        le: Expr,
        re: Expr,
        bin_op: BinOp,
    ) -> Result<Place, DukaIRError> {
        let reg = self.get_reg(reg)?;
        if bin_op.is_short() {
            let le = self.do_expr_to(le, ToReg::To(reg))?;
            let lp = self.take_first(le)?;
            self.must_allocated_at(lp, ToReg::To(reg))?;

            let lab = self.labels.new_label(None)?;
            // Test 指令语义: `eval_to_bool(reg) == target` 时跳过下一条(Jump)。
            // and: 左真 → 跳过 Jump → 求右(结果为右);左假 → Jump → 结果为左。
            // or:  左假 → 跳过 Jump → 求右(结果为右);左真 → Jump → 结果为左。
            self.emit(IR::SkipNext(reg, bin_op == BinOp::And));
            self.emit(IR::Jump(lab));

            let re = self.do_expr_to(re, ToReg::To(reg))?;
            let rp = self.take_first(re)?;
            self.must_allocated_at(rp, ToReg::To(reg))?;
            self.emit(IR::Label(lab));
        } else {
            let left = self.do_expr_to(le, ToReg::To(reg))?;
            let left_is_imm = matches!(left, ExpDesc::Single(Place::I(..)));
            // Consume the left operand *now*: codegen requires every `Call` to
            // be followed immediately by its `Take`, so the left call's `Take`
            // must not be deferred until after the right operand is evaluated.
            let left = self.take_first(left)?;

            let right = self.do_expr_to(
                re,
                if left_is_imm {
                    ToReg::To(reg)
                } else {
                    ToReg::Temp
                },
            )?;

            let left = self.without_up_val(left, ToReg::To(reg))?;

            let right = self.take_first(right)?;
            let right = self.without_up_val(right, ToReg::Temp)?;

            // Binary 之后 right 不再被引用
            // 非局部且非目标(左立即数时 right 可能就是 reg)才还槽
            let right_free = match right {
                ValuePlace::R(r) if r != reg && !self.scopes.is_local_reg(r) => Some(r),
                _ => None,
            };
            self.emit(IR::Binary(reg, left, right, bin_op));
            if let Some(r) = right_free {
                self.allocator.free(r);
            }
        }
        Ok(Place::R(reg))
    }

    fn do_if_to(&mut self, reg: ToReg, ifs: If) -> Result<Place, DukaIRError> {
        let (if_, ifelses, else_) = (ifs.0, ifs.1, ifs.2);
        let end = self.labels.new_label(None)?;
        self.gen_skip_next(*(if_.1), true)?;
        let mut lab = self.labels.new_label(None)?;
        self.emit(IR::Jump(lab));
        let ed = self.gen_expr_block(None, *if_.0)?;
        let pl = self.take_first(ed)?;
        self.must_allocated_at(pl, reg)?;
        self.emit(IR::Jump(end));
        for ifelse in ifelses {
            self.emit(IR::Label(lab));

            self.gen_skip_next(*(ifelse.1), true)?;
            lab = self.labels.new_label(None)?;
            self.emit(IR::Jump(lab));

            let ed = self.gen_expr_block(None, *ifelse.0)?;
            let pl = self.take_first(ed)?;
            self.must_allocated_at(pl, reg)?;

            self.emit(IR::Jump(end));
        }
        self.emit(IR::Label(lab));
        let blk = else_.ok_or(DukaIRError::from(DukaIRErrorKind::InvalidAST(
            "No else block found".into(),
        )))?;
        let ed = self.gen_expr_block(None, *blk)?;
        let pl = self.take_first(ed)?;
        self.must_allocated_at(pl, reg)?;
        self.emit(IR::Label(end));
        Ok(Place::R(self.get_reg(reg)?))
    }

    fn do_table_to(
        &mut self,
        reg: ToReg,
        fields: Vec<Field>,
        is_array: bool,
    ) -> Result<Place, DukaIRError> {
        let table = self.get_reg(reg)?;
        if is_array {
            self.emit(IR::NewArray(table));
        } else {
            self.emit(IR::NewTable(table));
        }
        let clean_from = self.allocator.top();
        let mut fields = fields.into_iter();
        while let Some(field) = fields.next() {
            match field {
                Field::KeyValue(k, v, _) => {
                    let k = self.do_expr(k)?;
                    // Consume `k` before evaluating `v`: a `Call` in `k` needs
                    // its `Take` emitted immediately after it.
                    let kpl = self.take_first(k)?;
                    let v = self.do_expr(v)?;

                    let key = self.without_up_val(kpl, ToReg::To(self.allocator.top()))?;
                    let vpl = self.take_first(v)?;
                    let val = self.without_up_val(vpl, ToReg::To(self.allocator.top() + 1))?;

                    self.emit(IR::SetField(TablePlace::R(table), key, val));
                }
                Field::NameValue((n, _), v, _) => {
                    let k = self.constants.push(n.into());
                    let v = self.do_expr_to(v, ToReg::New)?;

                    let pl = self.take_first(v)?;
                    let val = self.without_up_val(pl, ToReg::Temp)?;

                    self.emit(IR::SetField(TablePlace::R(table), ValuePlace::K(k), val));
                }
                Field::Value(v) => {
                    let mut batch = vec![v];
                    while let Some(Field::Value(v)) = fields.next() {
                        batch.push(v);
                    }
                    // 数组项必须从 table+1 起连续布局(嵌套表/数组求值会推高) table与其元素间不得有空洞的地方
                    let exp = self.do_consecutive_from(batch, table + 1)?;
                    let (start, count) = self.take_all(exp)?;
                    assert_eq!(start, table + 1);
                    self.emit(IR::Array(table, count));
                }
            }
        }
        self.allocator.free_many(clean_from..);
        Ok(Place::R(table))
    }

    /// # Never Move An Allocated Variable!
    ///
    #[inline(always)]
    fn gen_move(&mut self, to: Reg, from: Reg) {
        if to != from {
            self.emit(IR::Move(to, from));
            // 只有当 `from` 不是仍在作用域内的局部变量寄存器时才释放:
            // 局部变量的寄存器由作用域持有,若提前归还分配器,后续 alloc
            // 可能复用该寄存器覆盖变量值(如 `a.x = a` 中 RHS 的 a)
            if !self.scopes.is_local_reg(from) && !self.scopes.is_captured(from) {
                self.allocator.free(from);
            }
        }
    }

    fn gen_assign(&mut self, left: LValue, val: ValuePlace) -> Result<(), DukaIRError> {
        match left {
            LValue::Global(env, key) => self.emit(IR::SetField(env, ValuePlace::K(key), val)),
            LValue::SetByKey(tab, key) => self.emit(IR::SetField(tab, ValuePlace::K(key), val)),
            LValue::Local(to) => {
                self.must_allocated_at(val.into(), ToReg::To(to))?;
            }
            LValue::NewLocal(name) => {
                let reg = self.ensure_allocated(val.into(), ToReg::New)?;
                self.scopes.declare_local(&name, reg)?;
            }
            LValue::UpVal(u) => {
                let reg = self.ensure_allocated(val.into(), ToReg::New)?;
                self.emit(IR::SetUpVal(u, reg))
            }
            LValue::SetByIndex(tab, idx) => self.emit(IR::SetField(tab, idx, val)),
        }

        Ok(())
    }

    #[inline]
    fn enter(&mut self, is_func: bool) {
        self.labels.enter(is_func);
        self.scopes.enter(is_func);
        if is_func {
            self.allocator.enter();
        }
    }
    #[inline]
    fn exit_func(&mut self) -> Result<(Box<[UpIndex]>, Box<[LocalName]>), DukaIRError> {
        self.used_reg_count = self.allocator.used_reg_count();
        self.allocator.exit();

        let scope = self.scopes.exit();

        let Scope::Function {
            up_vals, locals, ..
        } = scope
        else {
            unreachable!()
        };

        for (at, to) in self.labels.resolve_and_exit()? {
            self.emit_fixup(at, IR::Jump(to));
        }

        Ok((
            up_vals.into_iter().map(|v| v.1).collect(),
            locals
                .into_iter()
                .map(|(name, reg)| LocalName(reg, name.into_boxed_str()))
                .collect(),
        ))
    }
    #[inline]
    fn exit_block(&mut self) -> Result<(), DukaIRError> {
        if let Some(min) = self.scopes.min_close_reg() {
            self.emit(IR::Close(min));
        }

        let scope = self.scopes.exit();

        if let Scope::Block { locals, .. } = scope {
            for (_, reg) in locals {
                // 被闭包捕获的 local 寄存器必须保留,否则后续 alloc 复用会破坏 open up_value
                if !self.scopes.is_captured(reg) {
                    self.allocator.free(reg);
                }
            }
        }

        for (at, to) in self.labels.resolve_and_exit()? {
            self.emit_fixup(at, IR::Jump(to));
        }

        Ok(())
    }

    fn gen_func_block(
        &mut self,
        body: FuncBody,
        self_call: bool,
        name: Option<String>,
        span: Span,
    ) -> Result<DukaIR, DukaIRError> {
        let has_var_arg = body.has_var_arg();
        let FuncBody(params, _, _, _, blk) = body;
        let Block(stmts) = *blk;
        let mut stmts = stmts.into_vec();
        // 方法定义 `function t:m(a)` 时 self 是隐式第一参数,R0 由调用方传入
        // `...` 不计入定长参数(param_count),由 VarArgPrepare 收集变长部分
        let param_count = params
            .iter()
            .filter(|p| !matches!(p, Param::Var(..)))
            .count()
            + (self_call as usize);

        let mut irg = Self::new(self.config.clone(), self.source_info.clone());
        irg.globals = self.globals.clone();
        std::mem::swap(&mut irg.scopes, &mut self.scopes);
        irg.constants = Constants::default();
        irg.enter(true);

        if self_call {
            let self_reg = irg.allocator.alloc()?;
            irg.scopes.declare_local(cgen::SELF, self_reg)?;
        }
        for param in params {
            match param {
                Param::Named((name, _), _, _) => {
                    let reg = irg.allocator.alloc()?;
                    irg.scopes.declare_local(&name, reg)?; //NOTICE, there already exist values
                }
                _ => break,
            }
        }

        // 尾调用优化只对块尾那条 return 成立,块中间的 return 走 gen_stmt 的普通分支
        let tail_return = matches!(stmts.last(), Some(Node(NodeKind::Return(..), _)))
            .then(|| stmts.pop())
            .flatten();
        irg.gen_stmts(stmts)?;
        if let Some(ret) = tail_return
            && let NodeKind::Return(mut items, ..) = ret.0
        {
            let span = ret.1;
            let start = irg.instructions.len();

            // 尾调用优化仅当 return 的唯一/最后表达式是一个函数调用:
            // `return f()`(单个元素)才走;`return f(), 10` 等必须整体求值。
            if let [Node(NodeKind::Call(callee, params), _)] = items.as_mut() {
                let callee = std::mem::take(callee);
                let params = std::mem::take(params).to_vec();

                if let Some(min) = irg
                    .scopes
                    .min_close_reg_from(irg.scopes.current_func_depth())
                {
                    irg.emit(IR::Close(min));
                }

                let ed = irg.gen_call(*callee, params, true)?;
                let (start_reg, count) = irg.take_all(ed)?;
                irg.emit(IR::Return(start_reg, count));
            } else {
                irg.gen_return(items.into())?;
            }

            let end = irg.instructions.len();
            irg.inst_spans.push((start..end, span));
        } else {
            if let Some(min) = irg
                .scopes
                .min_close_reg_from(irg.scopes.current_func_depth())
            {
                irg.emit(IR::Close(min));
            }

            // 函数体没有显式 return:必须补尾部 Return0
            irg.emit(IR::Return(0, ValueCount::Exact(0)));
        }

        let (up_indexes, local_names) = irg.exit_func()?;
        std::mem::swap(&mut irg.scopes, &mut self.scopes);

        Ok(DukaIR {
            has_var_arg,
            param_count,
            reg_lifetime: RegLifetime {
                count: irg.used_reg_count,
                using: irg.using_regs.into_boxed_slice(),
            },
            nesteds: irg.nesteds.into(),
            instructions: irg.instructions.into(),
            constants: Box::new(irg.constants),
            up_indexes,
            debug_info: Box::new(DebugInfo {
                inst_spans: irg.inst_spans.into(),
                all_span: span,
                debug_name: name.map(|s| s.into_boxed_str()),
                source_name: self.source_info.name.clone(),
                time: current_debug_time(),
                local_names,
            }),
            logic: None,
            label_names: Box::new(irg.labels.into_names()),
        })
    }

    fn gen_expr_block(
        &mut self,
        name: Option<Box<str>>,
        Block(stmts): Block,
    ) -> Result<ExpDesc, DukaIRError> {
        let body_depth = self.scopes.len();
        self.enter(false);

        let arity = max_break_arity(name.as_deref(), &stmts);
        let base = self.allocator.top();
        for slot in base..base + arity {
            self.scopes.declare_local(cgen::EXPR_BLOCK, slot)?;
        }
        if arity > 0 {
            self.allocator.alloc_consecutive_from(base, arity)?.count();
            for slot in base..base + arity {
                self.emit(IR::LoadNil(slot));
            }
        }
        self.expr_blocks.push(ExprBlock {
            base,
            arity,
            name: name.clone(),
        });

        let end = self.labels.new_label(None)?;
        self.labels.new_expr_block(end, name, body_depth);

        for stmt in stmts {
            self.gen_stmt(stmt)?;
        }

        self.emit(IR::Label(end));
        self.labels.exit_loop();
        self.expr_blocks.pop();

        // 没有 break 的块值是 nil:槽位数就是 0,`take_first` 会读到 LoadNil。
        // A block nothing breaks out of is worth nil. `arity` is then 0 and
        // `take_first` reads the nil it loads for an empty `Many`.
        //
        // Read the slots back before leaving: `exit_block` frees them, and a
        // freed slot can go straight back out to the next allocation. Copying
        // them above the block is what the tail return used to do.
        let out = self.allocator.top();
        self.allocator.alloc_consecutive_from(out, arity)?.count();
        for slot in 0..arity {
            self.emit(IR::Move(out + slot, base + slot));
        }
        let exp = ExpDesc::Many((out..out + arity).collect(), None);

        self.exit_block()?;

        Ok(exp)
    }

    /// A loop's `break` slots, mirroring `gen_expr_block`.
    fn gen_loop_block<F>(
        &mut self,
        name: Option<Box<str>>,
        body: &Block,
        emit_loop: F,
    ) -> Result<ExpDesc, DukaIRError>
    where
        F: FnOnce(&mut Self) -> Result<(), DukaIRError>,
    {
        self.enter(false);
        let arity = max_break_arity(name.as_deref(), &body.0);
        let base = self.allocator.top();
        for slot in base..base + arity {
            self.scopes.declare_local(cgen::EXPR_BLOCK, slot)?;
        }
        if arity > 0 {
            self.allocator.alloc_consecutive_from(base, arity)?.count();
            for slot in base..base + arity {
                self.emit(IR::LoadNil(slot));
            }
        }
        self.expr_blocks.push(ExprBlock { base, arity, name });
        emit_loop(self)?;
        self.expr_blocks.pop();

        let out = self.allocator.top();
        self.allocator.alloc_consecutive_from(out, arity)?.count();
        for slot in 0..arity {
            self.emit(IR::Move(out + slot, base + slot));
        }
        let exp = ExpDesc::Many((out..out + arity).collect(), None);
        self.exit_block()?;
        Ok(exp)
    }

    fn gen_loop_of(&mut self, kind: NodeKind) -> Result<ExpDesc, DukaIRError> {
        let (name, body) = match &kind {
            NodeKind::While(_, blk, _, label)
            | NodeKind::ForNumeric(_, _, _, _, blk, label)
            | NodeKind::ForGeneric(_, _, blk, _, label) => {
                (label_name(label.as_ref()), (**blk).clone())
            }
            _ => unreachable!("gen_loop_of called with a non-loop"),
        };
        self.gen_loop_block(name, &body, |this| this.gen_loop_kind(kind))
    }

    fn gen_loop_kind(&mut self, kind: NodeKind) -> Result<(), DukaIRError> {
        match kind {
            NodeKind::While(cond, blk, _, label) => {
                let start = self.labels.new_label(None)?;
                let end = self.labels.new_label(None)?;
                let body_depth = self.scopes.len();
                self.labels
                    .new_loop(start, end, label_name(label.as_ref()), body_depth);
                self.emit(IR::Label(start));
                self.gen_skip_next(*cond, true)?;
                self.emit(IR::Jump(end));
                self.gen_block_scoped(*blk, false)?;
                self.emit(IR::Jump(start));
                self.emit(IR::Label(end));
                self.labels.exit_loop();
            }
            NodeKind::ForGeneric(vars, from, blk, _, label) => {
                const GENERATOR_RESULTS: usize = 3;
                const TFORK_CALL_SLOTS: usize = 3;
                let start = self.labels.new_label(None)?;
                let to_call = self.labels.new_label(None)?;
                let end = self.labels.new_label(None)?;
                let body_depth = self.scopes.len();
                self.labels
                    .new_loop(to_call, end, label_name(label.as_ref()), body_depth);
                let n = vars.len();
                let block_size = GENERATOR_RESULTS + (n + 1).max(TFORK_CALL_SLOTS);
                let a = self.allocator.top();
                let iter = self.do_consecutive_top(from.to_vec())?;
                self.allocator
                    .alloc_consecutive_from(a, block_size)?
                    .count();
                let pl = self.take_many(iter, 1)?.remove(0);
                let reg = self.ensure_allocated(pl, ToReg::New)?;
                if reg != a {
                    self.gen_move(a, reg);
                }
                let locals = vars
                    .into_iter()
                    .enumerate()
                    .map(|(i, var)| match var {
                        Path::Base((name, _)) => Ok::<_, DukaIRError>((name, a + 3 + 1 + i)),
                        _ => Err(DukaIRErrorKind::InvalidAST(
                            format!("Invalid variable name in generic for-loop: {var}").into(),
                        )
                        .into()),
                    })
                    .collect::<Result<Vec<_>, _>>()?;
                self.emit(IR::TForPrep(a, to_call));
                self.emit(IR::Label(start));
                self.gen_block_with_locals(*blk, false, locals)?;
                self.emit(IR::Label(to_call));
                self.emit(IR::TForCall(a, n));
                self.emit(IR::TForLoop(a, start));
                self.emit(IR::Label(end));
                self.labels.exit_loop();
                self.allocator.free_many(a..a + block_size);
            }
            NodeKind::ForNumeric(var, from, limit, step, blk, label) => {
                let to_start = self.labels.new_label(None)?;
                let to_continue = self.labels.new_label(None)?;
                let to_end = self.labels.new_label(None)?;
                let body_depth = self.scopes.len();
                self.labels
                    .new_loop(to_continue, to_end, label_name(label.as_ref()), body_depth);
                let (var_name, var_span) = match var {
                    Path::Base((name, span)) => (name, span),
                    _ => {
                        return Err(DukaIRErrorKind::InvalidAST(
                            "Invalid variable name in numeric for-loop".into(),
                        )
                        .into());
                    }
                };
                let a = self.allocator.top();
                let step_expr = match step {
                    Some(s) => *s,
                    None => Node(NodeKind::Literal(ConstValue::Int(1)), var_span),
                };
                let ctl = self.do_consecutive_from(vec![*from, *limit, step_expr], a)?;
                let mut control = self.take_many(ctl, 3)?;
                let step = self.ensure_allocated(control.pop().unwrap(), ToReg::New)?;
                let end = self.ensure_allocated(control.pop().unwrap(), ToReg::New)?;
                let start = self.ensure_allocated(control.pop().unwrap(), ToReg::New)?;
                self.emit(IR::ForPrep(start, to_end));
                self.emit(IR::Label(to_start));
                self.gen_block_with_locals(*blk, false, vec![(var_name, start)])?;
                self.emit(IR::Label(to_continue));
                self.emit(IR::ForLoop(start, to_start));
                self.emit(IR::Label(to_end));
                self.labels.exit_loop();
                self.allocator
                    .free_many(iter::once(end).chain(iter::once(step)));
            }
            _ => unreachable!("gen_loop_kind called with a non-loop"),
        }
        Ok(())
    }

    /// The `do`-expression a `break` carrying values has to leave them in. A
    /// name cannot just take the innermost: `break ::name::` may sit several
    /// `do`s deep on its way out, and it belongs to the one it names.
    fn expr_block_for(&self, name: Option<&str>) -> Option<(Reg, usize)> {
        let blk = match name {
            None => self.expr_blocks.last()?,
            Some(name) => self
                .expr_blocks
                .iter()
                .rev()
                .find(|b| b.name.as_deref() == Some(name))?,
        };
        Some((blk.base, blk.arity))
    }

    fn ensure_const(&mut self, expr: NodeKind) -> Result<ConstValue, DukaIRError> {
        // A name already declared @const is itself a constant, including when
        // it appears inside an aggregate.
        let mut resolve = |name: &str| match self.scopes.find(name) {
            Some(Place::K(idx)) => self.constants.get(idx).cloned(),
            _ => None,
        };
        crate::analyzer::const_value_in(&Node(expr, Span::EMPTY), &mut resolve)
            .ok_or_else(|| DukaIRError::from(DukaIRErrorKind::NotConstExpr))
    }
    #[inline]
    fn take_first_allocated(&mut self, exp: ExpDesc) -> Result<Reg, DukaIRError> {
        let pl = self.take_first(exp)?;
        self.ensure_allocated(pl, ToReg::New)
    }

    fn gen_skip_next(&mut self, cond: Expr, when: bool) -> Result<(), DukaIRError> {
        let exp = self.do_expr(cond)?;
        let reg = self.take_first_allocated(exp)?;
        self.emit(IR::SkipNext(reg, when));
        self.allocator.free(reg);
        Ok(())
    }

    fn gen_stmt(&mut self, Node(stmt, span): Stmt) -> Result<(), DukaIRError> {
        use NodeKind::*;

        if stmt.is_empty() {
            return Ok(());
        }

        stmt.is_user().then_error(|| {
            DukaIRErrorKind::InvalidUserDefined(stmt.to_string().into_boxed_str())
        })?;

        stmt.is_sugar().then_error(|| {
            DukaIRErrorKind::UnsupportedFeature(stmt.to_string().into_boxed_str())
        })?;

        // a `do` the desugarer invented opens no body, so a `break` written in
        // it leaves whatever encloses the fold rather than the `do`
        let do_is_body = stmt.is_breakable_do();

        match stmt {
            Label(label) => {
                let lab = self.labels.new_label(Some(label.0))?;
                self.emit(IR::Label(lab))
            }
            Goto(to) => {
                let who = self.emit_placeholder();
                self.labels.new_goto(who, to.0);
            }

            If(ifs) => {
                let (if_, ifelses, else_) = (ifs.0, ifs.1, ifs.2);

                let to_end = self.labels.new_label(None)?;

                self.gen_skip_next(*if_.1, true)?;
                let mut lab = self.labels.new_label(None)?;
                self.emit(IR::Jump(lab));

                self.gen_block_scoped(*if_.0, false)?;
                self.emit(IR::Jump(to_end));

                for ifelse in ifelses {
                    self.emit(IR::Label(lab));

                    self.gen_skip_next(*ifelse.1, true)?;
                    lab = self.labels.new_label(None)?;
                    self.emit(IR::Jump(lab));

                    self.gen_block_scoped(*ifelse.0, false)?;
                    self.emit(IR::Jump(to_end));
                }

                self.emit(IR::Label(lab));
                if let Some(blk) = else_ {
                    self.gen_block_scoped(*blk, false)?;
                }

                self.emit(IR::Label(to_end));
            }

            While(cond, blk, banged, label) => {
                let from = self.allocator.top();
                let ed = self.gen_loop_of(NodeKind::While(cond, blk, banged, label))?;
                self.take_none(ed);
                self.allocator.free_many(from..);
            }
            // 注意, 此处vars不包含(bool, ...)的bool, bool仅内部可见, See docs/stdlib.md
            ForGeneric(vars, from, blk, banged, label) => {
                if from.len() != 1 {
                    return Err(DukaIRError::from(DukaIRErrorKind::Custom(
                        "Generic for-loop requires exactly one iterator expression".into(),
                    )));
                }
                let from_reg = self.allocator.top();
                let ed = self.gen_loop_of(NodeKind::ForGeneric(vars, from, blk, banged, label))?;
                self.take_none(ed);
                self.allocator.free_many(from_reg..);
            }
            ForNumeric(var, from, limit, step, blk, label) => {
                let from_reg = self.allocator.top();
                let ed =
                    self.gen_loop_of(NodeKind::ForNumeric(var, from, limit, step, blk, label))?;
                self.take_none(ed);
                self.allocator.free_many(from_reg..);
            }

            Do(blk, _, label) => {
                if !do_is_body {
                    self.gen_block_scoped(*blk, false)?;
                    return Ok(());
                }
                // a `do` written as a statement is the same body as one written
                // as an expression: `break` leaves it either way, and the value
                // it carries is dropped because nothing asked for it
                let from = self.allocator.top();
                let ed = self.gen_expr_block(label_name(label.as_ref()), *blk)?;
                self.take_none(ed);
                self.allocator.free_many(from..);
            }
            FunctionDecl(name, attrs, body, global) => {
                // A declaration is not run. Nothing is created and nothing is
                // bound, so a later read of the name goes where a name that
                // nothing here defines goes: to whatever put it there.
                if has_attr(&attrs, catt::DECLARE) {
                    return Ok(());
                }
                // For `local function`, bind the name to a local register BEFORE
                // generating the body, otherwise the self-recursion inside the
                // body resolves to the global env (`_ENV.f`) and reads nil.
                let name_str = name.to_string();
                let pre_alloc = if global {
                    None
                } else if let Path::Base(..) = name {
                    let reg = self.allocator.alloc()?;
                    self.scopes.declare_local(&name_str, reg)?;
                    Some(reg)
                } else {
                    None
                };

                let ir = self.gen_func_block(*body, name.is_self_call(), Some(name_str), span)?;

                self.nesteds.push(ir);
                let reg = match pre_alloc {
                    Some(r) => r,
                    None => self.allocator.alloc()?,
                };
                self.emit(IR::Closure(reg, self.nesteds.len() - 1));
                let assign_to = self.set_to_path(name, global)?;

                self.gen_assign(assign_to, ValuePlace::R(reg))?;
            }

            Define(attr_names, vals, global, _) => {
                let (attr_names, exprs): (Vec<_>, Vec<_>) = attr_names
                    .into_iter()
                    .zip(vals.into_iter().map(Some).chain(iter::repeat(None)))
                    .map(|((((name, _), attrs, _ty), _), expr)| ((name, attrs), expr))
                    .filter(|((name, attrs), _)| {
                        !has_attr(attrs, catt::DECLARE)
                            && !csugar::IGNOREDS.contains(&name.as_str())
                    })
                    .unzip();

                let (consts, normals): (Vec<_>, Vec<_>) = attr_names
                    .into_iter()
                    .zip(exprs)
                    .partition(|((_, attrs), expr)| has_attr(attrs, catt::CONST) && expr.is_some());

                for ((name, attrs), expr) in consts {
                    let cv = self.ensure_const(expr.unwrap().0)?;

                    if has_attr(&attrs, catt::CLOSE) {
                        return Err(DukaIRErrorKind::CloseConstant(name.into_boxed_str()).into());
                    }

                    self.scopes.declare_const(&name, self.constants.push(cv));
                }

                let (attr_names, exprs): (Vec<_>, Vec<_>) = normals.into_iter().unzip();

                let desc = self.do_consecutive_top(exprs.into_iter().map_while(|i| i).collect())?;
                let mut pls = self.take_many(desc, attr_names.len())?.into_iter();

                for (name, attrs) in attr_names {
                    let pl = pls
                        .next()
                        .map(Ok)
                        .unwrap_or_else(|| /*unreachable*/self.load_nil().map(Place::R))?;

                    let close = has_attr(&attrs, catt::CLOSE);

                    if global {
                        if close {
                            return Err(DukaIRErrorKind::CloseGlobal(name.into_boxed_str()).into());
                        }

                        let left = self.set_to_path(Path::Base((name, Span::EMPTY)), true)?;
                        let val = self.without_up_val(pl, ToReg::New)?;
                        self.gen_assign(left, val)?;
                    } else {
                        let wh = self.ensure_allocated(pl, ToReg::New)?;
                        self.scopes.declare_local(&name, wh)?;

                        if close {
                            self.emit(IR::TBC(wh));
                            self.scopes.declare_close_var(wh);
                        }
                    }
                }
            }
            Assign(names, exprs) => {
                let needs = names.len();
                let mut exprs = exprs.to_vec();
                assert!(needs > 0);

                let lefts = names
                    .into_iter()
                    .map(|path| {
                        // A declared `local`/up_value wins over the default-to-
                        // global policy (`var_default_local = false`): `local x;
                        // x = 1` must still write to the local, otherwise the
                        // write goes to the globals table and the local keeps
                        // its old value forever.
                        if let Path::Base((name, _)) = &path
                            && let Some(pl) = self.scopes.find(name)
                        {
                            match pl {
                                Place::K(_) | Place::I(_) => Err(DukaIRError::from(
                                    DukaIRErrorKind::TryAssignConst(name.clone().into_boxed_str()),
                                )),
                                Place::R(r) => Ok(LValue::Local(r)),
                                Place::U(u) => Ok(LValue::UpVal(u)),
                            }
                        } else {
                            self.set_to_path(path, !self.config.var_default_local)
                        }
                    })
                    .collect::<Result<Vec<_>, _>>()?;
                exprs.truncate(needs);

                fn check_consecutive(lefts: &[LValue]) -> Option<Reg> {
                    let mut iter = lefts.iter();
                    let Some(LValue::Local(start)) = iter.next() else {
                        return None;
                    };
                    iter.all(|i| matches!(i, LValue::Local(r) if *r == start + 1))
                        .then_some(*start)
                }
                let ed = if let Some(start) = check_consecutive(&lefts) {
                    self.do_consecutive_from(exprs, start)?
                } else {
                    self.do_consecutive_top(exprs)?
                };

                let mut vals = self.take_many(ed, needs)?.into_iter();
                for left in lefts {
                    let pl = vals.next().expect("WTF"); // this is unreachable, all work done in take_many
                    let val = self.without_up_val(pl, ToReg::Temp)?;
                    self.gen_assign(left, val)?;
                }
            }
            Break(to, values, _) => {
                // a name reaches past every body between here and its target,
                // an unnamed one takes the innermost
                let named = to.as_ref().map(|n| n.0.as_str());
                let target = match named {
                    None => self.labels.get_break_target(),
                    Some(name) => self.labels.get_break_target_named(name),
                }
                .ok_or_else(|| {
                    DukaIRError::from(DukaIRErrorKind::OutOfLoop(match named {
                        None => "break".into(),
                        Some(name) => format!("break ::{name}::").into_boxed_str(),
                    }))
                })?;
                if !values.is_empty() {
                    let blk = self.expr_block_for(named);
                    let (base, arity) = blk.ok_or_else(|| {
                        DukaIRError::from(DukaIRErrorKind::OutOfLoop("break value".into()))
                    })?;
                    let from = self.allocator.top();
                    let ed = self.do_consecutive_top(values.to_vec())?;
                    let places = self.take_many(ed, arity)?;
                    for (slot, pl) in places.into_iter().enumerate() {
                        let val = self.without_up_val(pl, ToReg::Temp)?;
                        self.must_allocated_at(val.into(), ToReg::To(base + slot))?;
                    }
                    self.allocator.free_many(from..);
                }

                if let Some(min) = self.scopes.min_close_reg_from(target.body_depth) {
                    self.emit(IR::Close(min));
                }

                self.emit(IR::Jump(target.end))
            }
            Continue(to) => {
                let named = to.as_ref().map(|n| n.0.as_str());
                let target = match named {
                    None => self.labels.get_loop_target(),
                    Some(name) => self.labels.get_loop_target_named(name),
                }
                .ok_or_else(|| {
                    DukaIRError::from(DukaIRErrorKind::OutOfLoop(match named {
                        None => "continue".into(),
                        Some(name) => format!("continue ::{name}::").into_boxed_str(),
                    }))
                })?;

                if let Some(min) = self.scopes.min_close_reg_from(target.body_depth) {
                    self.emit(IR::Close(min));
                }

                self.emit(IR::Jump(target.start))
            }
            // `return` leaves the function, so a block or a loop it is written
            // inside has nothing left to do. The span is `gen_stmts`' to push,
            // which is the one every other statement gets.
            Return(items, _) => self.gen_return(items.into_vec())?,
            // a literal statement has no effect to keep and nothing to clean up
            Literal(..) => {}
            Expr(e) => {
                let from = self.allocator.top();
                let ed = self.do_expr(*e)?;
                self.take_none(ed);
                self.allocator.free_many(from..);
            }
            Call(callee, params) => {
                let from = self.allocator.top();
                let ed = self.gen_call(*callee, params.into_vec(), false)?;
                self.take_none(ed);
                self.allocator.free_many(from..);
            }
            s if s.is_typesys() => {}
            _ => {
                unreachable!()
            }
        }

        Ok(())
    }

    fn gen_main(&mut self, blk: Block) -> Result<(Box<[UpIndex]>, Box<[LocalName]>), DukaIRError> {
        let up_indexes = self.gen_block_scoped(blk, true)?;
        self.emit(IR::Return(0, ValueCount::Exact(0))); // ensure
        Ok(up_indexes.expect("WTF"))
    }
}

fn path_has_nilcheck(path: &Path) -> bool {
    match path {
        Path::Chain(_b, PathSuffix::NilCheck(_)) => true,
        Path::Chain(b, _) => path_has_nilcheck(b),
        _ => false,
    }
}

/// The `?` that guards this path's *own* step, i.e. `f?()` / `f?[0]` / `f?.x`.
fn path_ends_with_nilcheck(path: &Path) -> bool {
    matches!(path, Path::Chain(_, PathSuffix::NilCheck(_)))
}

/// `a?:m(...)` -- the receiver's `?` guards the method call itself.
fn path_self_call_is_nilchecked(path: &Path) -> bool {
    match path {
        Path::Chain(parent, PathSuffix::Colon(_)) => path_ends_with_nilcheck(parent),
        _ => false,
    }
}

/// How many value slots a `do`-expression needs for its `break`s.
///
/// Only `break`s belonging to this body count, so the walk stops at anything
/// that opens a body of its own: a loop (whose `break` is its own), and a
/// function (where every `break` is a different function's problem).
/// `do`-expressions in expression position are not reachable from here, an
/// expression cannot hold a `break`.
fn label_name(label: Option<&Name>) -> Option<Box<str>> {
    label.map(|l| l.0.clone().into_boxed_str())
}

/// The widest `break` value count belonging to the `do`-expression called
/// `own`, which is the number of slots it has to hand back a value through.
///
/// `direct` says an unnamed `break` written here still lands in `own` rather
/// than in a body nested inside it. It is false once a loop or a labelled `do`
/// sits in between, and stays false going deeper -- a named one is unaffected,
/// because a name reaches past every body between the jump and its target.
fn max_break_arity(own: Option<&str>, stmts: &[Stmt]) -> usize {
    use NodeKind::*;

    fn walk(own: Option<&str>, stmts: &[Stmt], direct: bool) -> usize {
        fn block(own: Option<&str>, blk: &Block, direct: bool) -> usize {
            walk(own, &blk.0, direct)
        }
        fn clause(own: Option<&str>, clause: &IfClause, direct: bool) -> usize {
            block(own, &clause.0, direct)
        }
        fn mblock(own: Option<&str>, blk: &Option<Box<Block>>, direct: bool) -> usize {
            blk.as_deref().map_or(0, |b| block(own, b, direct))
        }

        stmts
            .iter()
            .map(|Node(stmt, _)| match stmt {
                Break(to, values, _) => match to {
                    None if direct => values.len(),
                    Some(l) if own == Some(l.0.as_str()) => values.len(),
                    _ => 0,
                },
                // one the desugarer invented opens no body, so a `break` inside it
                // still counts for whatever encloses the fold
                Do(blk, ..) if !stmt.is_breakable_do() => block(own, blk, direct),
                // a `do` of this body's own takes its `break`s, whether it was
                // written as a statement or as an expression -- but one naming
                // an outer body still has to reach through it
                Do(blk, ..) => walk(own, &blk.0, false),
                If(ifs) => {
                    // `NodeKind::If` shadows the type name in here
                    let crate::parser::ast::If(head, ifelses, else_) = ifs;
                    clause(own, head, direct)
                        .max(
                            ifelses
                                .iter()
                                .map(|c| clause(own, c, direct))
                                .max()
                                .unwrap_or(0),
                        )
                        .max(mblock(own, else_, direct))
                }
                Match(m) => {
                    m.1.iter()
                        .map(|MatchClause(_, blk)| block(own, blk, direct))
                        .max()
                        .unwrap_or(0)
                        .max(mblock(own, &m.2, direct))
                }
                // a loop takes no `break` value of its own, but a named one
                // aimed past it still counts for whoever it names
                While(_, blk, ..) => block(own, blk, false),
                ForNumeric(_, _, _, _, blk, _) => block(own, blk, false),
                ForGeneric(_, _, blk, ..) => block(own, blk, false),
                Function(..) => 0,
                _ => 0,
            })
            .max()
            .unwrap_or(0)
    }

    // the block being measured is the innermost body here, so a plain `break`
    // is its own; a name only decides which blocks a `break` may reach past
    walk(own, stmts, true)
}

impl IRGenerator {
    /// The globals the analyzer resolved, so a bare assignment to a declared
    /// global writes it instead of introducing a local with the same name.
    pub fn generate_with(
        input: DukaChunk,
        config: DukaIRConfig,
        globals: HashSet<Box<str>>,
    ) -> Result<DukaIR, DukaIRError> {
        let mut generator = Self::new(config, input.source_info);
        generator.globals = globals;
        let (up_indexes, local_names) = generator.gen_main(input.block)?;

        Ok(DukaIR {
            param_count: 0,
            reg_lifetime: RegLifetime {
                count: generator.used_reg_count,
                using: generator.using_regs.into_boxed_slice(),
            },
            has_var_arg: true,
            instructions: generator.instructions.into(),
            nesteds: generator.nesteds.into(),
            constants: Box::new(generator.constants),
            up_indexes,
            debug_info: Box::new(DebugInfo {
                source_name: generator.source_info.name,
                inst_spans: generator.inst_spans.into(),
                all_span: input.span,
                debug_name: Some(cgen::MAIN.into()),
                time: current_debug_time(),
                local_names,
            }),
            logic: Some(input.logic),
            label_names: Box::new(generator.labels.into_names()),
        })
    }
}

impl DukaGenerator<DukaIR> for IRGenerator {
    type InputType = DukaChunk;
    type ConfigType = DukaIRConfig;

    fn generate(input: Self::InputType, config: Self::ConfigType) -> Result<DukaIR, DukaIRError> {
        Self::generate_with(input, config, HashSet::new())
    }
}
