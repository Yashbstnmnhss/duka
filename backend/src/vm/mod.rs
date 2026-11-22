use std::collections::HashMap;
use std::path::PathBuf;
use std::rc::Rc;
use std::{any::TypeId, time::Instant};

#[cfg(feature = "debug")]
use crate::vm::coroutine::DebuggerCell;

use crate::builtin::arg;
#[cfg(feature = "debug")]
use crate::vm::debugger::DebugFrameInfo;
#[cfg(feature = "debug")]
use crate::vm::frame::CallProto;
use crate::{
    DukaVM, builtin,
    errors::{DukaRuntimeError, DukaTraceError},
    instructions::{Address, Bits25},
    value::{
        DukaClosure, DukaProto, RuntimeDukaTable, RuntimeValue, RustClosure, UpValue, UserData,
    },
    vm::{
        coroutine::{
            CoState, Coroutine, CoroutineID, CoroutineStatus, GcFlagCell, InputCell, NativeApi,
            OutputCell, ShadowCell, VmGlobalsHandle,
        },
        frame::CallFrame,
    },
};
use duka_gc::prelude::*;
use duka_gc::{Trace, Tracer};
#[cfg(feature = "debug")]
use duka_shared::ir::LocalName;
use duka_shared::{
    constants::{MetaMethod, csugar, ctype},
    types::ValueCount,
};

#[cfg(feature = "debug")]
pub mod debugger;

pub mod coroutine;
pub mod frame;
pub mod logic;

#[derive(Debug)]
/// Action of a running coroutine
pub enum CoAction {
    /// Return values, coroutine dead
    Return(Address, ValueCount),
    /// Yield and suspend coroutine
    Yield(Address, ValueCount),
    /// Call another coroutine
    Go(CoroutineID, Address, ValueCount, Address),
    /// Create a new coroutine
    Spawn(Address, Address),
    /// Suspend until the given instant, then resume with the values already
    /// written to the stack by the native function that emitted this action.
    Await(Instant),

    /// For breakpoints
    #[cfg(feature = "debug")]
    Break,
}

/// # 协程调度器
/// 管理所有协程及其创建、切换、销毁
#[derive(Debug)]
pub struct Scheduler {
    coroutines: HashMap<CoroutineID, Gc<GcCell<Coroutine>>>, // ID to coroutine
    current: CoroutineID,                                    // current running coroutine
    free_list: Vec<CoroutineID>,                             // IDs of previous dead coroutines
    id_sp: CoroutineID,                                      // the newest ID, not be used yet
    shadow: ShadowCell,                                      // shadow of status of coroutines
    gc_flag: GcFlagCell,                                     // GC request flag
    stdout: Option<OutputCell>, // capture sink for print/print! invocations
    stderr: Option<OutputCell>,
    input: Option<InputCell>,
    globals: Gc<GcCell<RuntimeDukaTable>>,
    module_cache: Gc<GcCell<RuntimeDukaTable>>,
    start_time: Option<Instant>,

    #[cfg(feature = "debug")]
    pub debugger: Option<DebuggerCell>,

    pub vm_globals: VmGlobalsHandle,
}

#[derive(Debug, Clone)]
pub enum Outcome {
    Finished(ValueCount),
    #[cfg(feature = "debug")]
    Paused,
}

impl Scheduler {
    /// ID of the main coroutine
    pub const MAIN_ID: CoroutineID = 0;

    fn gen_id(&mut self) -> CoroutineID {
        self.free_list.pop().unwrap_or_else(|| {
            let id = self.id_sp;
            self.id_sp += 1;
            id
        })
    }

    fn create_main(state: CoState) -> Coroutine {
        Coroutine::new(Self::MAIN_ID, state, None)
    }

    #[cfg(feature = "debug")]
    pub fn with_debugger(&mut self, debugger: Option<DebuggerCell>) {
        self.debugger = debugger
    }

