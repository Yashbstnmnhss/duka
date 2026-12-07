use serde::{Deserialize, Serialize};
use std::{
    collections::{HashMap, HashSet, VecDeque},
    fmt::Display,
    hash::Hash,
    iter::Fuse,
    sync::Arc,
};
use unicode_ident::{is_xid_continue, is_xid_start};

use crate::{
    attributes::Attributes,
    dtype::{EnumId, Immutability, ObjectId, Type},
    errors::Span,
    value::ConstValue,
};

#[cfg(test)]
mod span_index_tests {
    use super::*;
    use crate::errors::Position;

    fn at(n: u32) -> Span {
        let pos = Position {
            line: 1,
            column: n,
            at_char: n,
        };
        Span {
            start: pos,
            end: Position {
                line: 1,
                column: n + 2,
                at_char: n + 2,
            },
        }
    }

    #[test]
    fn a_span_inside_a_declaration_finds_it() {
        let mut table = SymbolTable::with_global();
        table.declare_variable("x", at(10), false);
        assert!(table.symbol_at_span(at(10)).is_some());
        assert_eq!(table.symbol_at_span(at(10)).unwrap().id, 0);
        let inside = Span {
            start: Position {
                line: 1,
                column: 11,
                at_char: 11,
            },
            end: Position {
                line: 1,
                column: 12,
                at_char: 12,
            },
        };
        assert_eq!(table.symbol_at_span(inside).unwrap().id, 0);
    }

    #[test]
    fn a_backfill_at_an_unrelated_span_writes_nothing() {
        let mut table = SymbolTable::with_global();
        table.declare_variable("a", at(10), false);
        table.declare_variable("b", at(100), false);
        table.set_type_at_span(at(50), "int".into());
        assert_eq!(table.symbol_at_span(at(10)).unwrap().ty_display, None);
        assert_eq!(table.symbol_at_span(at(100)).unwrap().ty_display, None);
    }
}

#[derive(Debug, Clone, Default)]
pub struct DynBitSet {
    inner: Vec<usize>,
    len: usize,
}
impl PartialEq for DynBitSet {
    fn eq(&self, other: &Self) -> bool {
        if self.len != other.len {
            return false;
        };
        if self.is_empty() {
            return true;
        }
        let n = Self::to_idx(self.len - 1) + 1;
        self.inner[..n] == other.inner[..n]
    }
}
impl DynBitSet {
    pub fn new() -> Self {
        Self {
            inner: vec![],
            len: 0,
        }
    }
    /// 在inner中的哪个usize
    #[inline]
    const fn to_idx(at: usize) -> usize {
        at / (usize::BITS as usize)
    }
    /// 每个usize中的位的位置
    #[inline]
    const fn to_pos(at: usize) -> usize {
        at % (usize::BITS as usize)
    }

    #[inline]
    pub fn len(&self) -> usize {
        self.len
    }
    #[inline]
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    pub fn flip(&mut self, at: usize) {
        if let Some(v) = self.get(at) {
            self.write(at, !v);
        }
    }

    pub fn last(&self) -> Option<bool> {
        self.get(self.len.checked_sub(1)?)
    }
    #[inline]
    pub fn pop(&mut self) -> Option<bool> {
        if self.is_empty() {
            return None;
        }
        let at = self.len;
        let v = self.read(at);
        self.write(at, false);
        self.len -= 1;
        Some(v)
    }
    #[inline]
    pub fn push(&mut self, val: bool) {
        let at = self.len;
        self.write(at, val);
        self.len += 1;
    }
    pub fn get(&self, at: usize) -> Option<bool> {
        if at >= self.len {
            return None;
        }
        Some(self.read(at))
    }
    pub fn set(&mut self, at: usize, val: bool) {
        self.write(at, val);
        if at >= self.len {
            self.len = at + 1;
        }
    }

    #[inline]
    fn read(&self, at: usize) -> bool {
        let idx = Self::to_idx(at);
        let pos = Self::to_pos(at);
        (self.inner[idx] >> pos) & 1 != 0
    }

    #[inline]
    fn write(&mut self, at: usize, val: bool) {
        let idx = Self::to_idx(at);
        if idx >= self.inner.len() {
            self.inner.resize(idx + 1, 0);
        }
        let pos = Self::to_pos(at);
        let mask = 1usize << pos;
        if val {
            self.inner[idx] |= mask;
        } else {
            self.inner[idx] &= !mask;
        }
    }
}

/// Restorable fixed-length vector
#[derive(Debug, Clone, PartialEq)]
pub struct FixedRestore<T: PartialEq + Clone> {
    inner: Vec<T>,
    log: Vec<(usize, T)>,
}
impl<T: PartialEq + Clone + Default> FixedRestore<T> {
    pub fn new(len: usize) -> Self {
        Self {
            inner: vec![T::default(); len],
            log: vec![],
        }
    }
    pub fn as_slice(&self) -> &[T] {
        &self.inner
    }
    pub fn into_vec(self) -> Vec<T> {
        self.inner
    }
    pub fn point(&self) -> usize {
        self.log.len()
    }
    pub fn get(&self, at: usize) -> Option<&T> {
        self.inner.get(at)
    }
    pub fn set(&mut self, at: usize, val: T) -> bool {
        if at >= self.inner.len() {
            false
        } else {
            let old = std::mem::take(self.inner.get_mut(at).unwrap());
            self.inner[at] = val;
            self.log.push((at, old));
            true
        }
    }
    pub fn restore(&mut self, len: usize) -> bool {
        if len > self.log.len() {
            return false;
        }
        for (at, old) in self.log.drain(len..) {
            self.inner[at] = old;
        }
        true
    }
}