    /// ### This will create an initial coroutine *(main coroutine)* with `id = MAIN_ID`
    pub fn with_main(
        main: CoState,
        heap: &mut Heap,
        globals: Gc<GcCell<RuntimeDukaTable>>,
        module_cache: Gc<GcCell<RuntimeDukaTable>>,
        vm_globals: VmGlobalsHandle,
    ) -> Self {
        let mut coroutines = HashMap::new();
        coroutines.insert(
            Self::MAIN_ID,
            heap.alloc(GcCell::new(Self::create_main(main))),
        );

        let shadow: ShadowCell = Rc::default();
        shadow
            .borrow_mut()
            .insert(Self::MAIN_ID, CoroutineStatus::Ready);

        Self {
            free_list: vec![],
            id_sp: coroutines.len(),
            current: Self::MAIN_ID,
            coroutines,
            shadow,
            gc_flag: Rc::default(),
            stdout: None,
            stderr: None,
            input: None,
            globals,
            module_cache,
            start_time: None,
            vm_globals,

            #[cfg(feature = "debug")]
            debugger: None,
        }
    }

    /// 同步
    fn refresh_shadow(&self) {
        let mut table = self.shadow.borrow_mut();
        table.clear();
        for (id, co) in &self.coroutines {
            table.insert(*id, co.borrow().inner.status);
        }
    }
    #[inline]
    /// 请求GC的标志位
    fn take_gc_request(&mut self) -> bool {
        self.gc_flag.replace(false)
    }
    #[inline]
    /// 设置stdout
    pub fn set_stderr(&mut self, sink: Option<OutputCell>) {
        self.stderr = sink;
    }
    #[inline]
    /// 取出stdout
    pub fn take_stderr(&mut self) -> Option<OutputCell> {
        self.stderr.take()
    }
    #[inline]
    /// 设置stdout
    pub fn set_stdout(&mut self, sink: Option<OutputCell>) {
        self.stdout = sink;
    }
    #[inline]
    /// 取出stdout
    pub fn take_stdout(&mut self) -> Option<OutputCell> {
        self.stdout.take()
    }
    #[inline]
    pub fn set_input(&mut self, cell: Option<InputCell>) {
        self.input = cell;
    }
    #[inline]
    pub fn take_input(&mut self) -> Option<InputCell> {
        self.input.take()
    }
    /// 执行GC
    fn collect_gc(&mut self, heap: &mut Heap) -> Result<(), DukaRuntimeError> {
        let mut candidates = HashMap::new();
        let mut swept = vec![];
        let mut finalizers = vec![];
        heap.collect_with_finalizer_roots(
            &[&*self as &dyn Trace],
            |ptr, type_id, tracer| {
                let finalizer = if type_id == TypeId::of::<GcCell<RuntimeDukaTable>>() {
                    let cell = unsafe { &*(ptr as *const GcCell<RuntimeDukaTable>) };
                    let table = unsafe { cell.get() };
                    let Some(metatable) = table.metatable else {
                        return;
                    };
                    let Some(finalizer) = metatable
                        .borrow_mut()
                        .inner
                        .get_mut(&RuntimeValue::from_short_str_unsafe(MetaMethod::Gc.name()))
                        .cloned()
                    else {
                        return;
                    };
                    finalizer
                } else if type_id == TypeId::of::<GcCell<UserData>>() {
                    let cell = unsafe { &*(ptr as *const GcCell<UserData>) };
                    let data = unsafe { cell.get() };
                    let Some(metatable) = data.metatable else {
                        return;
                    };
                    let Some(finalizer) = metatable
                        .borrow_mut()
                        .inner
                        .get_mut(&RuntimeValue::from_short_str_unsafe(MetaMethod::Gc.name()))
                        .cloned()
                    else {
                        return;
                    };
                    finalizer
                } else {
                    return;
                };
                if finalizer.is_function() {
                    finalizer.trace(tracer);
                    candidates.insert(ptr as usize, finalizer);
                }
            },
            |ptr, _| swept.push(ptr as usize),
        );
        for ptr in swept {
            if let Some(finalizer) = candidates.remove(&ptr) {
                finalizers.push(finalizer);
            }
        }

        if finalizers.is_empty() {
            return Ok(());
        }
        let mut api = NativeApi::default();
        let mut co = self.current_mut();
        for finalizer in finalizers {
            co.inner.append_stack(finalizer)?;
            co.call(heap, &mut api, 0, 1u8.into(), 0u8.into(), false)?;
        }
        Ok(())
    }

    /// Create a coroutine and switch to it, returning its ID
    #[inline]
    pub fn create_switch(&mut self, state: CoState, heap: &mut Heap) -> CoroutineID {
        let id = self.create(state, heap);
        self.switch(id);
        id
    }

    /// ### Create a coroutine with its CoState, returning its ID
    pub fn create(&mut self, state: CoState, heap: &mut Heap) -> CoroutineID {
        let id = self.gen_id();
        let cor = Coroutine::new(id, state, Some(self.current));
        self.coroutines.insert(id, heap.alloc(GcCell::new(cor)));
        id
    }

    pub fn destroy(&mut self, id: CoroutineID) {
        if self.coroutines.remove(&id).is_some() {
            self.free_list.push(id);
        }
    }

    /// ### main loop
    pub fn run(&mut self, heap: &mut Heap) -> Result<Outcome, DukaTraceError> {
        use CoAction::*;

        if self.start_time.is_none() && cfg!(not(target_arch = "wasm32")) {
            self.start_time = Some(Instant::now())
        }

        Ok(Outcome::Finished(loop {
            self.refresh_shadow();
            if self.take_gc_request() {
                self.collect_gc(heap).map_err(|kind| DukaTraceError {
                    kind,
                    trace: self.current_mut().inner.create_trace(),
                })?;
                continue;
            }
            let mut api = NativeApi::with_runtime(
                self.shadow.clone(),
                self.gc_flag.clone(),
                self.stdout.clone(),
                self.stderr.clone(),
                Some(self.globals),
                Some(self.module_cache),
                self.input.clone(),
                self.start_time,
                Some(self.vm_globals.clone()),
            );

            #[cfg(feature = "debug")]
            api.with_debugger(self.debugger.clone());

            let executed = self.current_mut().inner.execute(heap, &mut api, None);
            let action = match executed {
                Ok(a) => a,
                Err(kind) => {
                    #[cfg(feature = "debug")]
                    {
                        if let Some(d) = &self.debugger
                            && d.borrow().break_on_error
                        {
                            let mut d = d.borrow_mut();
                            d.paused_frames = self.current().inner.create_debug_frames();
                            d.paused_on_error = true;
                            d.last_pause_span = d.paused_frames.last().and_then(|f| f.pc_span);
                            // TODO: pass kind
                            return Ok(Outcome::Paused);
                        }
                    }

                    if self.is_main() {
                        let trace = self.current_mut().inner.create_trace();
                        return Err(DukaTraceError { kind, trace });
                    } else {
                        let id = self.current;
                        let ret = self.current().inner.ret_slot as usize;

                        self.switch_parent();
                        // See docs/stdlib.md
                        self.write_back(ret, arg::err(heap, kind));

                        self.destroy(id);
                        continue;
                    }
                }
            };
            match action {
                #[cfg(feature = "debug")]
                Break => return Ok(Outcome::Paused),

                Return(from, return_count) => {
                    if self.is_main() {
                        self.main_mut().inner.status = CoroutineStatus::Ready;
                        break return_count;
                    }
                    let id = self.current;
                    let ret = self.current().inner.ret_slot as usize;

                    let mut results = vec![RuntimeValue::Bool(true)];
                    results.extend(
                        self.current_mut()
                            .inner
                            .take_stack_from(from as usize, return_count.clone()),
                    );

                    self.switch_parent();
                    self.write_back(ret, results);

                    self.destroy(id);
                }
                Yield(from, yield_count) => {
                    if self.is_main() {
                        self.main_mut().inner.status = CoroutineStatus::Suspended;
                        break yield_count;
                    }
                    let ret = self.current().inner.ret_slot as usize;

                    let mut yielded = self
                        .current_mut()
                        .inner
                        .take_stack_from(from as usize, yield_count.clone());
                    yielded.insert(0, RuntimeValue::Bool(true));

                    self.switch_parent();
                    self.write_back(ret, yielded);
                }
                Go(co, from, params_count, ret_slot) => {
                    let params = self
                        .current_mut()
                        .inner
                        .take_stack_from(from as usize, params_count);
                    let resume = self
                        .coroutines
                        .get(&co)
                        .and_then(|c| c.borrow_mut().inner.resume_slot.take());
                    if let Some(slot) = resume {
                        let mut target = self.coroutines[&co].borrow_mut();
                        for (i, v) in params.into_iter().enumerate() {
                            target.inner.set_stack(slot as usize + i, v).ok();
                        }
                    } else {
                        self.coroutines[&co].borrow_mut().inner.stack.extend(params);
                    }
                    if let Some(target) = self.coroutines.get_mut(&co) {
                        target.borrow_mut().inner.ret_slot = ret_slot;
                    }
                    self.switch(co);
                }
                Spawn(ad, from) => {
                    let closure = match self.current().inner.get_stack(from as usize) {
                        Ok(RuntimeValue::UserFunc(c)) => *c,
                        Ok(other) => {
                            return Err(DukaTraceError {
                                kind: DukaRuntimeError::ExpectedType(
                                    ctype::CLO,
                                    other.type_name_of(),
                                ),
                                trace: self.current_mut().inner.create_trace(),
                            });
                        }
                        Err(kind) => {
                            return Err(DukaTraceError {
                                kind,
                                trace: self.current_mut().inner.create_trace(),
                            });
                        }
                    };
                    let id = self.create(CoState::with_closure(closure), heap);
                    self.current_mut()
                        .inner
                        .set_stack(ad as usize, RuntimeValue::Coroutine(id))
                        .map_err(|kind| DukaTraceError {
                            kind,
                            trace: self.current_mut().inner.create_trace(),
                        })?;
                }
                Await(deadline) => {
                    let now = Instant::now();
                    if deadline > now {
                        std::thread::sleep(deadline - now);
                    }
                }
            }
        }))
    }