/// Unique vector
/// keeps insertion order and refuses duplicates, `push` hands back the index
/// the value already sits at instead of adding it a second time
///
/// ```
/// use duka_shared::utils::UniqueVec;
///
/// let mut names = UniqueVec::new();
/// assert_eq!(names.push("a"), 0);
/// assert_eq!(names.push("b"), 1);
/// assert_eq!(names.push("a"), 0);
///
/// assert_eq!(names.len(), 2);
/// assert_eq!(names.has(&"b"), Some(1));
/// assert_eq!(names.get(1), Some(&"b"));
/// assert_eq!(names.to_slice(), ["a", "b"]);
/// ```
#[derive(Debug, Clone, PartialEq)]
pub struct UniqueVec<T: Hash + Eq + Clone>(Vec<T>, HashMap<T, usize>);
impl<T: Hash + Eq + Clone> Default for UniqueVec<T> {
    fn default() -> Self {
        Self::new()
    }
}
impl<T: Hash + Eq + Clone + Serialize> Serialize for UniqueVec<T> {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: serde::Serializer,
    {
        self.0.serialize(serializer)
    }
}
impl<'de, T: Hash + Eq + Clone + Deserialize<'de>> Deserialize<'de> for UniqueVec<T> {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        let vec = Vec::<T>::deserialize(deserializer)?;
        let map = vec
            .iter()
            .cloned()
            .enumerate()
            .map(|(a, b)| (b, a))
            .collect::<HashMap<_, _>>();
        Ok(Self(vec, map))
    }
}
impl<T: Hash + Eq + Clone> From<Vec<T>> for UniqueVec<T> {
    fn from(value: Vec<T>) -> Self {
        let mut tab = HashMap::with_capacity(value.len());
        let mut vec = vec![];
        for t in value {
            if tab.contains_key(&t) {
                continue;
            }
            vec.push(t.clone());
            tab.insert(t, vec.len() - 1);
        }
        Self(vec, tab)
    }
}
impl<T: Hash + Eq + Clone> From<UniqueVec<T>> for Vec<T> {
    fn from(value: UniqueVec<T>) -> Self {
        value.into_vec()
    }
}
impl<T: Hash + Eq + Clone> UniqueVec<T> {
    pub fn new() -> Self {
        Self(vec![], HashMap::new())
    }
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
    pub const fn len(&self) -> usize {
        self.0.len()
    }
    pub fn has(&self, val: &T) -> Option<usize> {
        self.1.get(val).copied()
    }
    pub fn get(&self, key: usize) -> Option<&T> {
        self.0.get(key)
    }
    pub fn push(&mut self, val: T) -> usize {
        self.1.get(&val).copied().unwrap_or_else(|| {
            let i = self.0.len();
            self.0.push(val.clone());
            self.1.insert(val, i);
            i
        })
    }
    pub fn to_slice(&self) -> &[T] {
        &self.0
    }
    pub fn into_vec(self) -> Vec<T> {
        self.0
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SemVer {
    pub major: u8,
    pub minor: u8,
    pub patch: u8,
}
impl PartialOrd for SemVer {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}
impl Ord for SemVer {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        self.major
            .cmp(&other.major)
            .then_with(|| self.minor.cmp(&other.minor))
            .then_with(|| self.patch.cmp(&other.patch))
    }
}
impl Display for SemVer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}.{}.{}", self.major, self.minor, self.patch)?;
        Ok(())
    }
}
impl SemVer {
    pub const fn describe(self, _description: &str) -> Self {
        self
    }
    pub const fn breaking_change(mut self) -> Self {
        self.major += 1;
        self.minor = 0;
        self.patch = 0;
        self
    }
    pub const fn patch_update(mut self) -> Self {
        self.patch += 1;
        self
    }
    pub const fn feature_update(mut self) -> Self {
        self.minor += 1;
        self.patch = 0;
        self
    }

    pub const fn record() -> Self {
        Self::new(0, 1, 0)
    }
    pub const fn new(major: u8, minor: u8, patch: u8) -> Self {
        Self {
            major,
            minor,
            patch,
        }
    }
}
impl From<SemVer> for String {
    fn from(value: SemVer) -> Self {
        value.to_string()
    }
}

/// When returning value does not depend on whether it was success
#[derive(Debug)]
pub enum Action<T> {
    Success(T),
    Failure(T),
}

pub type TryDo<T, E> = Result<Option<T>, E>;

#[derive(Debug, Default, Clone, PartialEq)]
pub enum SymbolType {
    #[default]
    Variable,
    /// A formal parameter of a function. It is a local, but a reader wants it
    /// told apart from one, and the declared annotation travels with it.
    Parameter(Type),
    Function,
    Constant(ConstValue),
    ObjectClass(ObjectId),
    Enum(EnumId),
    TypeAlias(usize),
    /// 编译期类型函数, id 关联 analyzer 的 type_fns 集合
    TypeFunction(usize),
    /// 内联白盒类型函数, id 关联 analyzer 的 inline_type_fns 集合
    InlineTypeFunction(usize),
    /// A type slot of a generic function, declared in `<T: num>` or `<T = int>`.
    /// It names a type, never a value, so it stays out of value resolution.
    TypeParam {
        bound: Option<Box<str>>,
        default: Option<Box<str>>,
    },
    /// A type context builtin such as `Error` or `IsSubType`. It is callable in a
    /// type position and is not a type, so it must not resolve as one.
    TypeBuiltin,
    /// A type named by a `where` clause: `type V = T` introduces one.
    ///
    /// It is a type, so it resolves in a type position, but it is not a parameter
    /// and has no bound or default of its own. What it stands for is the source
    /// text of the clause, because that is what a reader wants next to the name --
    /// the same reason a type parameter carries its bound and default as written
    /// rather than resolved. Resolving it needs the type checker, which the symbol
    /// table is not.
    TypeBinding {
        source: Box<str>,
    },
    /// A field of a record type or an object class. The `owner` says which one,
    /// so the member namespace has an entry point of its own.
    Field(Type),
}

impl SymbolType {
    pub const fn is_enum(&self) -> bool {
        matches!(self, Self::Enum(_))
    }

    /// Whether this symbol lives in the type namespace rather than the value
    /// namespace. A single name may be declared in both, so each lookup knows
    /// which half of the symbol table to consult.
    pub const fn is_type(&self) -> bool {
        matches!(
            self,
            Self::ObjectClass(_)
                | Self::Enum(_)
                | Self::TypeAlias(_)
                | Self::TypeFunction(_)
                | Self::InlineTypeFunction(_)
                | Self::TypeParam { .. }
                | Self::TypeBuiltin
                | Self::TypeBinding { .. }
                | Self::Field(_)
        )
    }
}

#[derive(Debug, Clone)]
pub struct Symbol {
    pub id: usize,
    pub symbol_type: SymbolType,
    pub span: Span,
    pub ty_display: Option<Box<str>>,
    pub ty: Option<Arc<Type>>,
    pub is_global: bool,
    /// The record or object this symbol is a member of, absent for anything
    /// that stands on its own in a scope
    pub owner: Option<usize>,
    /// What an attribute written on the declaration says about it
    pub attributes: Attributes,
}

impl Symbol {
    #[inline]
    pub const fn is_const(&self) -> bool {
        matches!(self.symbol_type, SymbolType::Constant(_))
    }
}

#[derive(Debug, Clone)]
pub struct Symbols {
    pub parent: Option<usize>,
    pub parent_function: usize,
    pub children: Vec<usize>,
    /// The value-context namespace
    pub symbols: HashMap<Box<str>, Vec<Symbol>>,
    /// The type-context namespace
    pub type_symbols: HashMap<Box<str>, Vec<Symbol>>,
    pub consts: HashMap<Box<str>, ConstValue>,
    pub labels: HashMap<Box<str>, Span>,
    pub gotos: Vec<(Box<str>, Span)>,
    pub scope_type: ScopeType,
}
/// A common manager of scopes
/// `lookup` starts at the current scope and walks outwards, a name declared in
/// an inner scope only shadows while that scope is still on the stack
///
/// ```
/// use duka_shared::errors::{Position, Span};
/// use duka_shared::utils::{ScopeType, SymbolTable};
/// # fn at(n: u32) -> Span {
/// #     Span { start: Position { line: 1, column: n, at_char: n },
/// #             end: Position { line: 1, column: n, at_char: n } }
/// # }
/// let mut table = SymbolTable::with_global();
/// table.declare_variable("x", Span::EMPTY, true);
/// let outer = table.lookup_anywhere("x").unwrap().id;
///
/// table.enter(ScopeType::Default);
/// let inner = table.declare_variable("x", at(1), false);
/// assert_ne!(inner, outer);
/// assert_eq!(table.lookup("x", at(2)).unwrap().id, inner); // shadowed
///
/// table.exit();
/// assert_eq!(table.lookup("x", at(2)).unwrap().id, outer); // shadow gone
/// assert!(table.lookup_anywhere("missing").is_none());
/// ```
#[derive(Debug)]
pub struct SymbolTable {
    pub scopes: Vec<Symbols>,
    span_mapper: HashMap<Span, (usize, Box<str>, usize, bool)>,
    symbol_id_mapper: HashMap<usize, (usize, Box<str>, usize, bool)>,
    /// Declaration spans by id, so a position inside a declaration finds it even
    /// when the span asked about is not the exact one it was declared with.
    span_index: Vec<(u32, u32, usize)>,
    current: usize,
    global: usize,
    symbol_id_sp: usize,
}

#[derive(Debug, Default, PartialEq, Clone, Copy)]
pub enum ScopeType {
    Function,
    #[default]
    Default,
    Loop,
}

impl Default for SymbolTable {
    fn default() -> Self {
        Self::with_global()
    }
}

impl Symbols {
    /// Every name in both namespaces, for tools that list symbols.
    pub fn all_symbols(&self) -> impl Iterator<Item = (&Box<str>, &Vec<Symbol>)> {
        self.symbols.iter().chain(self.type_symbols.iter())
    }
}

impl SymbolTable {
    pub fn with_global() -> Self {
        Self {
            scopes: vec![Symbols {
                consts: HashMap::new(),
                parent: None,
                parent_function: 0,
                symbols: HashMap::new(),
                type_symbols: HashMap::new(),
                labels: HashMap::new(),
                gotos: vec![],
                scope_type: ScopeType::Function,
                children: vec![],
            }],
            span_mapper: HashMap::new(),
            symbol_id_mapper: HashMap::new(),
            span_index: vec![],
            current: 0,
            global: 0,
            symbol_id_sp: 0,
        }
    }
    pub fn enter(&mut self, scope_type: ScopeType) {
        let id = self.scopes.len();
        self.scopes[self.current].children.push(id);
        self.scopes.push(Symbols {
            consts: HashMap::new(),
            parent: Some(self.current),
            parent_function: match scope_type {
                ScopeType::Function => id,
                _ => self.scopes[self.current].parent_function,
            },
            symbols: HashMap::new(),
            type_symbols: HashMap::new(),
            labels: HashMap::new(),
            gotos: vec![],
            scope_type,
            children: vec![],
        });
        self.current = id
    }
    pub fn exit(&mut self) -> Option<usize> {
        let parent = self.scopes[self.current].parent?;
        self.current = parent;
        Some(parent)
    }

    fn create_symbol(&mut self, symbol_type: SymbolType, span: Span, is_global: bool) -> Symbol {
        let sy = Symbol {
            id: self.symbol_id_sp,
            symbol_type,
            span,
            ty_display: None,
            ty: None,
            is_global,
            owner: None,
            attributes: Attributes::default(),
        };
        self.symbol_id_sp += 1;
        sy
    }
    fn push(&mut self, scope_idx: usize, key: Box<str>, symbol: Symbol) -> usize {
        let span = symbol.span;
        let id = symbol.id;
        let is_type = symbol.symbol_type.is_type();
        let symbols = if is_type {
            self.scopes[scope_idx]
                .type_symbols
                .entry(key.clone())
                .or_default()
        } else {
            self.scopes[scope_idx]
                .symbols
                .entry(key.clone())
                .or_default()
        };
        let idx = symbols.len();
        symbols.push(symbol);
        self.symbol_id_mapper
            .insert(id, (scope_idx, key.clone(), idx, is_type));
        if span != Span::EMPTY {
            self.span_mapper
                .insert(span, (scope_idx, key, idx, is_type));
            self.span_index
                .push((span.start.at_char, span.end.at_char, id));
        }
        id
    }