    #[cfg_attr(not(feature = "debug"), inline(always))]
    pub fn go(&mut self, heap: &mut Heap) -> Result<ValueCount, DukaTraceError> {
        #[cfg(feature = "debug")]
        loop {
            match self.run(heap)? {
                Outcome::Finished(f) => break Ok(f),
                Outcome::Paused => {
                    if let Some(d) = &self.debugger {
                        let mut d = d.borrow_mut();
                        if d.mode.is_none() {
                            use crate::vm::debugger::DebugAction;
                            let depth = d.paused_frames.len();
                            d.set_action(DebugAction::StepIn, depth);
                        }
                    }
                }
            }
        }
        #[cfg(not(feature = "debug"))]
        match self.run(heap)? {
            Outcome::Finished(f) => Ok(f),
        }
    }

    #[inline]
    pub fn switch(&mut self, to: CoroutineID) {
        if self.current == to {
            return;
        }
        if to < self.coroutines.len() && !self.free_list.contains(&to) {
            self.current_mut().inner.status = CoroutineStatus::Suspended;
            self.current = to;
            self.current_mut().inner.status = CoroutineStatus::Running;
        }
    }

    #[inline(always)]
    const fn is_main(&self) -> bool {
        self.current == Self::MAIN_ID
    }

    /// ### switch to the main coroutine
    #[inline(always)]
    pub fn switch_parent(&mut self) {
        let parent = self.current().parent;
        self.switch(parent.unwrap_or(Self::MAIN_ID));
    }