    /// The declaration a span belongs to: the one declared with exactly it, else
    /// the innermost declaration whose span contains it, else (when asked) the
    /// declaration written nearest before it.
    fn locate_id(&self, span: Span, nearest: bool) -> Option<usize> {
        if span == Span::EMPTY {
            return None;
        }
        if let Some((scope_idx, key, idx, is_type)) = self.span_mapper.get(&span) {
            let scope = self.scopes.get(*scope_idx)?;
            let list = if *is_type {
                scope.type_symbols.get(key)
            } else {
                scope.symbols.get(key)
            };
            return list?.get(*idx).map(|s| s.id);
        }
        let at = span.start.at_char;
        let mut containing: Option<(u32, usize)> = None;
        let mut before: Option<(u32, usize)> = None;
        for &(start, end, id) in self.span_index.iter() {
            if start > at {
                continue;
            }
            if end >= at && containing.is_none_or(|(e, _)| end <= e) {
                containing = Some((end, id));
            }
            if before.is_none_or(|(s, _)| start >= s) {
                before = Some((start, id));
            }
        }
        containing
            .or(if nearest { before } else { None })
            .map(|(_, id)| id)
    }

    /// Declares something the runtime provides rather than the source. It has no
    /// span to point at, so it deliberately stays out of the span map: many of
    /// them share an empty span, and mapping that would hand the last one out
    /// for whichever real token happens to start the file.
    pub fn declare_builtin(
        &mut self,
        key: impl Into<Box<str>>,
        symbol_type: SymbolType,
        ty: Type,
    ) -> usize {
        self.declare_builtin_with(key, symbol_type, ty, Attributes::default())
    }

    /// As `declare_builtin`, and with the attribute the runtime wrote on it.
    pub fn declare_builtin_with(
        &mut self,
        key: impl Into<Box<str>>,
        symbol_type: SymbolType,
        ty: Type,
        attributes: Attributes,
    ) -> usize {
        self.declare_with(key, symbol_type, Span::EMPTY, true, Some(ty), attributes)
    }
    /// The one declaration path: a symbol carries its type and attributes from
    /// the moment it exists, so nothing has to be patched in later by position.
    pub fn declare_with(
        &mut self,
        key: impl Into<Box<str>>,
        symbol_type: SymbolType,
        span: Span,
        is_global: bool,
        ty: Option<Type>,
        attributes: Attributes,
    ) -> usize {
        let scope_idx = self.target_scope(is_global);
        let mut symbol = self.create_symbol(symbol_type, span, is_global);
        if let Some(ty) = ty {
            symbol.ty_display = Some(ty.to_string().into_boxed_str());
            symbol.ty = Some(Arc::new(ty));
        }
        symbol.attributes = attributes;
        self.push(scope_idx, key.into(), symbol)
    }

    fn target_scope(&self, global: bool) -> usize {
        if global { self.global } else { self.current }
    }
    pub fn declare_constant(
        &mut self,
        key: impl Into<Box<str>>,
        span: Span,
        val: ConstValue,
    ) -> usize {
        let ty = val.type_of().readonly(Immutability::Deep);
        self.declare_with(
            key,
            SymbolType::Constant(val),
            span,
            false,
            Some(ty),
            Attributes::default(),
        )
    }
    pub fn declare_variable(
        &mut self,
        key: impl Into<Box<str>>,
        span: Span,
        global: bool,
    ) -> usize {
        self.declare_with(
            key,
            SymbolType::Variable,
            span,
            global,
            None,
            Attributes::default(),
        )
    }
    pub fn declare_function(
        &mut self,
        key: impl Into<Box<str>>,
        span: Span,
        global: bool,
    ) -> usize {
        self.declare_with(
            key,
            SymbolType::Function,
            span,
            global,
            None,
            Attributes::default(),
        )
    }
    pub fn declare_label(&mut self, key: impl Into<Box<str>>, span: Span) -> Result<(), Span> {
        let parent_func = self.scopes[self.current].parent_function;
        self.scopes[parent_func]
            .labels
            .insert(key.into(), span)
            .map(Err)
            .unwrap_or(Ok(()))
    }
    pub fn declare_object_class(
        &mut self,
        key: impl Into<Box<str>>,
        span: Span,
        global: bool,
        id: ObjectId,
    ) -> usize {
        self.declare_with(
            key,
            SymbolType::ObjectClass(id),
            span,
            global,
            None,
            Attributes::default(),
        )
    }
    pub fn declare_enum(
        &mut self,
        key: impl Into<Box<str>>,
        span: Span,
        global: bool,
        id: EnumId,
    ) -> usize {
        self.declare_with(
            key,
            SymbolType::Enum(id),
            span,
            global,
            None,
            Attributes::default(),
        )
    }
    pub fn declare_type_alias(&mut self, key: impl Into<Box<str>>, span: Span, id: usize) -> usize {
        self.declare_with(
            key,
            SymbolType::TypeAlias(id),
            span,
            false,
            None,
            Attributes::default(),
        )
    }
    pub fn declare_type_function(
        &mut self,
        key: impl Into<Box<str>>,
        span: Span,
        id: usize,
    ) -> usize {
        self.declare_with(
            key,
            SymbolType::TypeFunction(id),
            span,
            false,
            None,
            Attributes::default(),
        )
    }
    pub fn declare_inline_type_function(
        &mut self,
        key: impl Into<Box<str>>,
        span: Span,
        id: usize,
    ) -> usize {
        self.declare_with(
            key,
            SymbolType::InlineTypeFunction(id),
            span,
            false,
            None,
            Attributes::default(),
        )
    }
    pub fn declare_parameter(&mut self, key: impl Into<Box<str>>, span: Span, ty: Type) -> usize {
        self.declare_with(
            key,
            SymbolType::Parameter(ty),
            span,
            false,
            None,
            Attributes::default(),
        )
    }
    pub fn declare_type_param(
        &mut self,
        key: impl Into<Box<str>>,
        span: Span,
        bound: Option<Box<str>>,
        default: Option<Box<str>>,
    ) -> usize {
        self.declare_with(
            key,
            SymbolType::TypeParam { bound, default },
            span,
            false,
            None,
            Attributes::default(),
        )
    }
    /// `where type V = E`
    ///
    /// A type, so it resolves in a type position, but not a parameter: nothing to
    /// infer and nothing to default. What it stands for is kept as written,
    /// which is what a reader hovering the name wants next to it.
    pub fn declare_type_binding(
        &mut self,
        key: impl Into<Box<str>>,
        span: Span,
        source: Box<str>,
    ) -> usize {
        self.declare_with(
            key,
            SymbolType::TypeBinding { source },
            span,
            false,
            None,
            Attributes::default(),
        )
    }
    pub fn declare_field(
        &mut self,
        key: impl Into<Box<str>>,
        span: Span,
        ty: Type,
        owner: usize,
    ) -> usize {
        let key = key.into();
        let scope_idx = self.target_scope(false);
        let mut val = self.create_symbol(SymbolType::Field(ty), span, false);
        val.owner = Some(owner);
        self.push(scope_idx, key, val)
    }
    /// Resolves a name to the declaration written nearest before `until`, among
    /// the scopes the reader can see.
    ///
    /// A record field, a destructured name and a parameter can all carry one
    /// name, so "the innermost one" is wrong: at a use site all of them are in
    /// scope and the reader would be told whichever happened to be declared
    /// last rather than the one written for this line. What tells them apart is
    /// where the name sits, so the declaration a reader means is the last one
    /// at or before where the reader stands.
    pub fn lookup(&self, key: &str, until: Span) -> Option<&Symbol> {
        self.lookup_in(key, self.current, until)
    }