    #[inline]
    pub fn main(&self) -> GcCellRef<'_, Coroutine> {
        self.coroutines
            .get(&Self::MAIN_ID)
            .expect("NO MAIN COROUTINE")
            .borrow()
    }
    #[inline]
    pub fn main_mut(&self) -> GcCellRefMut<'_, Coroutine> {
        self.coroutines
            .get(&Self::MAIN_ID)
            .expect("NO MAIN COROUTINE")
            .borrow_mut()
    }

    #[inline]
    pub fn current(&self) -> GcCellRef<'_, Coroutine> {
        self.coroutines
            .get(&self.current)
            .expect("NO CURRENT COROUTINE")
            .borrow()
    }
    #[inline]
    pub fn current_mut(&self) -> GcCellRefMut<'_, Coroutine> {
        self.coroutines
            .get(&self.current)
            .expect("NO CURRENT COROUTINE")
            .borrow_mut()
    }

    fn write_back(&mut self, slot: usize, values: Vec<RuntimeValue>) {
        let mut cur = self.current_mut();
        for (i, v) in values.into_iter().enumerate() {
            let _ = cur.inner.set_stack(slot + i, v);
        }
    }
}

#[cfg(feature = "debug")]
impl Scheduler {
    pub fn inspect_params(&self, frame: &DebugFrameInfo) -> Vec<(Box<str>, RuntimeValue)> {
        let inner = &self.current().inner;
        let Some(cf) = inner
            .frames
            .get(inner.frames.len().saturating_sub(1 + frame.depth))
        else {
            return vec![];
        };
        let closure = match &cf.proto {
            CallProto::Main { proto, .. } | CallProto::Call { proto, .. } => proto,
        };
        let local_names = &closure.func.debug_info.local_names;

        let n = frame.narg.min(frame.param_count);
        (0..n)
            .filter_map(|reg| {
                let name = local_names
                    .iter()
                    .find(|LocalName(r, _)| *r == reg)
                    .map(|LocalName(_, n)| n.clone())
                    .unwrap_or_else(|| format!("arg({reg})").into_boxed_str());
                inner.stack.get(frame.base + reg).map(|v| (name, *v))
            })
            .collect()
    }

    pub fn inspect_locals(&self, frame: &DebugFrameInfo) -> Vec<(Box<str>, RuntimeValue)> {
        let inner = &self.current().inner;
        let Some(cf) = inner
            .frames
            .get(inner.frames.len().saturating_sub(1 + frame.depth))
        else {
            return vec![];
        };
        let closure = match &cf.proto {
            CallProto::Main { proto, .. } | CallProto::Call { proto, .. } => proto,
        };
        let func = &closure.func;
        func.debug_info
            .local_names
            .iter()
            .filter(|LocalName(reg, _)| *reg >= frame.param_count) // skip parameters
            .filter_map(|LocalName(reg, name)| {
                inner
                    .stack
                    .get(frame.base + reg)
                    .map(|v| (name.clone(), *v))
            })
            .collect()
    }
}

#[derive(Debug, Clone)]
pub struct VMContext {
    globals: Gc<GcCell<RuntimeDukaTable>>,
}
impl VMContext {
    pub fn new(heap: &mut Heap) -> Self {
        Self {
            globals: heap.alloc(GcCell::new(RuntimeDukaTable::new(0))),
        }
    }
    pub fn register_func(&mut self, heap: &mut Heap, name: impl Into<String>, func: RustClosure) {
        let val = RuntimeValue::NativeFunc(heap.alloc(GcCell::new(func)));
        self.register_value(heap, name, val);
    }
    pub fn register_table(
        &mut self,
        heap: &mut Heap,
        name: impl Into<String>,
        table: RuntimeDukaTable,
    ) {
        let val = RuntimeValue::Table(heap.alloc(GcCell::new(table)));
        self.register_value(heap, name, val);
    }
    pub fn register_value(&mut self, heap: &mut Heap, name: impl Into<String>, val: RuntimeValue) {
        self.globals.borrow_mut().set_by_key(heap, name.into(), val);
    }
}