    /// The innermost declaration of `key` anywhere in the table, ignoring where
    /// the reader stands.
    ///
    /// `lookup` answers from the current scope inward, which is right for a use
    /// site but not for a reader that has left the scope the name belongs to: a
    /// type position evaluated against a module's own types, or the prelude
    /// checking a builtin is not already taken. Those have to find the name
    /// wherever it was declared.
    pub fn lookup_anywhere(&self, key: &str) -> Option<&Symbol> {
        self.lookup_in(key, self.current, Span::MAX)
    }

    /// Resolves a name only when exactly one symbol in the whole table carries
    /// it. `lookup_named` answers "the innermost one", which is wrong for a use
    /// site: a record field, a destructured name and a parameter can all share a
    /// name, and the reader would be told the wrong one.
    pub fn lookup_unambiguous(&self, key: &str) -> Option<&Symbol> {
        let mut found: Option<&Symbol> = None;
        for scope in &self.scopes {
            let Some(last) = scope
                .symbols
                .get(key)
                .into_iter()
                .chain(scope.type_symbols.get(key))
                .flatten()
                .next_back()
            else {
                continue;
            };
            match found {
                Some(previous) if previous.id != last.id => return None,
                Some(_) => {}
                None => found = Some(last),
            }
        }
        found
    }

    /// Resolves a name *at a source position*: of all declarations of `key`
    /// that start at or before `offset`, the nearest one wins. That covers a
    /// name redeclared in one scope as well as an inner scope shadowing an
    /// outer one, since an inner declaration always starts later than the
    /// declaration it shadows. A name in a type position never went through
    /// the expression resolver, so this is the only way to reach it: type
    /// parameters and aliases are candidates, members are not, since a member
    /// belongs to its owner rather than to the scope it is written in.
    pub fn resolve_at(&self, offset: (u32, u32), key: &str) -> Option<&Symbol> {
        self.scopes
            .iter()
            .flat_map(|scope| {
                scope
                    .symbols
                    .get(key)
                    .into_iter()
                    .chain(scope.type_symbols.get(key))
            })
            .flatten()
            .filter(|symbol| symbol.owner.is_none())
            // A declaration has to come before the place that reads it, which is
            // what makes a redeclared or shadowed name pick the declaration
            // actually in effect.
            //
            // A `where` binding is the exception, because it is written below
            // the signature it serves: `where type C = T` sits under
            // `(a: T): (int, C, ...)`. The name is introduced for the whole
            // signature, so a reader hovering `C` in the signature is looking at
            // text that is above the clause that gives `C` its meaning. Holding
            // those to the ordering rule is what made it read as unresolved.
            .filter(|symbol| {
                matches!(symbol.symbol_type, SymbolType::TypeBinding { .. })
                    || (symbol.span.start.line, symbol.span.start.column) <= offset
            })
            .max_by_key(|symbol| (symbol.span.start.line, symbol.span.start.column))
    }

    pub fn symbol_at_span(&self, span: Span) -> Option<&Symbol> {
        self.symbol_by_id(self.locate_id(span, false)?)
    }

    pub fn lookup_named(&self, key: &str) -> Option<&Symbol> {
        self.scopes.iter().rev().find_map(|scope| {
            scope
                .symbols
                .get(key)
                .into_iter()
                .chain(scope.type_symbols.get(key))
                .flatten()
                .next_back()
        })
    }

    /// The innermost declaration of `key`, whichever namespace it is in.
    ///
    /// [`Self::lookup`] answers a *value*: it skips anything that is not a value,
    /// which is what keeps `Error` -- a name in the type namespace -- from
    /// resolving as a variable.
    ///
    /// A type position needs the other half. `Unpack` and `In` are declared as type
    /// builtins, so the evaluator could not resolve them at all and every type
    /// function written in DUKA that used one reported it as an unknown type -- the
    /// name was declared, callable, and invisible. Two namespaces, two questions,
    /// and the type one had no lookup.
    pub fn lookup_type(&self, key: &str) -> Option<&Symbol> {
        self.scopes
            .iter()
            .rev()
            .find_map(|scope| scope.type_symbols.get(key).and_then(|s| s.last()))
    }