impl Trace for VMContext {
    fn trace(&self, tracer: &mut Tracer) {
        self.globals.trace(tracer);
    }
}

/// Duka's virtual machine
#[derive(Debug)]
pub struct VM {
    vm_ctx: VMContext,
    pub scheduler: Scheduler,
    pub heap: Heap,
    pub vm_state: VmGlobalsHandle,
}

impl VM {
    pub fn new(heap: Heap) -> Self {
        Self::with_vm_globals(heap, builtin::require::default_vm_globals())
    }

    pub fn with_vm_globals(mut heap: Heap, vm_state: VmGlobalsHandle) -> Self {
        let mut vm_globals = VMContext::new(&mut heap);

        builtin::register_all(&mut heap, &mut vm_globals);

        vm_globals.register_func(
            &mut heap,
            csugar::TYPE_IS_TABLE_ARRAY,
            RustClosure::returning::<1, _>(|sv, _h, _n| {
                let val = sv.get_stack(1)?;
                sv.set_stack(
                    1,
                    RuntimeValue::Bool(matches!(
                        val,
                        RuntimeValue::Table(..) | RuntimeValue::Array(..)
                    )),
                )?;
                Ok(())
            }),
        );
        vm_globals.register_func(
            &mut heap,
            csugar::TYPE_IS_TABLE,
            RustClosure::returning::<1, _>(|sv, _h, _n| {
                let val = sv.get_stack(1)?;
                sv.set_stack(
                    1,
                    RuntimeValue::Bool(matches!(val, RuntimeValue::Table(..))),
                )?;
                Ok(())
            }),
        );

        let module_cache = heap.alloc(GcCell::new(RuntimeDukaTable::new(0)));
        let scheduler = Scheduler::with_main(
            CoState::new_unsafe(None),
            &mut heap,
            vm_globals.globals,
            module_cache,
            vm_state.clone(),
        );

        Self {
            vm_ctx: vm_globals,
            scheduler,
            heap,
            vm_state,
        }
    }
}

impl VM {
    /// 执行 GC
    ///
    /// 会调用所有有元方法的 Table 的 finalizer(__gc, __close)
    pub fn collect_gc(&mut self) -> Result<(), DukaRuntimeError> {
        self.scheduler.collect_gc(&mut self.heap)
    }

    #[inline(always)]
    fn collect_if_need(&mut self) -> Result<(), DukaRuntimeError> {
        if self.heap.should_collect() {
            self.collect_gc()?;
        }
        Ok(())
    }

    pub fn main_coroutine(&self) -> GcCellRef<'_, Coroutine> {
        self.scheduler.main()
    }
    pub fn main_coroutine_mut(&self) -> GcCellRefMut<'_, Coroutine> {
        self.scheduler.main_mut()
    }

    pub fn set_stderr(&mut self, sink: Option<OutputCell>) {
        self.scheduler.set_stderr(sink);
    }
    pub fn take_stderr(&mut self) -> Option<OutputCell> {
        self.scheduler.take_stderr()
    }
    /// 当存在output cell时 将不会直接print, 而会写入此Cell中
    pub fn set_stdout(&mut self, sink: Option<OutputCell>) {
        self.scheduler.set_stdout(sink);
    }
    pub fn take_stdout(&mut self) -> Option<OutputCell> {
        self.scheduler.take_stdout()
    }

    pub fn set_input(&mut self, cell: Option<InputCell>) {
        self.scheduler.set_input(cell);
    }
    pub fn take_input(&mut self) -> Option<InputCell> {
        self.scheduler.take_input()
    }

    pub fn set_main_args(&mut self, args: &[RuntimeValue]) {
        self.main_coroutine_mut()
            .inner
            .stack
            .extend_from_slice(args);
    }

    /// Start from here
    pub fn set_entry_path(&mut self, path: PathBuf) {
        self.main_coroutine_mut().inner.push_module_path(path);
    }

    #[inline]
    fn go(&mut self) -> Result<ValueCount, DukaTraceError> {
        self.collect_if_need().map_err(|kind| DukaTraceError {
            kind,
            trace: Default::default(),
        })?;

        let res = self.scheduler.go(&mut self.heap)?;
        self.collect_if_need().map_err(|kind| DukaTraceError {
            kind,
            trace: Default::default(),
        })?;

        Ok(res)
    }

    pub fn take_stack(&mut self, at: usize) -> Result<RuntimeValue, DukaRuntimeError> {
        self.main_coroutine_mut().inner.take_stack(at)
    }
    pub fn stack_size(&self) -> usize {
        self.main_coroutine().inner.stack.len()
    }

    pub fn reset_main(&mut self) -> Result<(), DukaRuntimeError> {
        self.main_coroutine_mut().reset();
        self.scheduler.start_time = None;
        self.collect_gc()
    }

    /// Run a proto immediate, take its results or error
    pub fn run_take<const C: usize>(
        proto: &DukaProto,
    ) -> Result<[RuntimeValue; C], DukaTraceError> {
        let mut vm = Self::new(Heap::new());
        let count = vm.execute(proto)?;
        let mut main = vm.main_coroutine_mut();
        let mut state = std::mem::take(&mut main.inner);
        let mut iter = state
            .take_stack_many(0, count)
            .map_err(|kind| DukaTraceError {
                kind,
                trace: Default::default(),
            })?
            .into_iter()
            .chain(std::iter::repeat(RuntimeValue::default()));
        Ok(std::array::from_fn(|_| iter.next().unwrap()))
    }
    pub fn run(proto: &DukaProto) -> Result<Box<[RuntimeValue]>, DukaTraceError> {
        Self::run_from(proto, None, None)
    }

    /// Run with the file the entry chunk was read from, which is what a relative
    /// `require` in it resolves against, and with the VM's per-VM state.
    pub fn run_from(
        proto: &DukaProto,
        entry: Option<PathBuf>,
        vm_state: Option<VmGlobalsHandle>,
    ) -> Result<Box<[RuntimeValue]>, DukaTraceError> {
        let mut vm = match vm_state {
            Some(state) => Self::with_vm_globals(Heap::new(), state),
            None => Self::new(Heap::new()),
        };
        if let Some(entry) = entry {
            vm.set_entry_path(entry);
        }
        let count = vm.execute(proto)?;
        let values = {
            let mut main = vm.main_coroutine_mut();
            let mut state = std::mem::take(&mut main.inner);
            state
                .take_stack_many(0, count)
                .map_err(|kind| DukaTraceError {
                    kind,
                    trace: Default::default(),
                })
        }?;
        // the results point into the heap, so it has to outlive them
        std::mem::forget(vm);
        Ok(values)
    }

    pub fn set_global(&mut self, key: impl Into<String>, value: impl Into<RuntimeValue>) {
        self.vm_ctx.globals.borrow_mut().set(
            RuntimeValue::from_string(&mut self.heap, key.into()),
            value.into(),
        );
    }
}

impl Trace for Scheduler {
    fn trace(&self, tracer: &mut Tracer) {
        for c in self.coroutines.values() {
            tracer.mark(c);
        }
        self.globals.trace(tracer);
        self.module_cache.trace(tracer);
    }
}

impl DukaVM for VM {
    type OkType = ValueCount;

    fn execute(&mut self, proto: &DukaProto) -> Result<ValueCount, DukaTraceError> {
        self.prepare_main(proto);
        match self.go() {
            Ok(count) => Ok(count),
            // VM can be reused after errors, e.g. by the sequential REPL.
            Err(e) => {
                self.scheduler.main_mut().inner.reset();
                Err(e)
            }
        }
    }
}