    /// [`Self::lookup_type`], but for a viewer already standing in a scope.
    pub fn lookup_type_at(&self, key: &str, who: usize) -> Option<&Symbol> {
        let mut id = who;
        while let Some(scope) = self.scopes.get(id) {
            if let Some(symbol) = scope.type_symbols.get(key).and_then(|s| s.last()) {
                return Some(symbol);
            }
            match scope.parent {
                Some(pid) => id = pid,
                _ => break,
            }
        }
        None
    }

    fn symbol_mut_by_id(&mut self, id: usize) -> Option<&mut Symbol> {
        let (scope_idx, key, idx, is_type) = self.symbol_id_mapper.get(&id).cloned()?;
        let scope = self.scopes.get_mut(scope_idx)?;
        let symbols = if is_type {
            scope.type_symbols.get_mut(&key)?
        } else {
            scope.symbols.get_mut(&key)?
        };
        symbols.get_mut(idx)
    }

    pub fn set_attributes(&mut self, id: usize, attributes: Attributes) -> bool {
        if let Some(symbol) = self.symbol_mut_by_id(id) {
            symbol.attributes = attributes;
            return true;
        }
        false
    }

    pub fn set_type(&mut self, id: usize, ty: Box<str>) {
        if let Some(sym) = self.symbol_mut_by_id(id) {
            sym.ty_display = Some(ty.clone());
        }
    }

    /// The rendered type of the declaration with this id.
    pub fn set_type_display(&mut self, id: usize, ty: Box<str>) {
        if let Some(sym) = self.symbol_mut_by_id(id) {
            sym.ty_display = Some(ty);
        }
    }

    /// The analysed type of the declaration with this id.
    pub fn set_type_value(&mut self, id: usize, ty: Arc<Type>) {
        if let Some(sym) = self.symbol_mut_by_id(id) {
            sym.ty = Some(ty);
        }
    }
    pub fn set_type_at_span(&mut self, span: Span, ty: Box<str>) {
        if let Some(id) = self.locate_id(span, false)
            && let Some(sym) = self.symbol_mut_by_id(id)
        {
            sym.ty_display = Some(ty);
        }
    }
    /// Stores the analysed type next to the rendered one, so consumers that
    /// need to walk the type do not have to parse it back out of text
    pub fn set_type_value_at_span(&mut self, span: Span, ty: Arc<Type>) {
        if let Some(id) = self.locate_id(span, false)
            && let Some(sym) = self.symbol_mut_by_id(id)
        {
            sym.ty = Some(ty);
        }
    }

    pub fn symbol_by_id(&self, id: usize) -> Option<&Symbol> {
        let &(scope_idx, ref key, idx, is_type) = self.symbol_id_mapper.get(&id)?;
        let scope = self.scopes.get(scope_idx)?;
        let symbols = if is_type {
            scope.type_symbols.get(key)?
        } else {
            scope.symbols.get(key)?
        };
        symbols.get(idx)
    }
    pub fn scopes(&self) -> &[Symbols] {
        &self.scopes
    }

    /// Every name the table declares as a global, wherever it was declared.
    /// A bare assignment to one of these writes that global rather than
    /// shadowing it with a fresh local.
    pub fn global_names(&self) -> HashSet<Box<str>> {
        self.scopes
            .iter()
            .flat_map(|scope| scope.all_symbols())
            .filter(|(_, syms)| syms.iter().any(|s| s.is_global))
            .map(|(name, _)| name.clone())
            .collect()
    }
    pub fn lookup_label(&self, key: &str) -> Option<Span> {
        self.lookup_label_in(key, self.current)
    }

    pub fn declare_goto(&mut self, key: impl Into<Box<str>>, span: Span) {
        let parent_func = self.scopes[self.current].parent_function;
        self.scopes[parent_func].gotos.push((key.into(), span));
    }

    /// The scope owning a `goto` and the label it names. The goto sits in the
    /// scope that owns the labels of its function, so this is also where the
    /// label it lands on has to be looked for.
    fn goto_of(&self, span: Span) -> Option<(&Symbols, &str)> {
        self.scopes.iter().find_map(|scope| {
            scope
                .gotos
                .iter()
                .find(|(_, at)| *at == span)
                .map(|(name, _)| (scope, name.as_ref()))
        })
    }

    /// The label a `goto` written at `span` names, whether or not one is there.
    pub fn goto_label_at(&self, span: Span) -> Option<&str> {
        self.goto_of(span).map(|(_, name)| name)
    }

    /// Where the `goto` written at `span` lands.
    pub fn goto_target(&self, span: Span) -> Option<Span> {
        let (scope, name) = self.goto_of(span)?;
        scope.labels.get(name).copied()
    }

    /// The label written at `span`, which is a name of its own and not a symbol.
    pub fn label_at(&self, span: Span) -> Option<&str> {
        self.scopes.iter().find_map(|scope| {
            scope
                .labels
                .iter()
                .find(|(_, at)| **at == span)
                .map(|(name, _)| name.as_ref())
        })
    }

    /// Every `goto` of the same function that lands on the label written at
    /// `span`, which is what references a label has.
    pub fn label_uses(&self, span: Span) -> Vec<Span> {
        let Some(scope) = self
            .scopes
            .iter()
            .find(|scope| scope.labels.values().any(|at| *at == span))
        else {
            return vec![];
        };
        scope
            .gotos
            .iter()
            .filter(|(name, _)| scope.labels.get(name.as_ref()) == Some(&span))
            .map(|(_, at)| *at)
            .collect()
    }