impl VM {
    /// Push the entry closure of `proto` onto the main coroutine, which is
    /// everything [`DukaVM::execute`] does before handing over to the
    /// scheduler.
    fn prepare_main(&mut self, proto: &DukaProto) {
        let proto_gc = self.heap.alloc(proto.clone());
        // the _ENV
        let closure = DukaClosure::from_proto(proto_gc).set_up_value(
            &mut self.heap,
            UpValue::Closed(RuntimeValue::Table(self.vm_ctx.globals)),
        );
        let closure_gc = self.heap.alloc(closure);

        self.scheduler
            .main_mut()
            .push_frame(CallFrame::main(closure_gc));
        let stack_len = self.scheduler.main().inner.stack.len();
        self.scheduler
            .main_mut()
            .inner
            .frames
            .last_mut()
            .unwrap()
            .narg = stack_len;
    }

    /// One scheduler quantum after the usual entry setup, returning
    /// [`Outcome::Paused`] instead of stepping through it, so a host that
    /// attached a [`DebuggerCell`](crate::vm::coroutine::DebuggerCell) talks to
    /// its [`crate::vm::debugger::Debugger`] between `Scheduler::run` calls.
    #[cfg(feature = "debug")]
    pub fn execute_debug(&mut self, proto: &DukaProto) -> Result<Outcome, DukaTraceError> {
        self.prepare_main(proto);
        self.scheduler.run(&mut self.heap)
    }
}

#[cfg(test)]
mod gc_tests {
    use super::*;
    use crate::value::HeapString;
    use std::cell::Cell;
    use std::rc::Rc;

    #[test]
    fn finalizer_function_and_captures_survive_collection() {
        let mut heap = Heap::new();
        let globals = heap.alloc(GcCell::new(RuntimeDukaTable::new(0)));
        let module_cache = heap.alloc(GcCell::new(RuntimeDukaTable::new(0)));
        let vm_globals = Rc::new(std::cell::RefCell::new(
            crate::vm::coroutine::VmGlobals::default(),
        ));
        let mut scheduler = Scheduler::with_main(
            CoState::new_unsafe(None),
            &mut heap,
            globals,
            module_cache,
            vm_globals,
        );
        // A `Call` frame needs the callee's closure; build a minimal one so
        // this dummy frame is only shaped (base/wanted), never executed.
        let proto = DukaProto {
            up_indexes: Box::default(),
            constants: Box::default(),
            runtime_constants: std::cell::RefCell::new(None),
            instructions: Box::default(),
            nested_protos: Box::default(),
            has_var_arg: false,
            param_count: 0,
            used_reg_count: 5,
            debug_info: Box::new(duka_shared::types::DebugInfo::default()),
            logic: None,
        };
        let proto_gc = heap.alloc(proto);
        let dummy_proto = heap.alloc(DukaClosure::from_proto(proto_gc));
        scheduler
            .main_mut()
            .inner
            .push_frame(CallFrame::call(0, 0, dummy_proto, 0));

        let finalized = Rc::new(Cell::new(0));
        let finalized_by_callback = finalized.clone();
        let captured_string = heap.alloc(HeapString("retained".to_owned()));
        let finalizer = heap.alloc(GcCell::new(RustClosure::returns_with_captures(
            move |_, _, _| {
                assert_eq!(captured_string.0, "retained");
                finalized_by_callback.set(finalized_by_callback.get() + 1);
                Ok(ValueCount::Exact(0))
            },
            vec![RuntimeValue::LongString(captured_string)],
            None,
        )));

        let metatable = heap.alloc(GcCell::new(RuntimeDukaTable::new(1)));
        metatable.borrow_mut().inner.insert(
            RuntimeValue::from_short_str_unsafe(MetaMethod::Gc.name()),
            RuntimeValue::NativeFunc(finalizer),
        );
        let object = heap.alloc(GcCell::new(RuntimeDukaTable::new(0)));
        object.borrow_mut().metatable = Some(metatable);

        scheduler.collect_gc(&mut heap).unwrap();

        assert_eq!(finalized.get(), 1);
    }
}