    /// Every `goto` that lands, and the label it lands on, for a reader that
    /// wants them all rather than one at a time.
    pub fn goto_targets(&self) -> Vec<(Span, Span)> {
        self.scopes
            .iter()
            .flat_map(|scope| {
                scope
                    .gotos
                    .iter()
                    .filter_map(move |(name, at)| Some((*at, *scope.labels.get(name.as_ref())?)))
            })
            .collect()
    }

    fn lookup_label_in(&self, key: &str, who: usize) -> Option<Span> {
        let mut id = who;
        while let Some(scope) = self.scopes.get(id) {
            if let Some(span) = scope.labels.get(key) {
                return Some(*span);
            }

            if matches!(scope.scope_type, ScopeType::Function) {
                break;
            }
            match scope.parent {
                Some(pid) => id = pid,
                _ => break,
            }
        }
        None
    }
    fn lookup_in(&self, key: &str, who: usize, until: Span) -> Option<&Symbol> {
        let mut id = who;
        while let Some(scope) = self.scopes.get(id) {
            let found = scope
                .symbols
                .get(key)
                .into_iter()
                .chain(scope.type_symbols.get(key))
                .flatten()
                .filter(|s| s.span <= until)
                .max_by_key(|s| s.span);
            if found.is_some() {
                return found;
            }

            match scope.parent {
                Some(pid) => id = pid,
                _ => break,
            }
        }
        None
    }

    pub fn current_scope(&self) -> &Symbols {
        &self.scopes[self.current]
    }
}

#[derive(Clone, Debug)]
pub struct SymbolTableViewer<'a> {
    current: usize,
    /// `next_child[i]` = index of the next child to enter when we are at the
    /// scope on depth `i` (root is depth 0). `len()` is always `depth(current) + 1`.
    child_idx: Vec<usize>,
    inner: &'a SymbolTable,
}
impl<'a> SymbolTableViewer<'a> {
    pub fn new(scopes: &'a SymbolTable) -> Self {
        Self {
            current: scopes.global,
            child_idx: vec![0],
            inner: scopes,
        }
    }
    pub fn enter(&mut self) {
        let depth = self.child_idx.len() - 1;
        let children = &self.inner.scopes[self.current].children;
        let idx = self.child_idx[depth];
        if idx >= children.len() {
            return;
        }
        self.child_idx[depth] = idx + 1;
        self.current = children[idx];
        self.child_idx.push(0);
    }
    pub fn exit(&mut self) {
        if self.child_idx.len() <= 1 {
            return;
        }
        if let Some(parent) = self.inner.scopes[self.current].parent {
            self.child_idx.pop();
            self.current = parent;
        }
    }
    /// The table itself, for a reader that has to ask a question the viewer
    /// standing in one scope cannot: which declaration owns this span.
    pub fn table(&self) -> &'a SymbolTable {
        self.inner
    }
    pub fn lookup(&self, key: &str, until: Span) -> Option<&Symbol> {
        self.inner.lookup_in(key, self.current, until)
    }
    /// The innermost declaration of `key` in either namespace, from where the
    /// viewer stands. A type position resolves names the value one cannot see.
    pub fn lookup_type(&self, key: &str) -> Option<&Symbol> {
        self.inner.lookup_type_at(key, self.current)
    }
    /// The same search as [`SymbolTable::lookup_anywhere`], from wherever the
    /// viewer stands.
    pub fn lookup_anywhere(&self, key: &str) -> Option<&Symbol> {
        self.inner.lookup_anywhere(key)
    }
    pub fn lookup_label(&self, key: &str) -> Option<Span> {
        self.inner.lookup_label_in(key, self.current)
    }
}

macro_rules! impl_marker {
    (impl $who: ident for $($targets: path),+) => {
        $(
            impl $who for $targets {}
        )+
    };
}

pub trait Discrete: PartialOrd + Copy {}

impl_marker!(
    impl Discrete for
    u8, i8, char,
    u16, i16,
    u32, i32,
    u64, i64,
    u128, i128
);

pub trait Continuous: PartialOrd + Copy {}

impl_marker!(
    impl Continuous for
    f32,
    f64
);

/// For integers, the successor of current integer
pub trait Successor: Sized {
    /// Get the successor of current number
    fn succ(self) -> Option<Self>;
}

impl Successor for isize {
    fn succ(self) -> Option<Self> {
        self.checked_add(1)
    }
}
impl Successor for usize {
    fn succ(self) -> Option<Self> {
        self.checked_add(1)
    }
}

pub trait OrError {
    fn then_error<F, E>(&self, ef: F) -> Result<(), E>
    where
        F: FnOnce() -> E;
    fn or_else_error<F, E>(&self, ef: F) -> Result<(), E>
    where
        F: FnOnce() -> E;
}
impl OrError for bool {
    #[inline]
    fn then_error<F, E>(&self, ef: F) -> Result<(), E>
    where
        F: FnOnce() -> E,
    {
        if *self { Err(ef()) } else { Ok(()) }
    }
    #[inline]
    fn or_else_error<F, E>(&self, ef: F) -> Result<(), E>
    where
        F: FnOnce() -> E,
    {
        if *self { Ok(()) } else { Err(ef()) }
    }
}

/// # PLEASE ONLY USE `next` `count` AND `peek_nth`
#[derive(Debug, Clone)]
pub struct MultiPeekable<I>
where
    I: Iterator,
{
    iter: Fuse<I>,
    buf: VecDeque<I::Item>,
}

impl<I: Iterator> MultiPeekable<I> {
    #[inline]
    fn new(iter: I) -> Self {
        Self {
            iter: iter.fuse(),
            buf: VecDeque::new(),
        }
    }

    pub fn rollback(&mut self, el: I::Item) {
        self.buf.push_front(el);
    }

    /// A position to hand back to [`MultiPeekable::rewind_to`], for a parser
    /// that wants to read ahead and then read the same tokens again a
    /// different way. The underlying iterator cannot be rewound, so this only
    /// covers what was buffered: read-ahead that went past the checkpoint
    /// cannot be undone, which is why a speculative parse has to keep its
    /// look-ahead short.
    /// ## `n` must be less than `MAX_DEPTH`
    pub fn peek_nth(&mut self, n: usize) -> Option<&<I as Iterator>::Item> {
        while self.buf.len() <= n {
            match self.iter.next() {
                Some(item) => self.buf.push_back(item),
                None => break,
            }
        }

        self.buf.get(n)
    }

    /// Replaces the buffered item at `n`, used to split a compound token into
    /// a shorter one plus its remainder
    pub fn replace_nth(&mut self, n: usize, item: I::Item) -> bool {
        while self.buf.len() <= n {
            match self.iter.next() {
                Some(item) => self.buf.push_back(item),
                None => break,
            }
        }
        match self.buf.get_mut(n) {
            Some(slot) => {
                *slot = item;
                true
            }
            None => false,
        }
    }
}
impl<I: Iterator> Iterator for MultiPeekable<I> {
    type Item = I::Item;

    #[inline]
    fn next(&mut self) -> Option<Self::Item> {
        self.buf.pop_front().or_else(|| self.iter.next())
    }
    fn size_hint(&self) -> (usize, Option<usize>) {
        let (low, high) = self.iter.size_hint();
        let extra = self.buf.len();
        (low + extra, high.map(|h| h + extra))
    }
}

pub trait MultiPeekableExtension: Iterator + Sized {
    fn multi_peekable(self) -> MultiPeekable<Self>;
}
impl<I: Iterator> MultiPeekableExtension for I {
    fn multi_peekable(self) -> MultiPeekable<Self> {
        MultiPeekable::new(self)
    }
}

#[inline(always)]
pub const fn is_newline(input: u8) -> bool {
    input == b'\n' || input == b'\r'
}

#[inline(always)]
pub const fn is_valid_radix(input: u8, radix: u32) -> bool {
    match radix {
        2 => matches!(input, b'0'..=b'1'),
        8 => matches!(input, b'0'..=b'7'),
        10 => input.is_ascii_digit(),
        16 => input.is_ascii_hexdigit(),
        _ => false,
    }
}

#[inline(always)]
pub const fn get_radix(b: u8) -> Option<u32> {
    match b.to_ascii_lowercase() {
        b'b' => Some(2),
        b'o' => Some(8),
        b'x' => Some(16),
        _ => None,
    }
}

const MAX_UTF8: u8 = 0xF7;
const MAX_UNICODE: u32 = 0x10FFFF;
const UTF8_BODY_MASK: u8 = 0b10000000;

/// Check if elements are consecutive
/// # Example
/// NO
pub fn is_consecutive(els: &[usize]) -> bool {
    els.len() <= 1 || els.windows(2).all(|a| a[1] == a[0] + 1)
}

/// we must ensure that all the input are valid utf8
#[inline(always)]
pub const fn len_utf8_by_head(head: u8) -> u8 {
    match head {
        // 110xxxxx
        0xC0..=0xDF => 2,
        // 1110xxxx
        0xE0..=0xEF => 3,
        // 11110xxx
        0xF0..=MAX_UTF8 => 4,
        _ => 1,
    }
}

#[inline(always)]
pub const fn check_utf8_head(head: u8) -> bool {
    head <= MAX_UTF8
}

#[inline(always)]
pub const fn check_utf8_body(body: u8) -> bool {
    body & UTF8_BODY_MASK != 0
}
#[inline(always)]
pub const fn is_valid_unicode(code: u32) -> bool {
    code <= MAX_UNICODE
}
/// convert u32 to utf8 bytes, write into vec
///
/// we must ensure that code are valid Unicode
#[inline(always)]
pub fn encode_utf8_bytes(code: u32, target: &mut Vec<u8>) {
    debug_assert!(code <= MAX_UNICODE);
    match code {
        // 一字节
        // 原样放入
        0x00..=0x7F => target.push(code as u8),
        // 两字节
        // code的二进制数字有8~11位
        0x80..=0x7FF => {
            // >> 6 先取前2~5位
            // 0xC0 | ~ 加上前缀11
            target.push(0xC0 | (code >> 6) as u8);
            // & 0x3F 再取出后6位 位掩码用于提取特定位
            // 0x80 | ~ 加上前缀10
            target.push(0x80 | (code & 0x3F) as u8);
        }
        // 三字节
        0x800..=0xFFFF => {
            target.push(0xE0 | (code >> 12) as u8);
            target.push(0x80 | ((code >> 6) & 0x3F) as u8);
            target.push(0x80 | (code & 0x3F) as u8);
        }
        // 四字节
        0x10000..=MAX_UNICODE => {
            target.push(0xF0 | (code >> 18) as u8);
            target.push(0x80 | ((code >> 12) & 0x3F) as u8);
            target.push(0x80 | ((code >> 6) & 0x3F) as u8);
            target.push(0x80 | (code & 0x3F) as u8);
        }
        _ => {}
    }
}

#[inline(always)]
pub const fn is_valid_ident(b: u8, head: bool) -> bool {
    b.is_ascii_alphabetic() || (b.is_ascii_digit() && !head) || b > 127 || b == b'_'
}

pub const SUPPORTED_SYMBOLS: &[char] = &['_', '∃', '∀', '∈', '≤', '≥', '≠', '∧', '∨', '¬', '∞'];
/// ensure that ident is not empty, return `Ok` or `Err` with the invalid character
///
/// # Panic
/// When ident is empty
#[inline(always)]
pub fn check_identifier(ident: &str) -> Result<(), char> {
    let mut chars = ident.chars();
    assert!(!ident.is_empty());
    let head = chars.next().unwrap();

    // ATTENTION: XID_START DOESNT CONTAIN "_"
    (is_xid_start(head) || SUPPORTED_SYMBOLS.contains(&head))
        .then_some(
            chars
                .find(|c| !is_xid_continue(*c) && !SUPPORTED_SYMBOLS.contains(c))
                .map_or(Ok(()), Err),
        )
        .unwrap_or(Err(head))
}
