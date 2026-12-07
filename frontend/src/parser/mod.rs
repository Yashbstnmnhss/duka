use std::sync::Arc;

use duka_syntax::{KIND_STMT, KIND_TOKEN_BASE, Kind, SyntaxTree, TextRange};

use ast::{
    AttrTypedName, Attrs, BangCollected, Block, DukaChunk, EnumDef, EnumVariant, Expr, Field,
    FuncBody, FunctionSig, If, IfClause, Linq, LinqClause, Match, MatchClause, Name, Node,
    NodeKind, ObjectDef, ObjectProperty, Param, Path, PathSuffix, PatternArrayTerm,
    PatternFieldTerm, PatternTerm, QualKind, QualName, ReturnAnnotation, Stmt, TypeDesc,
    TypeFnParam, TypePatternDesc, get_binop_info, get_logicop_info, get_patop_info, has_attr,
};
use duka_shared::{
    config::DukaParserConfig,
    constants::{catt, clex, cpar, csugar, ctype},
    dtype::{CmpOp, DukaType, KindShape, Quant, Type, TypeKind},
    errors::{DukaLexerError, DukaParserError, DukaSpannedError, Span},
    types::{
        BinOp, DukaParser, Fact, Goal, LogicDatabase, LogicOp, Query, QueryCount, Rule, SourceInfo,
        SourceName, Spanned, SysCall, Term, TokenStream, UnOp,
    },
    utils::{MultiPeekable, MultiPeekableExtension, OrError, TryDo},
    value::{AttrConstValue, AttrValue, ConstValue, DukaInt},
};

use crate::{
    analyzer::attributes,
    lexer::token::{
        EMPTY_TOKEN, Token,
        TokenKind::{self},
    },
    parser::{
        ast::{
            Attr, AttrName, BangCollectedSource, BangDoNode, DestructingTableTerm, DestructingTerm,
            Destructuring, ExprOrStmt, TypeField, TypeOp, TypeParam, TypeParamBehavior,
            TypeParamMode, WhereClause, get_typeop_info, path_of, type_access, type_application,
        },
        bang::{BangExprHandler, BangHandler, BangHandlers, BangStmtHandler, ParserAPI},
    },
};

pub mod ast;
pub mod bang;

/// ## Marker []
/// optional
macro_rules! opt {
    [$self: ident then $tk: ident: {$($input:tt)*} else: $($input2:tt)*] => {
        if $self.then(TokenKind::$tk)? {
            $($input)*
        } else {
            $($input2)*
        }
    };
    [$self: ident then $tk: ident: $($input:tt)*] => {
        if $self.then(TokenKind::$tk)? {
            $($input)*
        }
    };
    [$self: ident then $tk: ident] => {
        $self.then(TokenKind::$tk)?;
    };
    [$($input:tt)*] => {
        $($input)*
    };
}

/// ## Marker {}
/// none or many
macro_rules! many {
    {
        $self: ident then $tk: ident $(or $tks: ident)*:
        $($input:tt)*
    } => {
        while $self.then(TokenKind::$tk)?
        $(|| $self.then(TokenKind::$tks)?)* {
            $($input)*
        }
    };
    {loop: $($input:tt)*} => {
        loop {
            $($input)*
        }
    };
    {[$($input1:tt)*], loop: $($input2:tt)*} => {
        {$($input1)*;
        loop {
            $($input2)*
        }}
    };
    {$($input:tt)*} => {
        {$($input)*}
    };
}
/// ## Marker ()
/// one of them
macro_rules! oneof {
    (if:
        case $c: expr => { $($if:tt)* },
        $(case $cs: expr => {$($ifs:tt)*}),*
    $(else: $($else:tt)*)?
    ) => {
        if $c {
            $($if)*
        }
        $(else if $cs { $($ifs)* })*
        $(else {
            $($else)*
        })?
    };
    (try match $target: expr => {$($input:tt)*} else: $($input2:tt)*) => {
        match $target {$($input)*, _ => {$($input2)*}}
    };
    (try match $target: expr => $($input:tt)*) => {
        oneof!(try match $target => { $($input)* } else: return Ok(None))
    };
    (err match $target: expr; $self: ident($v:ident -> $e: expr) => $($input:tt)*) => {
        {let $v = $target;
        match $v {
            $($input)*,
            _ => {
                return Err(
                    $self.err($e)
                )
            }
        }
    }};
    ($($input:tt)*) => {
        {$($input)*}
    };
}
/// ## Marker ()
/// must be exactly
macro_rules! must {
    ($e: expr, $self: ident, $expected: expr) => {
        $e?.ok_or($self.expected($expected))
    };
    ($self: ident . $func: ident ($($p: expr),*), $msg: expr) => {
        must!($self.$func($($p),*), $self, $msg)
    };
    ($self: ident . $func: ident ($($p: expr),*)) => {
        must!($self.$func($($p),*), $self, concat!("<", stringify!($func), ">"))
    };
}
/// ## Marker ()
/// delimited between left and right
macro_rules! between {
    ($self: ident : try[$default: expr] opt($inside: expr)[$inside_default: expr] in $left: ident, $right: ident) => {
        if $self.then(TokenKind::$left)? {
            if $self.then(TokenKind::$right)? {
                $inside_default
            } else {
                let i = $inside?;
                $self.must_token(TokenKind::$right)?;
                i
            }
        } else {
            $default
        }
    };
    ($self: ident : try[$default: expr] nonempty($inside: expr) in $left: ident, $right: ident) => {
        if $self.then(TokenKind::$left)? {
            let i = $inside?;
            $self.must_token(TokenKind::$right)?;
            i
        } else {
            $default
        }
    };
    ($self: ident : must opt($inside: expr)[$default: expr] in $left: ident, $right: ident) => {{
        $self.must_token(TokenKind::$left)?;
        if $self.then(TokenKind::$right)? {
            $default
        } else {
            let i = $inside?;
            $self.must_token(TokenKind::$right)?;
            i
        }
    }};
    ($self: ident : must nonempty($inside: expr) in $left: ident, $right: ident) => {{
        $self.must_token(TokenKind::$left)?;
        let i = $inside?;
        $self.must_token(TokenKind::$right)?;
        i
    }};
}
/// ## Marker ()
/// several items separated by separator
macro_rules! list {
    ($self: ident:
        by $tk: ident separate ($inside: expr)
        nonempty
    ) => {{
        let first = $inside?;
        let mut res = vec![first];

        many! {
            $self then $tk:
            let item = $inside?;
            res.push(item)
        }

        res.into()
    }};
    ($self: ident:
        by $tk: ident separate ($_: ident . $func: ident ($($p: expr),*))
        empty[None]
    ) => {{
        if let Some(first) = $self.$func($($p),*)? {
            let mut res = vec![first];

            many! {
                $self then $tk:
                let expr = must!($self.$func($($p),*))?;
                res.push(expr)
            }

            Some(res)
        } else {
            None
        }
    }};
}

type RefToken<'a> = Spanned<&'a TokenKind>;

/// How deep the recursive grammar may nest. Well past anything written by
/// hand, and low enough that the parser's stack use stays bounded: an
/// unterminated run of brackets used to overflow the stack around a few
/// hundred levels.
const MAX_NESTING: usize = 128;

#[derive(Debug)]
pub struct Parser<T> {
    tokens: MultiPeekable<std::vec::IntoIter<T>>,
    token_index: usize,
    source_info: SourceInfo,
    current_span: Span,
    handlers: BangHandlers,
    config: DukaParserConfig,
    logic: LogicDatabase,

    // flags
    typing_context: bool,
    kinding_context: bool,
    in_type_args: bool,
    /// Set while a type is being read speculatively from an expression atom:
    /// `and`/`or` then belong to the surrounding expression, not to the type.
    suppress_type_logic: bool,

    // --! chunk-level attributes
    chunk_attrs: Attrs,
    chunk_head_end: Option<Span>,

    depth: usize,
    saving_mode: bool,
    saved: Vec<Token>,
}

#[derive(Debug, Clone)]
struct ParserCheckpoint {
    token_index: usize,
    current_span: Span,
    logic_lengths: (usize, usize, usize),
    typing_context: bool,
    suppress_type_logic: bool,
    in_type_args: bool,
    kind_position: bool,
}

#[derive(Debug, Clone)]
pub struct IncrementalParseCache {
    nodes: Vec<Stmt>,
    errors: Vec<DukaSpannedError>,
    error_indices: Vec<usize>,
    checkpoints: Vec<ParserCheckpoint>,
    logic: LogicDatabase,
    config: DukaParserConfig,
    safe: bool,
    chunk_attrs: Attrs,
    chunk_head_end: Option<Span>,
    tree: Option<SyntaxTree>,
}

#[inline]
pub(crate) fn token_kind_code(kind: &TokenKind) -> Kind {
    KIND_TOKEN_BASE + kind.disc()
}

fn tree_events_from_tokens(tokens: &[Token], source: &str) -> Vec<duka_syntax::TreeEvent> {
    let offsets = char_offsets(source);
    let slice = |from: u32, to: u32| {
        let from = offsets.get(from as usize).copied().unwrap_or(source.len());
        let to = offsets
            .get(to as usize)
            .copied()
            .unwrap_or(source.len())
            .min(source.len());
        source.get(from..to).unwrap_or("").to_owned()
    };
    let total = offsets.len().saturating_sub(1) as u32;
    let mut events = vec![];
    let mut cursor = 0u32;
    let mut in_statement = false;
    let mut last_line = 0u32;
    for (kind, span) in tokens {
        if kind.is_terminator() {
            continue;
        }
        let start = span.start.at_char;
        let end = span.end.at_char;
        if kind.is_comment() {
            if in_statement {
                events.push(duka_syntax::TreeEvent::FinishNode);
                in_statement = false;
            }
            if start > cursor {
                events.push(duka_syntax::TreeEvent::Token(duka_syntax::NewToken {
                    kind: duka_syntax::KIND_TRIVIA,
                    range: TextRange::new(cursor, start),
                    text: slice(cursor, start),
                }));
            }
            events.push(duka_syntax::TreeEvent::Token(duka_syntax::NewToken {
                kind: duka_syntax::KIND_TRIVIA,
                range: TextRange::new(start, end),
                text: slice(start, end),
            }));
            cursor = end;
            last_line = span.end.line;
            continue;
        }
        if in_statement && span.start.line > last_line {
            events.push(duka_syntax::TreeEvent::FinishNode);
            in_statement = false;
        }
        if start > cursor {
            events.push(duka_syntax::TreeEvent::Token(duka_syntax::NewToken {
                kind: duka_syntax::KIND_TRIVIA,
                range: TextRange::new(cursor, start),
                text: slice(cursor, start),
            }));
        }
        if !in_statement {
            events.push(duka_syntax::TreeEvent::StartNode(KIND_STMT));
            in_statement = true;
        }
        events.push(duka_syntax::TreeEvent::Token(duka_syntax::NewToken {
            kind: token_kind_code(kind),
            range: TextRange::new(start, end),
            text: slice(start, end),
        }));
        cursor = end;
        last_line = span.end.line;
        if matches!(kind, TokenKind::SemiColon) {
            events.push(duka_syntax::TreeEvent::FinishNode);
            in_statement = false;
        }
    }
    if in_statement {
        events.push(duka_syntax::TreeEvent::FinishNode);
    }
    if cursor < total {
        events.push(duka_syntax::TreeEvent::Token(duka_syntax::NewToken {
            kind: duka_syntax::KIND_TRIVIA,
            range: TextRange::new(cursor, total),
            text: slice(cursor, total),
        }));
    }
    events
}

fn char_offsets(source: &str) -> Vec<usize> {
    let mut offsets: Vec<usize> = source.char_indices().map(|(index, _)| index).collect();
    offsets.push(source.len());
    offsets
}

impl IncrementalParseCache {
    pub fn syntax_tree(&self) -> Option<&SyntaxTree> {
        self.tree.as_ref()
    }

    #[cfg(test)]
    pub fn is_safe(&self) -> bool {
        self.safe
    }
}

#[derive(Debug)]
enum VarDesc {
    Call(Box<NodeKind>),
    Var(Path),
}

/// main duka
impl Parser<Token> {
    #[inline]
    pub fn new(stream: TokenStream<Token>, config: DukaParserConfig) -> Self {
        Self::from_tokens(stream, config)
    }

    /// The same parser, built so a caller that has to register handlers first
    /// can still finish the parse itself.
    pub fn from_tokens(stream: TokenStream<Token>, config: DukaParserConfig) -> Self {
        Self {
            tokens: stream.tokens.into_iter().multi_peekable(),
            token_index: 0,
            current_span: Span::default(),
            handlers: BangHandlers::default(),
            logic: LogicDatabase::default(),
            source_info: stream.source_info,
            config,
            typing_context: false,
            suppress_type_logic: false,
            in_type_args: false,
            kinding_context: false,
            chunk_attrs: [].into(),
            chunk_head_end: None,
            depth: 0,
            saved: vec![],
            saving_mode: false,
        }
    }

    #[must_use]
    pub fn register_bang_expr(
        mut self,
        keyword: impl Into<String>,
        handler: BangHandler<Arc<dyn BangExprHandler>>,
    ) -> Self {
        if self.config.use_bang_expr {
            self.handlers.register_expr(keyword, handler);
        }
        self
    }
    #[must_use]
    pub fn register_bang_stmt(
        mut self,
        keyword: impl Into<String>,
        handler: BangHandler<Arc<dyn BangStmtHandler>>,
    ) -> Self {
        if self.config.use_bang_stmt {
            self.handlers.register_stmt(keyword, handler);
        }
        self
    }

    /// Collects `keyword! { .. }` whole, for an expander that reads it back as
    /// tokens.
    ///
    /// The parser collects a `!` body before the expander stage runs, so a name
    /// the expander knows and the parser was never told about is a parse error
    /// rather than something the expander gets a chance to look at.
    #[must_use]
    pub fn register_bang_collected_expr(mut self, keyword: impl Into<String>) -> Self {
        if self.config.use_bang_expr {
            self.handlers.register_expr(keyword, BangHandler::Tokens);
        }
        self
    }

    #[must_use]
    pub fn register_bang_collected_stmt(mut self, keyword: impl Into<String>) -> Self {
        if self.config.use_bang_stmt {
            self.handlers.register_stmt(keyword, BangHandler::Tokens);
        }
        self
    }

    #[must_use]
    #[inline]
    pub fn with_typing_context(mut self) -> Self {
        self.typing_context = true;
        self
    }

    #[inline]
    fn expr_to_stmt(expr: Expr) -> NodeKind {
        let Node(kind, span) = expr;
        if matches!(&kind, NodeKind::Call(..) | NodeKind::BangDo(..)) {
            kind
        } else {
            NodeKind::Expr(Box::new(Node(kind, span)))
        }
    }

    #[inline]
    fn is_assign_or_bang_stmt(&mut self) -> Result<bool, DukaSpannedError> {
        if self.config.use_bang_stmt
            && self.lookahead_token(TokenKind::Bang, 1)?
            && (self.lookahead_token(TokenKind::Do, 2)?
                || self.lookahead_token(TokenKind::LBrace, 2)?)
        {
            return Ok(true);
        }

        let mut depth = 0isize;
        let mut n = 1usize;

        loop {
            let (tk, _) = self.peek_token(n)?;

            if tk.is_terminator()
                || tk.is_sync()
                || matches!(
                    tk,
                    TokenKind::End
                        | TokenKind::Else
                        | TokenKind::Elseif
                        | TokenKind::Then
                        | TokenKind::Where
                        | TokenKind::Ensure
                        | TokenKind::Arrow
                )
            {
                return Ok(false);
            }

            if tk.is_left() {
                depth += 1;
            } else if tk.is_right() {
                depth -= 1;

                if depth < 0 {
                    return Ok(false);
                }
            } else if depth == 0 && matches!(tk, TokenKind::Assign) {
                return Ok(true);
            }

            n += 1
        }
    }

    /// Try parse the input as expression at first, if failed, then try parse it as statement.
    pub fn parse_expr_or_stmt(&mut self) -> Result<ExprOrStmt, DukaSpannedError> {
        let first = &self.peek_token(0)?.0.clone();
        if first.is_terminator() {
            return Ok(ExprOrStmt::Expr(Node(NodeKind::Empty, Span::EMPTY)));
        }

        // A leading identifier may be the lvalue of an assignment statement
        if (matches!(first, TokenKind::Ident(..)) && self.looks_like_assignment()?)
            || matches!(first, TokenKind::Type)
        {
            let stmt = must!(self.stmt())?;
            self.no_more()?;
            return Ok(ExprOrStmt::Stmt(stmt));
        }

        self.saving_mode = true;
        if let Ok(Some(expr)) = self.expr_inner(false) {
            self.saving_mode = false;
            self.saved.clear();

            self.no_more()?;
            Ok(ExprOrStmt::Expr(expr))
        } else {
            self.saving_mode = false;
            for tk in std::mem::take(&mut self.saved) {
                self.tokens.rollback(tk);
            }

            let stmt = must!(self.stmt())?;
            self.no_more()?;
            Ok(ExprOrStmt::Stmt(stmt))
        }
    }

    /// Peek the token stream to decide whether the line ahead is a lvalue
    fn looks_like_assignment(&mut self) -> Result<bool, DukaSpannedError> {
        let mut depth: isize = 0;
        let mut n = 1usize;
        loop {
            let (tk, _) = self.peek_token(n)?;
            match tk {
                TokenKind::Assign if depth == 0 => return Ok(true),
                tk if tk.is_left() => depth += 1,
                tk if tk.is_right() => {
                    depth -= 1;
                    if depth < 0 {
                        return Ok(false);
                    }
                }
                tk if tk.is_terminator() => return Ok(false),
                _ => {}
            }
            n += 1;
        }
    }

    /// Parse all the input as a single chunk, return the block containing all of statments
    #[inline]
    pub fn parse_chunk(&mut self) -> Result<Block, DukaSpannedError> {
        self.chunk()
    }

    #[inline(always)]
    fn chunk(&mut self) -> Result<Block, DukaSpannedError> {
        self.chunk_doc_run()?;
        self.block([TokenKind::terminator()])
    }

    /// The `---!` run at the head of the file: it documents the file itself,
    /// and a break in the run hands what is left to the block, where a doc
    /// comment is a statement's own.
    fn chunk_doc_run(&mut self) -> Result<(), DukaSpannedError> {
        let mut lines: Vec<String> = vec![];
        let mut span: Option<Span> = None;
        let mut last_line = 0u32;
        loop {
            let next = match self.peek_token_doc(0)? {
                (TokenKind::DocComment(t), s) if t.starts_with('!') => {
                    Some((t.clone(), s.start.line))
                }
                _ => None,
            };
            let Some((text, at)) = next else { break };
            if span.is_some() && at != last_line + 1 {
                break;
            }
            let (TokenKind::DocComment(_), s) = self.next_token_doc()? else {
                unreachable!()
            };
            lines.push(text[1..].trim().to_owned());
            span = Some(match span {
                Some(prev) => prev + s,
                None => s,
            });
            last_line = at;
        }
        let Some(span) = span else { return Ok(()) };
        // consumed either way: the tokens are gone whether or not the text says anything
        self.chunk_head_end = Some(span);
        let text = lines.join("\n").trim().to_owned();
        if text.is_empty() {
            return Ok(());
        }
        self.chunk_attrs = [(
            (catt::DOC.to_owned(), span),
            [(
                ("value".to_owned(), span),
                AttrValue::Single(
                    ConstValue::String(text.into_bytes().into_boxed_slice()).into_attr(),
                ),
            )]
            .into(),
        )]
        .into();
        Ok(())
    }

    #[inline(always)]
    fn block<const C: usize>(
        &mut self,
        end_withs: [TokenKind; C],
    ) -> Result<Block, DukaSpannedError> {
        self.block_inner(end_withs, [])
    }

    fn next_starts_statement(
        &mut self,
        consumed: &[TokenKind],
        retains: &[TokenKind],
    ) -> Result<bool, DukaSpannedError> {
        let (tk, _) = self.peek_token(0)?;
        if consumed.contains(tk) || retains.contains(tk) {
            return Ok(true);
        }
        if !matches!(tk, TokenKind::Ident(_)) {
            return Ok(tk.is_sync());
        }
        if self.looks_like_assignment()? {
            return Ok(true);
        }
        Ok(!matches!(
            self.peek_token(1)?.0,
            TokenKind::LParen | TokenKind::Colon | TokenKind::Dot | TokenKind::LBracket
        ))
    }

    fn unexpected_statement_token(&mut self) -> DukaSpannedError {
        let got = self
            .peek_token(0)
            .map(|t| t.0.name().to_owned())
            .unwrap_or_else(|_| TokenKind::EOF.name().to_owned());
        DukaSpannedError::new(
            DukaParserError::UnexpectedToken {
                got: got.into(),
                expected: "statement".into(),
            }
            .into(),
            self.current_span,
            self.source_info.clone(),
        )
    }

    fn block_inner<const C: usize, const R: usize>(
        &mut self,
        consumed: [TokenKind; C],
        retains: [TokenKind; R],
    ) -> Result<Block, DukaSpannedError> {
        let mut stmts = vec![];

        Ok(many! {
            loop:
            if self.expect(|t| consumed.contains(t))?.is_some()
                || retains.contains(&self.peek_token(0)?.0) {
                break Block(stmts.into())
            }

            if self.then(TokenKind::Return)? {
                let ret = self.ret_stmt()?;
                if !self.next_starts_statement(&consumed, &retains)? {
                    return Err(self.unexpected_statement_token());
                }
                stmts.push(ret);
                continue
            }

            let stmt = must!(self.stmt())?;
            stmts.push(stmt)
        })
    }

    fn skip_to_sync(&mut self, retains: &[TokenKind]) -> Result<bool, DukaSpannedError> {
        loop {
            let tk = &self.peek_token(0)?.0;
            if tk.is_terminator() {
                return Ok(false);
            }
            if tk.is_sync() || retains.contains(tk) {
                return Ok(true);
            }
            self.next_token()?;
        }
    }

    fn recover_error(&mut self, stmts: &mut Vec<Stmt>, retains: &[TokenKind]) -> bool {
        let from = self.current_span;
        match self.skip_to_sync(retains) {
            Ok(true) => {
                stmts.push(Node(NodeKind::Empty, from + self.current_span));
                true
            }
            _ => false,
        }
    }
}

fn note_error(
    errors: &mut Vec<DukaSpannedError>,
    indices: &mut Option<&mut Vec<usize>>,
    at: usize,
    error: DukaSpannedError,
) {
    if let Some(indices) = indices.as_deref_mut() {
        indices.push(at);
    }
    errors.push(error);
}

impl Parser<Token> {
    fn checkpoint(&self) -> ParserCheckpoint {
        ParserCheckpoint {
            token_index: self.token_index,
            current_span: self.current_span,
            logic_lengths: (
                self.logic.facts.len(),
                self.logic.rules.len(),
                self.logic.queries.len(),
            ),
            typing_context: self.typing_context,
            suppress_type_logic: self.suppress_type_logic,
            in_type_args: self.in_type_args,
            kind_position: self.kinding_context,
        }
    }

    fn block_inner_recovery(
        &mut self,
        consumed: &[TokenKind],
        retains: &[TokenKind],
        errors: &mut Vec<DukaSpannedError>,
        max_errors: usize,
        mut checkpoints: Option<&mut Vec<ParserCheckpoint>>,
        mut error_indices: Option<&mut Vec<usize>>,
    ) -> Option<Block> {
        let mut stmts = vec![];
        loop {
            if errors.len() >= max_errors {
                note_error(
                    errors,
                    &mut error_indices,
                    stmts.len(),
                    DukaSpannedError::new(
                        DukaParserError::TooManyErrors(max_errors).into(),
                        self.current_span,
                        self.source_info.clone(),
                    ),
                );
                return None;
            }
            let next_kind = self
                .peek_token(0)
                .map(|t| t.0.clone())
                .unwrap_or(TokenKind::EOF);
            if consumed.contains(&next_kind) || retains.contains(&next_kind) {
                if let Some(checkpoints) = checkpoints.as_deref_mut() {
                    checkpoints.push(self.checkpoint());
                }
                return Some(Block(stmts.into()));
            }
            if let Some(checkpoints) = checkpoints.as_deref_mut() {
                checkpoints.push(self.checkpoint());
            }

            // a `return` ends here only if what follows can begin the next
            // statement; otherwise the value list ran into something that is
            // neither, and the block is reported on and resynced from
            if next_kind == TokenKind::Return {
                let Ok(_) = self.next_token() else {
                    return Some(Block(stmts.into()));
                };
                match self.ret_stmt() {
                    Ok(ret) => match self.next_starts_statement(consumed, retains) {
                        Ok(true) => {
                            stmts.push(ret);
                            continue;
                        }
                        Ok(false) => note_error(
                            errors,
                            &mut error_indices,
                            stmts.len(),
                            self.unexpected_statement_token(),
                        ),
                        Err(e) => note_error(errors, &mut error_indices, stmts.len(), e),
                    },
                    Err(e) => note_error(errors, &mut error_indices, stmts.len(), e),
                }
                if !self.recover_error(&mut stmts, retains) {
                    return Some(Block(stmts.into()));
                }
                continue;
            }

            match self.stmt() {
                Ok(Some(stmt)) => stmts.push(stmt),
                Ok(None) => {
                    // `stmt` declined without consuming anything, so the loop
                    // must not spin on the same token: report it and resync
                    let Ok((kind, _)) = self.peek_token(0) else {
                        return Some(Block(stmts.into()));
                    };
                    note_error(
                        errors,
                        &mut error_indices,
                        stmts.len(),
                        DukaSpannedError::new(
                            DukaParserError::UnexpectedToken {
                                got: kind.name().into(),
                                expected: "statement".into(),
                            }
                            .into(),
                            self.current_span,
                            self.source_info.clone(),
                        ),
                    );
                    if !self.recover_error(&mut stmts, retains) {
                        return Some(Block(stmts.into()));
                    }
                }
                Err(e) => {
                    note_error(errors, &mut error_indices, stmts.len(), e);
                    if !self.recover_error(&mut stmts, retains) {
                        return Some(Block(stmts.into()));
                    }
                }
            }
        }
    }

    #[inline]
    fn label(&mut self) -> TryDo<Name, DukaSpannedError> {
        Ok(opt![
            self then DoubleColon: {
                let label = self.must_ident()?;
                self.must_token(TokenKind::DoubleColon)?;
                Some(label)
            }
            else: None
        ])
    }

    #[inline]
    fn stmt(&mut self) -> TryDo<Stmt, DukaSpannedError> {
        self.nested(Self::stmt_unguarded)
    }

    fn stmt_unguarded(&mut self) -> TryDo<Stmt, DukaSpannedError> {
        let (tk, start_span) = self.span_start_doc()?; // for doc comment
        let kind = oneof!(
            try match tk => {
                TokenKind::LParen => {
                    self.next_token()?;
                    let expr = must!(self.expr())?;
                    self.must_token(TokenKind::RParen)?;
                    NodeKind::Expr(Box::new(expr))
                }
                TokenKind::SemiColon => {
                    self.next_token()?;
                    NodeKind::Empty
                }
                tk if tk.is_attr() => {
                    let start = self.current_span;
                    let attrs = self.attrs(true)?;
                    // a `---` run over anything but a declaration parses as if it
                    // were not written, so a doc comment never changes a statement
                    let doc_only = attrs.iter().all(|(n, _)| n.0 == catt::DOC);
                    if doc_only && !self.attr_run_feeds_decl()? {
                        return self.stmt();
                    }
                    let exported = self.then(TokenKind::Export)?;

                    let def = oneof! {
                        if self.then(TokenKind::Type)? {
                            self.ty_def(Some(attrs))?
                        }
                        else if self.typing_context && !doc_only {
                            self.ty_def(Some(attrs))?
                        }
                        else {
                            self.def(attrs)?
                        }
                    };

                    if exported {
                        NodeKind::Export(Box::new(
                            self.stmt_end(def, start)
                        ))
                    } else {
                        def
                    }
                }
                // functionCall or varlist; `type` has its own arm further down
                tk if Self::is_name(tk) && *tk != TokenKind::Type => {
                    if self.is_assign_or_bang_stmt()? {
                        self.when_ident()?
                    } else {
                        Self::expr_to_stmt(must!(self.expr())?)
                    }
                }
                TokenKind::DoubleColon => {
                    self.next_token()?; // consume "::"
                    let label = self.must_ident()?;
                    self.must_token(TokenKind::DoubleColon)?;
                    NodeKind::Label(label)
                }
                TokenKind::Break => {
                    self.next_token()?;
                    let banged = self.then(TokenKind::Bang)?;

                    let label = self.label()?;
                    let values = opt![self.expr_list()]?.unwrap_or_default();
                    NodeKind::Break(label, values.into(), banged)
                }
                TokenKind::Continue => {
                    self.next_token()?;

                    let label = self.label()?;
                    NodeKind::Continue(label)
                }
                TokenKind::Goto => {
                    self.next_token()?;
                    let label = must!(self.label())?;
                    NodeKind::Goto(label)
                }
                TokenKind::Local | TokenKind::Global => {
                    self.def([].into())?
                }
                tk if tk.is_define() => {
                    self.def([].into())?
                }
                TokenKind::If => {
                    self.next_token()?;
                    self.if_block(false)?
                }
                TokenKind::Match => {
                    self.next_token()?;
                    NodeKind::Match(self.match_block(false)?)
                }
                TokenKind::For => {
                    self.next_token()?;
                    let banged = self.then(TokenKind::Bang)?;
                    self.for_stmt(banged)?
                }
                TokenKind::While => {
                    self.next_token()?;
                    let banged = self.then(TokenKind::Bang)?;

                    let label = self.label()?;

                    let local_cond = self.local_destruct_cond()?;
                    let cond = match &local_cond {
                        Some((c, _, _)) => c.clone(),
                        None => must!(self.expr())?,
                    };
                    self.must_token(TokenKind::Do)?;
                    let body = self.block([TokenKind::End])?;
                    let (cond, body) = if let Some((cond, destruct, value)) = local_cond {
                        let span = value.1;
                        let temp = csugar::MATCHEE.to_owned();
                        let mut inner = vec![Node(
                            NodeKind::Destructing(
                                destruct,
                                Box::new(Node(
                                    NodeKind::Access(Box::new(Path::Base((temp.clone(), span)))),
                                    span,
                                )),
                                false,
                            ),
                            span,
                        )];
                        inner.extend(body.0.into_vec());
                        let brk = Node(
                            NodeKind::Break(None, [].into(), false),
                            span,
                        );
                        let if_ = If(
                            IfClause(Box::new(Block(inner.into())), Box::new(cond)),
                            [].into(),
                            Some(Box::new(Block([brk].into()))),
                        );
                        let def = Node(
                            NodeKind::Define(
                                [(((temp, span), [].into(), None), span)].into(),
                                [value].into(),
                                false,
                                false,
                            ),
                            span,
                        );
                        (
                            span * NodeKind::Literal(ConstValue::Bool(true)),
                            Block([def, Node(NodeKind::If(if_), span)].into()),
                        )
                    } else {
                        (cond, body)
                    };

                    NodeKind::While(Box::new(cond), Box::new(body), banged, label)
                }
                TokenKind::Do => {
                    self.next_token()?;
                    let banged = self.then(TokenKind::Bang)?;
                    let label = self.label()?;
                    NodeKind::Do(Box::new(self.block([TokenKind::End])?), banged, label)
                }
                TokenKind::Type => {
                    self.next_token()?;
                    self.ty_def(None)?
                }
                TokenKind::Export => {
                    self.next_token()?;
                    let start = self.current_span;
                    let exported = if self.then(TokenKind::Type)? {
                        self.ty_def(None)?
                    } else {
                        self.def([].into())?
                    };
                    NodeKind::Export(Box::new(
                        self.stmt_end(exported, start)
                    ))
                }
            }
            else: {
                let expr = must!(self.expr())?;
                // `...` stands for the extra arguments inside a call, never for
                // a statement of its own: `values...` is a typo, not a spread.
                if matches!(&expr.0, NodeKind::VarArg) {
                    return Err(self.err(DukaParserError::UnexpectedToken {
                        got: "...".into(),
                        expected: "<stmt>".into(),
                    }));
                }
                Self::expr_to_stmt(expr)
            }
        );
        Ok(Some(self.stmt_end(kind, start_span)))
    }

    // Must!, `type function <name>` is consumed already
    fn type_function(&mut self) -> Result<(Box<[TypeFnParam]>, FuncBody), DukaSpannedError> {
        let saved = self.typing_context;
        self.typing_context = true;
        // A type function takes types as arguments -- in a type context a type
        // is a value like any other -- so it declares no type parameters of
        // its own. The variables it works with are its parameters.
        if matches!(self.peek_token(0)?.0, TokenKind::Less) {
            return Err(self.err(DukaParserError::UnexpectedToken {
                got: "<".into(),
                expected: "a type function does not take type parameters".into(),
            }));
        }
        let params = between!(self:
            must opt(self.type_fn_params().map(|b| b.into_vec()))[vec![]]
            in LParen, RParen
        );
        let body = self.function_body_tail(vec![], vec![], false, true, false)?;

        self.typing_context = saved;
        Ok((params.into_boxed_slice(), body))
    }

    /// `type_function` for a caller whose `(params)` are read already, which
    /// `ty_def` reads before it knows whether the form is `= ty` or a block.
    fn type_function_body(
        &mut self,
        declared: bool,
        is_concept: bool,
    ) -> Result<FuncBody, DukaSpannedError> {
        let saved = self.typing_context;
        self.typing_context = true;
        if matches!(self.peek_token(0)?.0, TokenKind::Less) {
            return Err(self.err(DukaParserError::UnexpectedToken {
                got: "<".into(),
                expected: "a type function does not take type parameters, you can simply pass types like values via \"()\" in type-context".into(),
            }));
        }
        let body = self.function_body_tail(vec![], vec![], declared, true, is_concept)?;
        self.typing_context = saved;
        Ok(body)
    }

    /// Whether the next token is one of `names`, and consumes it if so.
    fn then_ident(&mut self, names: &[&str]) -> Result<bool, DukaSpannedError> {
        let hit =
            matches!(&self.peek_token(0)?.0, TokenKind::Ident(n) if names.contains(&n.as_str()));
        if hit {
            self.next_token()?;
        }
        Ok(hit)
    }

    fn pattern_type(&mut self) -> Result<TypePatternDesc, DukaSpannedError> {
        let mut left = self.pattern_type_and()?;
        while self.then(TokenKind::Or)?
            || self.then(TokenKind::BitOr)?
            || self.then_ident(&["∨"])?
        {
            let right = self.pattern_type_and()?;
            let span = left.span() + right.span();
            left = TypePatternDesc::Or(Box::new(left), Box::new(right), span);
        }
        Ok(left)
    }

    fn pattern_type_and(&mut self) -> Result<TypePatternDesc, DukaSpannedError> {
        let mut left = self.pattern_type_atom()?;
        while self.then(TokenKind::And)?
            || self.then(TokenKind::BitAnd)?
            || self.then_ident(&["∧"])?
        {
            let right = self.pattern_type_atom()?;
            let span = left.span() + right.span();
            left = TypePatternDesc::And(Box::new(left), Box::new(right), span);
        }
        Ok(left)
    }

    /// The comparison a token writes, in words or in symbols.
    fn cmp_token(op: &TokenKind) -> Option<CmpOp> {
        Some(match op {
            TokenKind::Greater => CmpOp::Gt,
            TokenKind::GreaterEqual => CmpOp::Ge,
            TokenKind::Less => CmpOp::Lt,
            TokenKind::LessEqual => CmpOp::Le,
            TokenKind::Equal => CmpOp::Eq,
            TokenKind::NotEqual => CmpOp::Ne,
            TokenKind::Ident(n) if n == "≤" => CmpOp::Le,
            TokenKind::Ident(n) if n == "≥" => CmpOp::Ge,
            TokenKind::Ident(n) if n == "≠" => CmpOp::Ne,
            _ => return None,
        })
    }

    fn peek_cmp(&mut self) -> Result<Option<CmpOp>, DukaSpannedError> {
        Ok(Self::cmp_token(&self.peek_token(0)?.0))
    }

    fn take_cmp(&mut self) -> Result<Option<CmpOp>, DukaSpannedError> {
        let Some(op) = self.peek_cmp()? else {
            return Ok(None);
        };
        self.next_token()?;
        Ok(Some(op))
    }

    fn peek_is_inf(&mut self, at: usize) -> Result<bool, DukaSpannedError> {
        Ok(matches!(&self.peek_token(at)?.0, TokenKind::Ident(i) if i == "∞"))
    }

    /// One end of an interval: a number, or `∞` / `-∞` for no end.
    fn interval_end(&mut self, low: bool) -> Result<Option<Expr>, DukaSpannedError> {
        if low && matches!(&self.peek_token(0)?.0, TokenKind::Minus) && self.peek_is_inf(1)? {
            self.next_token()?;
            self.next_token()?;
            return Ok(None);
        }
        if self.peek_is_inf(0)? {
            self.next_token()?;
            return Ok(None);
        }
        Ok(Some(must!(self.expr_limit(2, false))?))
    }

    /// `∈ [a, b)` -- the subject is one of a set, written as an interval.
    ///
    /// The brackets are the ends: `[` and `]` include, `(` and `)` exclude, and
    /// `∞` is no end at all. `∈ x` is the singleton set.
    fn pattern_set(&mut self, start: Span) -> Result<TypePatternDesc, DukaSpannedError> {
        let opened = self.peek_token(0)?.0.clone();
        let lo_open = match opened {
            TokenKind::LBracket => false,
            TokenKind::LParen => true,
            _ => {
                let value = must!(self.expr_limit(2, false))?;
                let span = start + self.current_span;
                return Ok(TypePatternDesc::Call(
                    cpar::PAT_EQ.into(),
                    [value].into(),
                    span,
                ));
            }
        };
        self.next_token()?;
        let lo = self.interval_end(true)?;
        self.must_token(TokenKind::Comma)?;
        let hi = self.interval_end(false)?;
        let closed = self.peek_token(0)?.0.clone();
        let hi_open = match closed {
            TokenKind::RBracket => false,
            TokenKind::RParen => true,
            other => {
                let got: Box<str> = other.name().into();
                return Err(self.err(DukaParserError::UnexpectedToken {
                    got,
                    expected: "`]` or `)`".into(),
                }));
            }
        };
        self.next_token()?;
        let span = start + self.current_span;
        let mut parts: Vec<TypePatternDesc> = vec![];
        if let Some(lo) = lo {
            parts.push(TypePatternDesc::Compare(
                if lo_open { CmpOp::Gt } else { CmpOp::Ge },
                Box::new(lo),
                span,
            ));
        }
        if let Some(hi) = hi {
            parts.push(TypePatternDesc::Compare(
                if hi_open { CmpOp::Lt } else { CmpOp::Le },
                Box::new(hi),
                span,
            ));
        }
        match parts.len() {
            // `(-∞, ∞)` is every value, which is the unbounded range.
            0 => Ok(TypePatternDesc::Call(
                cpar::PAT_RANGE.into(),
                [].into(),
                span,
            )),
            1 => Ok(parts.pop().expect("one part")),
            _ => {
                let hi = parts.pop().expect("two parts");
                let lo = parts.pop().expect("two parts");
                Ok(TypePatternDesc::And(Box::new(lo), Box::new(hi), span))
            }
        }
    }

    fn pattern_type_atom(&mut self) -> Result<TypePatternDesc, DukaSpannedError> {
        let start = self.current_span;
        // `forall <pred>` / `exists <pred>` quantify over the base's elements.
        let quant = match &self.peek_token(0)?.0 {
            TokenKind::Ident(n) if n == cpar::PAT_QUAT_ALL || n == cpar::PAT_QUAT_ALL_SYMBOL => {
                Some(Quant::ForAll)
            }
            TokenKind::Ident(n) if n == cpar::PAT_QUAT_ANY || n == cpar::PAT_QUAT_ANY_SYMBOL => {
                Some(Quant::Exists)
            }
            _ => None,
        };
        if let Some(q) = quant {
            self.next_token()?;
            let inner = self.pattern_type_atom()?;
            return Ok(TypePatternDesc::Quant(
                q,
                Box::new(inner),
                start + self.current_span,
            ));
        }
        if self.then(TokenKind::Not)? || self.then_ident(&["¬"])? {
            let inner = self.pattern_type_atom()?;
            return Ok(TypePatternDesc::Not(
                Box::new(inner),
                start + self.current_span,
            ));
        }
        // A parenthesized predicate groups `and`/`or` the way the reader expects.
        if self.then(TokenKind::LParen)? {
            let inner = self.pattern_type()?;
            self.must_token(TokenKind::RParen)?;
            return Ok(inner);
        }
        // `∈ {…}`: the subject is a member of the set written next.
        if self.then_ident(&["∈"])? {
            return self.pattern_set(start);
        }

        if match &self.peek_token(0)?.0 {
            TokenKind::Ident(n) if n == cpar::PAT_LEN_ID => true,
            TokenKind::Length => true,
            _ => false,
        } && Self::cmp_token(&self.peek_token(1)?.0).is_some()
        {
            self.next_token()?; // len or #
            let op = self.take_cmp()?.expect("peeked");
            let arg = must!(self.expr_limit(2, false))?;
            return Ok(TypePatternDesc::LenCompare(
                op,
                Box::new(arg),
                start + self.current_span,
            ));
        }

        if let Some(op) = self.take_cmp()? {
            let arg = must!(self.expr_limit(2, false))?;
            return Ok(TypePatternDesc::Compare(
                op,
                Box::new(arg),
                start + self.current_span,
            ));
        }

        let ident = match &self.peek_token(0)?.0 {
            TokenKind::Ident(n) => Some(n.clone()),
            _ => None,
        };
        if let Some(name) = ident
            && matches!(&self.peek_token(1)?.0, TokenKind::LParen)
        {
            let known = cpar::TYPE_PATS.contains(&name.as_str());
            if !known {
                return Err(self.err(DukaParserError::UnexpectedToken {
                    got: name.into(),
                    expected: "a pattern predicate name".into(),
                }));
            }
            self.next_token()?;
            self.next_token()?;
            // `field(name, <pred>)` takes a predicate where the others take
            // values, so its second argument is read by the pattern grammar.
            if name == cpar::PAT_FIELD {
                let target = must!(self.expr_limit(2, false))?;
                self.must_token(TokenKind::Comma)?;
                let inner = self.pattern_type()?;
                self.must_token(TokenKind::RParen)?;
                return Ok(TypePatternDesc::Field(
                    Box::new(target),
                    Box::new(inner),
                    start + self.current_span,
                ));
            }
            let mut args = vec![];
            if !self.lookahead_token(TokenKind::RParen, 0)? {
                loop {
                    let arg = must!(self.expr_limit(2, false))?;
                    args.push(arg);
                    if !self.then(TokenKind::Comma)? {
                        break;
                    }
                }
            }
            self.must_token(TokenKind::RParen)?;
            return Ok(TypePatternDesc::Call(
                name.into_boxed_str(),
                args.into_boxed_slice(),
                start + self.current_span,
            ));
        }

        let left = must!(self.expr_limit(11, false))?;
        let span = left.1;
        if self.then(TokenKind::RangeInclusive)? {
            let right = must!(self.expr_limit(11, false))?;
            let span = span + right.1;
            return Ok(TypePatternDesc::Range(
                Box::new(left),
                Box::new(right),
                true,
                span,
            ));
        }
        if self.then(TokenKind::Concat)? {
            let right = must!(self.expr_limit(11, false))?;
            let span = span + right.1;
            return Ok(TypePatternDesc::Range(
                Box::new(left),
                Box::new(right),
                false,
                span,
            ));
        }
        // `0 ≤ _ < 10`: the comparison written around the subject, the way a
        // proposition chains its inequalities. `_` is the subject.
        if self.peek_cmp()?.is_some()
            && matches!(&self.peek_token(1)?.0, TokenKind::Ident(n) if n == "_")
        {
            let op = self.take_cmp()?.expect("peeked");
            self.next_token()?; // _
            let first = TypePatternDesc::Compare(op.flip(), Box::new(left), span);
            return match self.take_cmp()? {
                Some(second) => {
                    let right = must!(self.expr_limit(11, false))?;
                    let right_span = right.1;
                    let second = TypePatternDesc::Compare(second, Box::new(right), right_span);
                    let span = first.span() + second.span();
                    Ok(TypePatternDesc::And(
                        Box::new(first),
                        Box::new(second),
                        span,
                    ))
                }
                None => Ok(first),
            };
        }
        Ok(TypePatternDesc::Call(
            cpar::PAT_EQ.into(),
            [left].into(),
            span,
        ))
    }

    /// Turns `Expr(TypeLit(Named(n)))` back into `Base(n)` at the head of a type
    /// context call, leaving suffixes that were written after the dot intact.
    fn lift_type_literal_path(expr: Expr) -> Expr {
        let Node(kind, span) = expr;
        let NodeKind::Access(path) = kind else {
            return Node(kind, span);
        };
        fn lift(path: Path) -> Path {
            match path {
                Path::Chain(base, suffix) => match &*base {
                    Path::Expr(expr) => match &expr.0 {
                        NodeKind::TypeLit(TypeDesc::Named(name, s)) => {
                            Path::Chain(Box::new(Path::Base((name.to_string(), *s))), suffix)
                        }
                        _ => Path::Chain(base, suffix),
                    },
                    _ => Path::Chain(base, suffix),
                },
                other => other,
            }
        }
        Node(NodeKind::Access(Box::new(lift(*path))), span)
    }

    /// The right-hand side of `type A = ...`. Most of them are plain type
    /// annotations, but type-level binary expressions are written without
    /// parentheses too: if the annotation leaves an operator behind, read the
    /// whole thing as an expression.
    fn type_def_value(&mut self) -> Result<TypeDesc, DukaSpannedError> {
        let saved_tokens = self.tokens.clone();
        let saved_index = self.token_index;
        let saved_span = self.current_span;
        let saved_default = self.config.default_nonnilable;
        self.config.default_nonnilable = true;
        let parsed = self.parse_type_annotation();
        self.config.default_nonnilable = saved_default;
        let continuation = matches!(
            self.peek_token(0),
            Ok((tk, _))
                if tk.is_binop() && !matches!(tk, TokenKind::BitOr | TokenKind::BitAnd)
        );
        match parsed {
            Ok(ty) if !continuation => Ok(ty),
            _ => {
                self.tokens = saved_tokens;
                self.token_index = saved_index;
                self.current_span = saved_span;
                self.config.default_nonnilable = true;
                let parsed = self.concept_expr();
                self.config.default_nonnilable = saved_default;
                parsed.map(|expr| TypeDesc::Expr(Box::new(expr)))
            }
        }
    }

    fn ty_def(&mut self, attrs: Option<Attrs>) -> Result<NodeKind, DukaSpannedError> {
        let is_declared = attrs
            .as_ref()
            .is_some_and(|attrs| has_attr(attrs, catt::DECLARE));
        let is_concept = attrs
            .as_ref()
            .is_some_and(|attrs| has_attr(attrs, catt::CONCEPT));
        Ok(if self.then(TokenKind::Function)? {
            let (name, span) = self.must_type_name()?;

            matches!(self.peek_token(0)?.0, TokenKind::Less).then_error(|| {
                self.err(DukaParserError::UnexpectedToken {
                    got: "<".into(),
                    expected: "a type function does not take type parameters".into(),
                })
            })?;

            let params = between!(self:
                must opt(self.type_fn_params().map(|b| b.into_vec()))[vec![]]
                in LParen, RParen
            );

            let attr_name: AttrName = (((name, span), attrs.unwrap_or_default()), span);

            if self.then(TokenKind::Assign)? {
                let ty = self.type_def_value()?;

                NodeKind::InlineTypeFunction(attr_name, params.into_boxed_slice(), Box::new(ty))
            } else {
                let body = self.type_function_body(is_declared, is_concept)?;
                NodeKind::TypeFunction(attr_name, params.into_boxed_slice(), Box::new(body))
            }
        } else {
            let (name, name_span) = self.must_type_name()?;
            self.must_token(TokenKind::Assign)?;
            let ty = self.type_def_value()?;
            NodeKind::TypeAlias(
                (((name, name_span), attrs.unwrap_or_default()), name_span),
                Box::new(ty),
            )
        })
    }

    /// Object, function and variables definitions
    fn def(&mut self, attrs: Attrs) -> Result<NodeKind, DukaSpannedError> {
        let global = oneof![if self.then(TokenKind::Local)? {
            false
        } else if self.then(TokenKind::Global)? {
            true
        } else {
            // an object / enum declaration is always global, whatever prefix is written in front of it
            matches!(self.peek_token(0)?.0, TokenKind::Object | TokenKind::Enum)
                || !self.config.var_default_local
        }];
        self.pure_def(global, attrs)
    }

    /// Object, function and variables definitions, without `local global export`
    fn pure_def(&mut self, global: bool, attrs: Attrs) -> Result<NodeKind, DukaSpannedError> {
        Ok(oneof! {if self.then(TokenKind::Object)? {
            NodeKind::Object(Box::new(self.object(global, attrs)?))
        } else if self.then(TokenKind::Enum)? {
            NodeKind::Enum(Box::new(self.enum_(global, attrs)?))
        } else if self.then(TokenKind::Function)? {
            self.function(global, attrs)?
        } else if matches!(self.peek_token(0)?.0, TokenKind::LBrace | TokenKind::LBracket)
            || (matches!(self.peek_token(0)?.0, TokenKind::Ident(_))
                && matches!(self.peek_token(1)?.0, TokenKind::Dot))
        {
            self.destruct_var(global)?
        } else {
            let banged = self.then(TokenKind::Bang)?;
            self.attr_var(global, banged, attrs)?
        }})
    }

    fn match_block(&mut self, must_else: bool) -> Result<Match, DukaSpannedError> {
        let target = must!(self.expr())?;

        self.must_token(TokenKind::Then)?;

        let mut clauses = vec![];
        let mut has_else_arm = false;
        many! {
            loop:

            if self.then(TokenKind::End)? {
                (must_else && !has_else_arm).then_error(||
                    self.err(
                        DukaParserError::UnexpectedToken {
                            got: TokenKind::End.name().into(),
                            expected: TokenKind::Else.name().into()
                        }
                    )
                )?;
                return Ok(Match(Box::new(target), clauses.into(), None))
            }
            if matches!(self.peek_token(0)?.0, TokenKind::Else)
                && matches!(self.peek_token(1)?.0, TokenKind::Arrow)
            {
                clauses.push(self.match_clause()?);
                has_else_arm = true;
                continue;
            }
            if self.then(TokenKind::Else)? {
                break
            }

            let clause = self.match_clause()?;
            clauses.push(clause);
        }

        let else_clause = self.block([TokenKind::End])?;

        Ok(Match(
            Box::new(target),
            clauses.into(),
            Some(Box::new(else_clause)),
        ))
    }

    fn match_clause(&mut self) -> Result<MatchClause, DukaSpannedError> {
        let pattern = if self.then(TokenKind::Else)? {
            PatternTerm::Bind((cpar::DISCARD.to_owned(), self.current_span), None)
        } else {
            self.match_pattern(0)?
        };

        let guard = opt![
            self then If: {
                let expr = must!(self.expr())?;
                Some(expr)
            }
            else: None
        ];

        self.must_token(TokenKind::Arrow)?;

        let block = oneof!(if:
            case self.then(TokenKind::Do)? => {
                let block = self.block([TokenKind::End])?;
                opt![self then SemiColon];
                block
            },
            else:
                let Node(expr, span) = must!(self.expr())?;
                self.must_token(TokenKind::SemiColon)?;
                let stmt = NodeKind::Return(Box::new([Node(expr, span)]), false);
                Block(Box::new([Node(stmt, span)]))
        );

        Ok(MatchClause((pattern, guard.map(Box::new)), Box::new(block)))
    }

    fn match_pattern(&mut self, limit: u8) -> Result<PatternTerm, DukaSpannedError> {
        let mut pattern = self.match_atom_pattern()?;

        Ok(many! {
            loop:
            let (tk, _) = self.peek_token(0)?;

            if !tk.is_patop() {
                break pattern
            }

            if let Some((op, (l, r))) = get_patop_info(tk)
            {
                if l <= limit {
                    break pattern
                }

                // consume op
                self.next_token()?;
                let right = self.match_pattern(r)?;
                pattern = PatternTerm::Compound(Box::new(pattern), Box::new(right), op);
            } else {
                return Err(
                    DukaSpannedError::new( DukaParserError::UnknownOperator(tk.name().into()).into(),  self.current_span,  self.source_info.clone())
                )
            }
        })
    }

    fn match_atom_pattern(&mut self) -> Result<PatternTerm, DukaSpannedError> {
        if !self.typing_context
            && matches!(self.peek_token(0)?.0, TokenKind::Ident(_))
            && matches!(
                self.peek_token(1)?.0,
                TokenKind::Dot | TokenKind::LParen | TokenKind::Less
            )
        {
            let (base, start) = must!(self.expect_ident())?;
            let mut path = Path::Base((base, start));
            let targs = if self.peek_token(0)?.0 == TokenKind::Less {
                self.next_token()?;
                self.ty_par_list()?.into_boxed_slice()
            } else {
                [].into()
            };
            while self.then(TokenKind::Dot)? {
                let name = self.must_ident()?;
                path = path + PathSuffix::Dot(name);
            }
            self.must_token(TokenKind::LParen)?;
            let mut args = vec![];
            if !self.then(TokenKind::RParen)? {
                loop {
                    args.push(self.match_pattern(0)?);
                    if self.then(TokenKind::RParen)? {
                        break;
                    }
                    self.must_token(TokenKind::Comma)?;
                }
            }
            return Ok(PatternTerm::Variant(path, targs, args.into()));
        }
        if self.typing_context
            && let TokenKind::Ident(_) = self.peek_token(0)?.0
            && let TokenKind::LParen = self.peek_token(1)?.0
        {
            let name = if self.then(TokenKind::Function)? | self.then(TokenKind::Fn)? {
                (ctype::FUN.to_owned(), self.current_span)
            } else if self.then(TokenKind::Object)? {
                (ctype::OBJ.to_owned(), self.current_span)
            } else {
                self.must_ident()?
            };
            self.next_token()?;
            let mut args = vec![];
            if !self.then(TokenKind::RParen)? {
                loop {
                    args.push(self.match_pattern(0)?);
                    if self.then(TokenKind::RParen)? {
                        break;
                    }
                    self.must_token(TokenKind::Comma)?;
                }
            }
            return Ok(PatternTerm::Type(name, args.into()));
        }
        Ok(oneof!(
            try match self.peek_token(0)?.0 => {
                TokenKind::Pipeline(ref pl) => {
                    let pl = pl.clone();
                    self.next_token()?;
                    let func = must!(self.atom_exp(true))?;
                    let sub = if self.then(TokenKind::Then)? {
                        Some(Box::new(self.match_pattern(0)?))
                    } else {
                        None
                    };
                    PatternTerm::Call(pl, Box::new(func), sub)
                },
                TokenKind::LParen => between!(self:
                    must nonempty(self.match_pattern(0))
                    in LParen, RParen
                ),
                TokenKind::LBracket => between!(self:
                    must opt(self.match_atom_arrtab_pattern(true))[PatternTerm::Table(Box::new([]))]
                    in LBracket, RBracket
                ),
                TokenKind::LBrace => between!(self:
                    must opt(self.match_atom_arrtab_pattern(false))[PatternTerm::Array(Box::new([]))]
                    in LBrace, RBrace
                ),
                TokenKind::Not => {
                    self.next_token()?;
                    let inner = self.match_pattern(u8::MAX)?;
                    PatternTerm::Not(Box::new(inner))
                },
                TokenKind::Local => {
                    self.next_token()?;
                    let name = self.must_ident()?;
                    let ty = opt![self then
                        Colon: {
                            Some(self.parse_type_annotation()?)
                        } else: None
                    ];
                    PatternTerm::Bind(name, ty)
                }

                ref t if t.is_compare() => {
                    let tk = self.next_token()?;
                    let Some((op, _)) = get_binop_info(&tk.0) else {
                        return Err(DukaSpannedError::new( DukaParserError::UnknownOperator(tk.0.name().into()).into(),  self.current_span,  self.source_info.clone()))
                    };
                    let right = must!(self.atom_exp(true))?;
                    PatternTerm::Compare(op, Box::new(right))
                }
            } else:
                let expr = must!(self.atom_exp(true))?;
                PatternTerm::Constant(Box::new(expr))
        ))
    }

    /// Table or Array
    fn match_atom_arrtab_pattern(&mut self, array: bool) -> Result<PatternTerm, DukaSpannedError> {
        if array {
            let mut items = vec![];

            items.push(self.match_array_pattern()?);

            many! {
                self then Comma or SemiColon:
                items.push(self.match_array_pattern()?);
            }
            Ok(PatternTerm::Array(items.into()))
        } else {
            let mut fields = vec![];

            fields.push(self.match_field_pattern()?);

            many! {
                self then Comma or SemiColon:
                fields.push(self.match_field_pattern()?);
            }

            Ok(PatternTerm::Table(fields.into()))
        }
    }

    /// must!
    fn match_array_pattern(&mut self) -> Result<PatternArrayTerm, DukaSpannedError> {
        Ok(oneof!(if self.then(TokenKind::Dots)? {
            PatternArrayTerm::DiscardMany
        } else if self
            .expect(|t| matches!(t, TokenKind::Ident(id) if id == cpar::DISCARD))?
            .is_some()
        {
            PatternArrayTerm::Discard(opt![
                self then Multiply: {
                    let TokenKind::Int(times) = self
                        .must(|t| matches!(t, TokenKind::Int(..)), cpar::INT)?
                        .0
                    else {
                        unreachable!()
                    };
                    times as usize
                }
                else: 1
            ])
        } else {
            let term = self.match_pattern(0)?;
            PatternArrayTerm::Term(term)
        }))
    }

    fn match_field_pattern(&mut self) -> Result<PatternFieldTerm, DukaSpannedError> {
        Ok(oneof!(if self.then(TokenKind::LBracket)? {
            let key = must!(self.expr())?;

            self.must_token(TokenKind::RBracket)?;
            self.must_token(TokenKind::Assign)?;

            let pattern = self.match_pattern(0)?;

            PatternFieldTerm::Expr(key, pattern)
        } else if self.lookahead_token(TokenKind::Assign, 1)? {
            let key = self.must_ident()?;
            self.must_token(TokenKind::Assign)?;

            let pattern = self.match_pattern(0)?;

            PatternFieldTerm::Named(key, pattern)
        } else {
            PatternFieldTerm::Array(self.match_array_pattern()?)
        }))
    }

    fn enum_(&mut self, global: bool, attrs: Attrs) -> Result<EnumDef, DukaSpannedError> {
        let name = self.must_ident()?;

        let type_params = self.opt_ty_par_def_list()?;

        let mut repr = opt![
            self then Colon: { Some(self.parse_annotated(0)?) } else: None
        ];
        if repr.is_none() && has_attr(&attrs, catt::FLAGS) {
            repr = Some(TypeDesc::Pure(Type::Int));
        }

        let params = between!(self:
            try[vec![]] opt(self.par_list(false, true))[vec![]]
            in LParen, RParen
        );
        let object_like = !params.is_empty();

        let mut variants = vec![];
        loop {
            match self.peek_token(0)?.0 {
                TokenKind::End => break,
                TokenKind::Comma | TokenKind::SemiColon => {
                    self.next_token()?;
                }
                _ => variants.push(self.enum_variant(object_like)?),
            }
        }
        self.must_token(TokenKind::End)?;

        Ok(EnumDef {
            global,
            attrs,
            name,
            type_params: type_params.into(),
            repr,
            params: params.into(),
            variants: variants.into(),
        })
    }

    fn enum_payload_types(&mut self) -> Result<Vec<Param>, DukaSpannedError> {
        let mut res = vec![];
        let saved = self.in_type_args;
        self.in_type_args = true;
        let result = (|| {
            loop {
                let ty = self.parse_annotated(0)?;
                let n = format!("_v{}", res.len());
                res.push(Param::Named((n, self.current_span), Some(ty), None));
                if self.then(TokenKind::Comma)? {
                    continue;
                }
                break;
            }
            Ok(res)
        })();
        self.in_type_args = saved;
        result
    }

    fn enum_payload_fields(&mut self) -> Result<Vec<Param>, DukaSpannedError> {
        let mut res = vec![];
        loop {
            let name = self.must_ident()?;
            self.must_token(TokenKind::Colon)?;
            let ty = self.parse_annotated(0)?;
            res.push(Param::Named(name, Some(ty), None));
            if self.then(TokenKind::Comma)? {
                continue;
            }
            break;
        }
        Ok(res)
    }

    fn enum_variant(&mut self, object_like: bool) -> Result<EnumVariant, DukaSpannedError> {
        let name = self.must_ident()?;
        if object_like && let Some(args) = self.args()? {
            return Ok(EnumVariant::Value(name, args.into()));
        }
        let (params, named) = match self.peek_token(0)?.0 {
            TokenKind::LParen => (
                between!(self:
                    try[vec![]] opt(self.enum_payload_types())[vec![]]
                    in LParen, RParen
                ),
                false,
            ),
            TokenKind::LBrace => (
                between!(self:
                    try[vec![]] opt(self.enum_payload_fields())[vec![]]
                    in LBrace, RBrace
                ),
                true,
            ),
            _ => {
                let value =
                    opt![self then Assign: { Some(Box::new(must!(self.expr())?)) } else: None];
                return Ok(EnumVariant::Field(name, value));
            }
        };
        Ok(EnumVariant::Function(name, params.into(), named))
    }

    fn object(&mut self, global: bool, attrs: Attrs) -> Result<ObjectDef, DukaSpannedError> {
        let name = self.must_ident()?;

        let generics = self.opt_ty_par_def_list()?;

        let mut properties = between!(self:
            try[vec![]] opt(self.par_list(false, true))[vec![]]
            in LParen, RParen
        )
        .into_iter()
        .map(|p| match p {
            Param::Named(n, ty, v) => ObjectProperty::NameValue(n, v, ty),
            _ => todo!(),
        })
        .collect::<Vec<_>>();

        let (base, base_args) = opt![
            self then Extends:
            {
                let name = self.must_ident()?;
                let args = self.args()?.map(|args| args.into_boxed_slice());
                (Some(name), args)
            }
            else: (None, None)
        ];

        let mut static_methods = vec![];
        let mut methods = vec![];

        many! {
            loop:
            oneof! {if:
                case self.peek_token_doc(0)?.0.is_attr() => {
                    let attrs = self.attrs(true)?;
                    self.must_token(TokenKind::Function)?;
                    let is_static = !self.then(TokenKind::Colon)?;
                    let name = self.must_ident()?;
                    let body = self.function_body(has_attr(&attrs, catt::DECLARE))?;
                    let func = (name, attrs, body);

                    if is_static {
                        static_methods.push(func);
                    } else {
                        methods.push(func);
                    }
                },
                case self.then(TokenKind::Function)? => {
                    let is_static = !self.then(TokenKind::Colon)?;
                    let name = self.must_ident()?;
                    let body = self.function_body(false)?;
                    let func = (name, [].into(), body);

                    if is_static {
                        static_methods.push(func);
                    } else {
                        methods.push(func);
                    }
                },
                case self.then(TokenKind::LBracket)? => {
                    let key = must!(self.expr())?;
                    self.must_token(TokenKind::RBracket)?;
                    let ty = opt![
                        self then Colon: {
                            Some(self.parse_type_annotation()?)
                        }
                        else: None
                    ];
                    let val = opt![
                        self then Assign: {
                            Some(must!(self.expr())?)
                        }
                        else: None
                    ];
                    properties.push(ObjectProperty::KeyValue(Box::new(key), val.map(Box::new), ty))
                },
                case Self::is_name(&self.peek_token(0)?.0) => {
                    let key = self.must_ident()?;
                    let ty = opt![
                        self then Colon: {
                            Some(self.parse_type_annotation()?)
                        }
                        else: None
                    ];
                    let val = opt![
                        self then Assign: {
                            Some(must!(self.expr())?)
                        }
                        else: None
                    ];
                    properties.push(ObjectProperty::NameValue(key, val.map(Box::new), ty));
                }
                else: break
            }
        }

        self.must_token(TokenKind::End)?;

        Ok(ObjectDef {
            global,
            name,
            attrs,
            base,
            base_args,
            type_params: generics.into(),
            properties: properties.into(),
            static_methods: static_methods.into(),
            methods: methods.into(),
        })
    }

    fn function(&mut self, global: bool, attrs: Attrs) -> Result<NodeKind, DukaSpannedError> {
        let name = must!(self.func_name())?;
        let body = self.function_body(has_attr(&attrs, catt::DECLARE))?;
        Ok(NodeKind::FunctionDecl(name, attrs, Box::new(body), global))
    }

    #[inline]
    /// `?? expr`: the fallback a pattern term takes when its slot is nil.
    fn destruct_default(&mut self) -> Result<Option<Box<Expr>>, DukaSpannedError> {
        if self.then(TokenKind::NilOr)? {
            Ok(Some(Box::new(must!(self.expr())?)))
        } else {
            Ok(None)
        }
    }

    /// A nested pattern followed by `: T` and/or `?? d` is a `Group`; without
    /// either it stays a plain `Term`.
    fn group_suffix(&mut self, term: DestructingTerm) -> Result<DestructingTerm, DukaSpannedError> {
        let DestructingTerm::Term(inner) = term else {
            return Ok(term);
        };
        let ty = self.type_annotation()?;
        let dv = self.destruct_default()?;
        if ty.is_some() || dv.is_some() {
            Ok(DestructingTerm::Group(Box::new(inner), ty, dv))
        } else {
            Ok(DestructingTerm::Term(inner))
        }
    }

    /// `{ a = {x}: T }`: the annotation written before `=` belongs to the
    /// nested term the field flows into.
    fn with_annotation(term: DestructingTerm, ty: Option<TypeDesc>) -> DestructingTerm {
        let Some(ty) = ty else { return term };
        match term {
            DestructingTerm::Term(inner) => DestructingTerm::Group(Box::new(inner), Some(ty), None),
            DestructingTerm::Group(inner, None, dv) => DestructingTerm::Group(inner, Some(ty), dv),
            DestructingTerm::Bind(name, None, dv) => DestructingTerm::Bind(name, Some(ty), dv),
            other => other,
        }
    }

    fn destruct_term(&mut self) -> Result<DestructingTerm, DukaSpannedError> {
        let term = oneof! {
            if self.then(TokenKind::LBrace)? {
                let mut items = vec![];
                many! {loop:
                    if self.then(TokenKind::RBrace)? {
                        break
                    }

                    let name = must!(self.simple_name())?;
                    let td = self.type_annotation()?;

                    let term = if self.then(TokenKind::Assign)? {
                        let term = self.destruct_term()?;
                        Self::with_annotation(term, td)
                    }
                    else if name.0 == cpar::DISCARD {
                        // `{ a, _ }` reads the field `a` and drops the next one
                        let span = name.1 + self.current_span;
                        let _ = self.destruct_default()?;
                        DestructingTerm::Ignored(span, td)
                    }
                    else {
                        let dv = self.destruct_default()?;
                        DestructingTerm::Bind(name.clone(), td, dv)
                    };
                    items.push(DestructingTableTerm(name, term));

                    if self.then(TokenKind::RBrace)? {
                        break
                    }
                    self.must_token(TokenKind::Comma)?;
                }
                DestructingTerm::Term(Destructuring::Table(
                    items.into_boxed_slice()
                ))
            }
            else if matches!(self.peek_token(0)?.0, TokenKind::Ident(_))
                && matches!(
                    self.peek_token(1)?.0,
                    TokenKind::Dot | TokenKind::LParen
                )
            {
                let (base, start) = must!(self.expect_ident())?;
                let mut path = Path::Base((base, start));
                let args = if self.peek_token(0)?.0 == TokenKind::Less {
                    self.next_token()?;
                    self.ty_par_list()?.into_boxed_slice()
                } else {
                    [].into()
                };
                while self.then(TokenKind::Dot)? {
                    let name = self.must_ident()?;
                    path = path + PathSuffix::Dot(name);
                }
                self.must_token(TokenKind::LParen)?;
                let items: Vec<DestructingTerm> = list!(self:
                    by Comma separate (self.destruct_term())
                    nonempty
                );
                self.must_token(TokenKind::RParen)?;
                DestructingTerm::Term(Destructuring::Variant(path, args, items.into_boxed_slice()))
            }
            else if self.then(TokenKind::LBracket)? {
                let items: Vec<DestructingTerm> = list!(self:
                    by Comma separate (self.destruct_term())
                    nonempty
                );
                self.must_token(TokenKind::RBracket)?;
                DestructingTerm::Term(Destructuring::Array(
                    items.into_boxed_slice()
                ))
            }
            else {
                // `_` reads a place and drops it, and `...` takes what is left.
                // Neither is a name: a name would be in scope after the statement.
                let span = self.current_span;
                if self.then(TokenKind::Dots)? {
                    let name = if matches!(self.peek_token(0)?.0, TokenKind::Ident(_)) {
                        let (name, _) = must!(self.simple_name())?;
                        Some((name, span))
                    } else {
                        None
                    };
                    return Ok(DestructingTerm::Rest(name, span));
                }
                self.then(TokenKind::Local)?;

                let name = must!(self.simple_name())?;
                let td = self.type_annotation()?;

                if name.0 == cpar::DISCARD {
                    let _ = self.destruct_default()?;
                    return Ok(DestructingTerm::Ignored(name.1 + self.current_span, td));
                }

                let dv = self.destruct_default()?;
                DestructingTerm::Bind(name, td, dv)
            }
        };
        self.group_suffix(term)
    }

    /// # `{` or `[` is NOT comsumed
    fn destruct_var(&mut self, global: bool) -> Result<NodeKind, DukaSpannedError> {
        let term = self.destruct_term()?;
        self.must_token(TokenKind::Assign)?;
        let expr = must!(self.expr())?;
        let else_block =
            opt![self then Else: { Some(Box::new(self.block([TokenKind::End])?)) } else: None];

        let span = expr.1;
        // `x: T ?? d = expr` is a plain binding whose value falls back to d.
        if let DestructingTerm::Bind((n, s), td, dv) = term {
            let value = match dv {
                Some(dv) => Node(NodeKind::Binary(Box::new(expr), dv, BinOp::NilOr), span),
                None => expr,
            };
            return Ok(NodeKind::Define(
                [(((n, s), [].into(), td), s)].into(),
                [value].into(),
                global,
                false,
            ));
        }

        let (destruct, top_ty, top_dv) = match term {
            DestructingTerm::Term(d) => (d, None, None),
            DestructingTerm::Group(d, ty, dv) => (*d, ty, dv),
            DestructingTerm::Ignored(..) | DestructingTerm::Rest(..) => {
                return Err(self.err(DukaParserError::UnexpectedToken {
                    got: "_".into(),
                    expected: "a name, or a pattern of { } and [ ]".into(),
                }));
            }
            DestructingTerm::Bind(..) => unreachable!("handled above"),
        };

        if let Some(else_block) = else_block {
            // A condition pattern tests; a fallback would silently invent the
            // value the test is about, so it is refused here.
            if top_dv.is_some() || Self::destruct_has_default(&destruct) {
                return Err(self.err(DukaParserError::UnexpectedToken {
                    got: "??".into(),
                    expected: "a condition pattern without a default".into(),
                }));
            }
            let temp = csugar::MATCHEE.to_owned();
            let mut cond = self.destruct_cond(&destruct, span);
            if let Some(ty) = top_ty {
                let target = Node(
                    NodeKind::Access(Box::new(Path::Base((temp.clone(), span)))),
                    span,
                );
                cond = span
                    * NodeKind::Binary(
                        Box::new(cond),
                        Box::new(Self::_is_call(ty, target, span)),
                        BinOp::And,
                    );
            }
            let temp_expr = Node(
                NodeKind::Access(Box::new(Path::Base((temp.clone(), span)))),
                span,
            );
            let if_ = If(
                IfClause(
                    Box::new(Block(
                        [Node(
                            NodeKind::Destructing(destruct, Box::new(temp_expr), global),
                            span,
                        )]
                        .into(),
                    )),
                    Box::new(cond),
                ),
                [].into(),
                Some(else_block),
            );
            return Ok(NodeKind::Do(
                Box::new(Block(
                    [
                        Node(
                            NodeKind::Define(
                                [(((temp, span), [].into(), None), span)].into(),
                                [expr].into(),
                                false,
                                false,
                            ),
                            span,
                        ),
                        Node(NodeKind::If(if_), span),
                    ]
                    .into(),
                )),
                false,
                None,
            ));
        }

        // A whole-pattern annotation/default wraps the value in a temp first.
        if top_ty.is_some() || top_dv.is_some() {
            let temp = csugar::DESTRUCT_TABLE.to_owned();
            let value = match top_dv {
                Some(dv) => Node(NodeKind::Binary(Box::new(expr), dv, BinOp::NilOr), span),
                None => expr,
            };
            let temp_expr = Node(
                NodeKind::Access(Box::new(Path::Base((temp.clone(), span)))),
                span,
            );
            return Ok(NodeKind::Do(
                Box::new(Block(
                    [
                        Node(
                            NodeKind::Define(
                                [(((temp, span), [].into(), top_ty), span)].into(),
                                [value].into(),
                                false,
                                false,
                            ),
                            span,
                        ),
                        Node(
                            NodeKind::Destructing(destruct, Box::new(temp_expr), global),
                            span,
                        ),
                    ]
                    .into(),
                )),
                false,
                None,
            ));
        }

        Ok(NodeKind::Destructing(destruct, Box::new(expr), global))
    }

    /// `is.<T>(x)` as the parser writes a runtime type test; the desugarer
    /// lowers it to the checks the runtime can actually perform.
    fn _is_call(ty: TypeDesc, target: Expr, span: Span) -> Expr {
        let path =
            Path::Base((cpar::IS.to_owned(), span)) + PathSuffix::TypeArgs([ty].into(), span);
        Node(
            NodeKind::Call(
                Box::new(Node(NodeKind::Access(Box::new(path)), span)),
                [target].into(),
            ),
            span,
        )
    }

    fn attr_var(
        &mut self,
        global: bool,
        banged: bool,
        all_attrs: Attrs,
    ) -> Result<NodeKind, DukaSpannedError> {
        let vars: Vec<AttrTypedName> = self
            .attr_name_list()?
            .into_iter()
            .map(|((name, attrs, ty), span)| {
                let mut merged: Vec<Attr> = all_attrs.to_vec();
                merged.extend(attrs);
                ((name, merged.into(), ty), span)
            })
            .collect();

        Ok(NodeKind::Define(
            vars.into(),
            opt![
                self then Assign: {
                    let mut vals = vec![must!(self.expr())?];

                    many! {
                        self then Comma:
                        vals.push(must!(self.expr())?)
                    }

                    vals.into()
                }
                else: Box::new([])
            ],
            global,
            banged,
        ))
    }

    fn ret_stmt(&mut self) -> Result<Stmt, DukaSpannedError> {
        let start_span = self.current_span;
        // `return!` writes its short-circuit without a context method, and `!`
        // can only be its marker: no expression begins with it
        let banged = self.then(TokenKind::Bang)?;

        let exps = if self.then(TokenKind::SemiColon)? {
            vec![]
        } else {
            let result = opt![self.expr_list()]?.unwrap_or_default();
            opt![self then SemiColon];
            result
        };

        Ok(self.stmt_end(NodeKind::Return(exps.into(), banged), start_span))
    }

    fn destruct_cond(&self, destruct: &Destructuring, span: Span) -> Expr {
        let base = Path::Base((csugar::MATCHEE.to_owned(), span));
        self.cond_walk(destruct, base, span)
    }

    fn cond_and(&self, a: Expr, b: Expr, span: Span) -> Expr {
        span * NodeKind::Binary(Box::new(a), Box::new(b), BinOp::And)
    }

    fn cond_true(&self, span: Span) -> Expr {
        span * NodeKind::Literal(ConstValue::Bool(true))
    }

    fn cond_non_nil(&self, base: &Path, span: Span) -> Expr {
        // A kind test, not `~= nil`: `==` can run a metatable's `__eq` when the
        // value is a table, while the kind test is exact and still narrows.
        let test = Self::_is_call(
            TypeDesc::Pure(Type::Nil),
            span * NodeKind::Access(Box::new(base.clone())),
            span,
        );
        span * NodeKind::Unary(Box::new(test), UnOp::Not)
    }

    fn cond_walk(&self, destruct: &Destructuring, base: Path, span: Span) -> Expr {
        match destruct {
            Destructuring::Name((_, s), ty) => match ty {
                Some(ty) => {
                    Self::_is_call(ty.clone(), Node(NodeKind::Access(Box::new(base)), *s), *s)
                }
                None => self.cond_true(*s),
            },
            Destructuring::Variant(path, _, terms) => {
                let mut cond = self.variant_cond(path, &base, span);
                let value = base + PathSuffix::Dot((csugar::ENUM_VALUE.to_owned(), span));
                for (i, term) in terms.iter().enumerate() {
                    let target = value.clone()
                        + PathSuffix::Index(Box::new(
                            span * NodeKind::Literal(ConstValue::Int(i as DukaInt)),
                        ));
                    let next = self.cond_term(term, target, span);
                    cond = self.cond_and(cond, next, span);
                }
                cond
            }
            Destructuring::Array(terms) => {
                let mut cond = self.cond_non_nil(&base, span);
                for (i, term) in terms.iter().enumerate() {
                    let target = base.clone()
                        + PathSuffix::Index(Box::new(
                            span * NodeKind::Literal(ConstValue::Int(i as DukaInt)),
                        ));
                    let next = self.cond_term(term, target, span);
                    cond = self.cond_and(cond, next, span);
                }
                cond
            }
            Destructuring::Table(terms) => {
                let mut cond = self.cond_non_nil(&base, span);
                for DestructingTableTerm(name, term) in terms {
                    let target = base.clone() + PathSuffix::Dot(name.clone());
                    let next = self.cond_term(term, target, span);
                    cond = self.cond_and(cond, next, span);
                }
                cond
            }
        }
    }

    fn cond_term(&self, term: &DestructingTerm, base: Path, span: Span) -> Expr {
        match term {
            DestructingTerm::Bind(_, ty, _) | DestructingTerm::Ignored(_, ty) => match ty {
                Some(ty) => Self::_is_call(
                    ty.clone(),
                    Node(NodeKind::Access(Box::new(base)), span),
                    span,
                ),
                None => self.cond_true(span),
            },
            DestructingTerm::Rest(..) => self.cond_true(span),
            DestructingTerm::Term(d) => self.cond_walk(d, base, span),
            DestructingTerm::Group(d, ty, _) => {
                let inner = self.cond_walk(d, base.clone(), span);
                match ty {
                    Some(ty) => {
                        let test = Self::_is_call(
                            ty.clone(),
                            Node(NodeKind::Access(Box::new(base)), span),
                            span,
                        );
                        self.cond_and(test, inner, span)
                    }
                    None => inner,
                }
            }
        }
    }

    fn variant_cond(&self, path: &Path, base: &Path, span: Span) -> Expr {
        let mut parts: Vec<String> = vec![];
        fn parts_of(p: &Path, out: &mut Vec<String>) {
            match p {
                Path::Base((n, _)) => out.push(n.clone()),
                Path::Chain(b, PathSuffix::Dot((n, _))) => {
                    parts_of(b, out);
                    out.push(n.clone());
                }
                _ => {}
            }
        }
        parts_of(path, &mut parts);
        let module = match &self.source_info.name {
            SourceName::File(_, p) => p.to_string_lossy().replace('\\', "/"),
            SourceName::Virtual(n) => n.to_string(),
            SourceName::Unnamed => String::new(),
        };
        let tail = parts.join("::");
        let tag = if module.is_empty() {
            tail
        } else {
            format!("{module}::{tail}")
        };
        let tag_expr = span
            * NodeKind::Access(Box::new(
                base.clone() + PathSuffix::Dot((csugar::ENUM_TAG.to_owned(), span)),
            ));
        span * NodeKind::Binary(
            Box::new(tag_expr),
            Box::new(span * NodeKind::Literal(ConstValue::String(tag.into_bytes().into()))),
            BinOp::Equal,
        )
    }

    /// A condition pattern may not carry a default anywhere.
    fn destruct_has_default(destruct: &Destructuring) -> bool {
        match destruct {
            Destructuring::Name(..) => false,
            Destructuring::Table(terms) => terms.iter().any(|t| Self::term_has_default(&t.1)),
            Destructuring::Array(terms) | Destructuring::Variant(_, _, terms) => {
                terms.iter().any(Self::term_has_default)
            }
        }
    }

    fn term_has_default(term: &DestructingTerm) -> bool {
        match term {
            DestructingTerm::Bind(_, _, dv) | DestructingTerm::Group(_, _, dv) => dv.is_some(),
            DestructingTerm::Term(d) => Self::destruct_has_default(d),
            _ => false,
        }
    }

    /// along with stmt(), expr()
    fn local_destruct_cond(
        &mut self,
    ) -> Result<Option<(Expr, Destructuring, Expr)>, DukaSpannedError> {
        if !self.then(TokenKind::Local)? {
            return Ok(None);
        }
        let term = self.destruct_term()?;
        if Self::term_has_default(&term) {
            return Err(self.err(DukaParserError::UnexpectedToken {
                got: "??".into(),
                expected: "a condition pattern without a default".into(),
            }));
        }
        let (destruct, top_ty) = match term {
            DestructingTerm::Term(d) => (d, None),
            DestructingTerm::Group(d, ty, _) => (*d, ty),
            _ => {
                return Err(self.err(DukaParserError::UnexpectedToken {
                    got: "local".into(),
                    expected: "a pattern of { } or [ ]".into(),
                }));
            }
        };
        self.must_token(TokenKind::Assign)?;
        let value = must!(self.expr())?;
        let span = value.1;
        let mut cond = self.destruct_cond(&destruct, span);
        if let Some(ty) = top_ty {
            let target = Node(
                NodeKind::Access(Box::new(Path::Base((csugar::MATCHEE.to_owned(), span)))),
                span,
            );
            cond = self.cond_and(cond, Self::_is_call(ty, target, span), span);
        }
        Ok(Some((cond, destruct, value)))
    }

    fn if_block(&mut self, must_else: bool) -> Result<NodeKind, DukaSpannedError> {
        let local_cond = self.local_destruct_cond()?;
        let cond = match &local_cond {
            Some((c, _, _)) => c.clone(),
            None => must!(self.expr())?,
        };
        self.must_token(TokenKind::Then)?;

        let mut body =
            self.block_inner([], [TokenKind::End, TokenKind::Else, TokenKind::Elseif])?;
        let mut prefix = vec![];
        if let Some((_, destruct, value)) = local_cond {
            let span = value.1;
            let temp = csugar::MATCHEE.to_owned();
            prefix.push(Node(
                NodeKind::Define(
                    [(((temp.clone(), span), [].into(), None), span)].into(),
                    [value].into(),
                    false,
                    false,
                ),
                span,
            ));
            let mut stmts = vec![Node(
                NodeKind::Destructing(
                    destruct,
                    Box::new(Node(
                        NodeKind::Access(Box::new(Path::Base((temp, span)))),
                        span,
                    )),
                    false,
                ),
                span,
            )];
            stmts.extend(body.0.into_vec());
            body = Block(stmts.into());
        }

        let mut else_if_arms = vec![];
        many! {
            self then Elseif:
            let cond = must!(self.expr())?;
            self.must_token(TokenKind::Then)?;
            let body = self.block_inner([], [TokenKind::End, TokenKind::Else, TokenKind::Elseif])?;

            else_if_arms.push(IfClause(Box::new(body), Box::new(cond)));
        }

        let cond_span = cond.1;
        let if_ = If(
            IfClause(Box::new(body), Box::new(cond)),
            else_if_arms.into(),
            opt![self then Else: {
                let else_body = self.block([TokenKind::End])?;
                Some(Box::new(else_body))
            } else:
                if must_else {
                    let tk = self.next_token()?;
                    let got = tk.0.stringify();
                    return Err(self.err(
                        DukaParserError::UnexpectedToken {
                            got: got.into(),
                            expected: TokenKind::Else.name().into()
                    }));
                };
                self.must_token(TokenKind::End)?;
                None
            ],
        );
        if prefix.is_empty() {
            return Ok(NodeKind::If(if_));
        }
        let span = cond_span;
        let if_node = Node(NodeKind::If(if_), span);
        let mut stmts = prefix;
        if must_else {
            stmts.push(Node(NodeKind::Break(None, [if_node].into(), false), span));
        } else {
            stmts.push(if_node);
        }
        Ok(NodeKind::Do(Box::new(Block(stmts.into())), false, None))
    }

    fn for_stmt(&mut self, banged: bool) -> Result<NodeKind, DukaSpannedError> {
        let label = self.label()?;
        Ok(oneof!(if:
        case self.lookahead_token(TokenKind::Assign, 1)? => {
            let var = Path::Base(must!(self.simple_name())?);
            self.must_token(TokenKind::Assign)?;
            let init = must!(self.expr())?;

            self.must_token(TokenKind::Comma)?;
            let cond = must!(self.expr())?;

            let step = opt![self then Comma: {
                Some(must!(self.expr())?)
            }
            else: None];

            self.must_token(TokenKind::Do)?;
            let body = self.block([TokenKind::End])?;

            NodeKind::ForNumeric(var, Box::new(init), Box::new(cond), step.map(Box::new), Box::new(body), label)
        },
        else:
            let vars = self
                .name_list()?
                .into_iter()
                .map(Path::Base)
                .collect();

            self.must_token(TokenKind::In)?;

            let exps = must!(self.expr_list())?;

            self.must_token(TokenKind::Do)?;
            let body = self.block([TokenKind::End])?;

            NodeKind::ForGeneric(vars, exps.into(), Box::new(body), banged, label)
        ))
    }

    fn bang_stmt(&mut self, name: Name) -> Result<NodeKind, DukaSpannedError> {
        if self.then(TokenKind::Do)? {
            let body = self.block([TokenKind::End])?;

            return Ok(NodeKind::BangDo(BangDoNode {
                context: Box::new(name.1 * NodeKind::Access(Box::new(Path::Base(name)))),
                body: Box::new(body),
            }));
        }
        self.must_token(TokenKind::LBrace)?;
        let res = match name.0.as_str() {
            "logic" => {
                self.logic_block()?;
                NodeKind::Empty
            }
            n => {
                let handler = self
                    .handlers
                    .get_stmt(n)
                    .ok_or_else(|| self.err(DukaParserError::UnknownBang(n.into())))?;
                match handler {
                    BangHandler::Handler(handler) => {
                        let mut wrapper = ParserWrapper { inner: self };
                        handler.handle(&mut wrapper)?
                    }
                    BangHandler::Raw => {
                        let from = self.current_span.start.at_char as usize;
                        self.collect_tokens_until(TokenKind::RBrace)?;
                        let end = self.current_span.end.at_char as usize;
                        NodeKind::BangCollected(BangCollected {
                            name: name.0,
                            source: BangCollectedSource::Raw(
                                str::from_utf8(&self.source_info.source[from..end])
                                    .expect("Checked in lexer")
                                    .to_owned(),
                            ),
                        })
                    }
                    BangHandler::Tokens => {
                        let start = self.current_span;
                        let tokens = self.collect_tokens_until(TokenKind::RBrace)?;
                        NodeKind::BangCollected(BangCollected {
                            name: name.0,
                            source: BangCollectedSource::Tokens(tokens, start + self.current_span),
                        })
                    }
                }
            }
        };
        self.must_token(TokenKind::RBrace)?;
        Ok(res)
    }
    fn bang_expr(&mut self, name: Name) -> Result<NodeKind, DukaSpannedError> {
        let next = self.peek_token(0)?;
        oneof! {
            if next.0 == TokenKind::Do {
                self.next_token()?;
                let body = self.block([TokenKind::End])?;

                Ok(
                    NodeKind::BangDo(BangDoNode {
                        context: Box::new(name.1 * NodeKind::Access(
                            Box::new(Path::Base(name))
                        )),
                        body: Box::new(body),
                    })
                )
            }
            else if let TokenKind::LParen | TokenKind::LBrace = next.0 {
                let right_p = matches!(next.0, TokenKind::LParen);
                self.next_token()?;
                let res = match name.0.as_str() {
                    "logic" => NodeKind::SysCall(self.logic_query()?),
                    "linq" => NodeKind::Linq(self.linq_expr()?),
                    n => {
                        let handler = self
                            .handlers
                            .get_expr(n)
                            .ok_or_else(|| self.err(DukaParserError::UnknownBang(n.into())))?;
                        match handler {
                            BangHandler::Handler(handler) => {
                                let mut wrapper = ParserWrapper { inner: self };
                                handler.handle(&mut wrapper)?
                            },
                            BangHandler::Raw => {
                                let from = self.current_span.start.at_char as usize;
                                self.collect_tokens_until(if right_p { TokenKind::RParen } else { TokenKind::RBrace })?;
                                let end = self.current_span.end.at_char as usize;
                                NodeKind::BangCollected(BangCollected {
                                    name: name.0,
                                    source: BangCollectedSource::Raw(str::from_utf8(&self.source_info.source[from..end]).expect("Checked in lexer").to_owned()),
                                })
                            },
                            BangHandler::Tokens => {
                                let start = self.current_span;
                                let tokens = self.collect_tokens_until(if right_p { TokenKind::RParen } else { TokenKind::RBrace })?;
                                NodeKind::BangCollected(BangCollected {
                                    name: name.0,
                                    source: BangCollectedSource::Tokens(tokens, start + self.current_span),
                                })
                            }
                        }
                    }
                };
                self.must_token(if right_p { TokenKind::RParen } else { TokenKind::RBrace })?;
                Ok(res)
            }
            else {
                Err(self.err(DukaParserError::UnknownBang(name.0.into())))
            }
        }
    }

    fn collect_tokens_until(&mut self, close: TokenKind) -> Result<Vec<Token>, DukaSpannedError> {
        let open = match &close {
            TokenKind::RBrace => TokenKind::LBrace,
            TokenKind::RParen => TokenKind::LParen,
            TokenKind::RBracket => TokenKind::LBracket,
            _ => return Err(self.expected("closing delimiter")),
        };
        let mut depth = 1u32;
        let mut tokens = vec![];
        loop {
            // the closing token is left for the caller, which is what consumes
            // it: this only reads the body
            let (kind, _span) = self.peek_token(0)?.clone();
            if kind == close {
                depth -= 1;
                if depth == 0 {
                    return Ok(tokens);
                }
            } else if kind == open {
                depth += 1;
            } else if kind == TokenKind::EOF {
                return Err(self.expected("closing delimiter"));
            }
            tokens.push(self.next_token()?);
        }
    }

    fn linq_expr(&mut self) -> Result<Linq, DukaSpannedError> {
        self.must_keyword("from")?;
        let name = must!(self.simple_name())?;
        self.then(TokenKind::In)?;
        let expr = must!(self.expr())?;

        let from = LinqClause::From(name, Box::new(expr));
        let mut clauses = vec![from];

        many! {
            loop:
            let Some(clause) = self.linq_clause()? else { break };
            clauses.push(clause)
        }

        self.must_keyword("select")?;
        let select = must!(self.expr())?;

        Ok(Linq(clauses.into(), Box::new(select)))
    }
    fn linq_clause(&mut self) -> TryDo<LinqClause, DukaSpannedError> {
        Ok(Some(oneof!(if:
            case self.then_keyword("from")? => {
                let name = must!(self.simple_name())?;
                self.then(TokenKind::In)?;
                let expr = must!(self.expr())?;
                LinqClause::From(name, Box::new(expr))
            },
            case self.then(TokenKind::Where)? => {
                let expr = must!(self.expr())?;
                LinqClause::Where(Box::new(expr))
            }
            else: return Ok(None)
        )))
    }

    #[inline]
    fn when_ident(&mut self) -> Result<NodeKind, DukaSpannedError> {
        oneof!(
            if self.config.use_bang_stmt && self.lookahead_token(TokenKind::Bang, 1)? {
                let name = self.must_ident()?;
                self.must_token(TokenKind::Bang)?;
                self.bang_stmt(name)
            } else {
                let (res, span) = self.var()?;
                Ok(oneof!(match res {
                    VarDesc::Call(call) => *call,
                    VarDesc::Var(name) => {
                        if let Some(op) = self.expect(TokenKind::is_binop)?
                            && let Some((binop, _)) = get_binop_info(&op.0)
                            && !binop.is_compare()
                        {
                            self.must_token(TokenKind::Assign)?;
                            let Node(right, expr_span) = must!(self.expr())?;

                            NodeKind::Assign(
                                [name.clone()].into(),
                                [Node(
                                    NodeKind::Binary(
                                        Box::new(Node(NodeKind::Access(name.into()), span)),
                                        Box::new(Node(right, expr_span)),
                                        binop,
                                    ),
                                    span + expr_span,
                                )]
                                .into(),
                            )
                        } else {
                            let mut vars = vec![name];
                            many! {
                                self then Comma:
                                vars.push(match self.var()?.0 {
                                    VarDesc::Var(var) => var,
                                    VarDesc::Call(..) => return Err(
                                        self.expected(cpar::VAR)
                                    ),
                                });
                            }

                            self.must_token(TokenKind::Assign)?;

                            let exps = must!(self.expr_list())?;

                            NodeKind::Assign(vars.into(), exps.into())
                        }
                    }
                }))
            }
        )
    }

    #[inline]
    fn attr_value(&mut self) -> TryDo<AttrConstValue, DukaSpannedError> {
        Ok(oneof! {
            if let Some(id) = self.expect_ident()? {
                Some(ConstValue::String(id.0.into_bytes().into_boxed_slice()).into_attr())
            }
            else {
                let Some(val) = self.atom_exp(false)? else {
                    return Ok(None)
                };
                let NodeKind::Literal(lit) = val.0 else {
                    return Err(self.err(DukaParserError::OnlyAcceptLiteral));
                };
                Some(lit.into_attr())
            }
        })
    }

    #[inline]
    fn attr_property(&mut self) -> Result<(Name, AttrValue), DukaSpannedError> {
        let key = must!(self.simple_name())?;
        let lit = if self.then(TokenKind::Assign)? {
            AttrValue::Single(must!(self.attr_value())?)
        } else if self.then(TokenKind::LParen)? {
            let vals = list!(self:
                by Comma separate (self.attr_value())
                empty[None]
            )
            .unwrap_or_default();
            self.must_token(TokenKind::RParen)?;
            match vals.as_slice() {
                [] => AttrValue::Single(ConstValue::Bool(true).into_attr()),
                [_] => AttrValue::Single(vals.into_iter().next().unwrap()),
                _ => AttrValue::Many(vals),
            }
        } else {
            AttrValue::Single(ConstValue::Bool(true).into_attr())
        };
        Ok((key, lit))
    }
    #[inline]
    fn attr_properties(&mut self) -> Result<Box<[(Name, AttrValue)]>, DukaSpannedError> {
        let v: Vec<_> = list!(self:
            by Comma separate (self.attr_property())
            nonempty
        );
        Ok(v.into_boxed_slice())
    }
    #[inline]
    fn attr(&mut self) -> Result<Attr, DukaSpannedError> {
        let name = must!(self.simple_name())?;
        let properties = between!(self:
            try[Box::new([])] opt(
                self.attr_properties()
            )[Box::new([])]
            in LParen, RParen
        );
        Ok((name, properties))
    }
    #[inline]
    fn attrs(&mut self, with_doc: bool) -> Result<Attrs, DukaSpannedError> {
        let mut attrs = vec![];
        loop {
            if with_doc && matches!(self.peek_token_doc(0)?, (TokenKind::DocComment(..), _)) {
                if let Some(attr) = self.doc_run()? {
                    attrs.push(attr);
                }
                continue;
            }
            if !matches!(self.peek_token_doc(0)?, (TokenKind::At, _)) {
                break;
            }
            self.next_token()?;
            attrs.push(self.attr()?);
        }
        Ok(attrs.into_boxed_slice())
    }

    /// One run of `---` lines as a single `doc` attribute.
    ///
    /// Only lines that touch merge into the run, and the run only documents
    /// what it reaches on its very next line -- a blank line before the
    /// declaration drops it, since nothing under it was being said about.
    fn doc_run(&mut self) -> Result<Option<Attr>, DukaSpannedError> {
        let mut text = String::new();
        let mut span: Option<Span> = None;
        let mut last_line = 0u32;
        loop {
            let next = match self.peek_token_doc(0)? {
                (TokenKind::DocComment(t), s) => Some((t.clone(), s.start.line)),
                _ => None,
            };
            let Some((line, at)) = next else { break };
            if span.is_some() && at != last_line + 1 {
                break;
            }
            let (TokenKind::DocComment(_), s) = self.next_token_doc()? else {
                unreachable!()
            };
            if !text.is_empty() {
                text.push('\n');
            }
            text.push_str(&line);
            span = Some(match span {
                Some(prev) => prev + s,
                None => s,
            });
            last_line = at;
        }
        let Some(span) = span else { return Ok(None) };
        let reaches = match self.peek_token_doc(0)? {
            (TokenKind::EOF, _) => false,
            (_, s) => s.start.line == last_line + 1,
        };
        if !reaches {
            return Ok(None);
        }
        text = text.trim().to_owned();
        if text.is_empty() {
            return Ok(None);
        }
        Ok(Some((
            (catt::DOC.to_owned(), span),
            [(
                ("value".to_owned(), span),
                AttrValue::Single(
                    ConstValue::String(text.into_bytes().into_boxed_slice()).into_attr(),
                ),
            )]
            .into(),
        )))
    }

    /// Whether the token after an attribute run starts a declaration that can
    /// carry it.
    fn attr_run_feeds_decl(&mut self) -> Result<bool, DukaSpannedError> {
        let tk = &self.peek_token(0)?.0;
        Ok(tk.is_define()
            || matches!(
                tk,
                TokenKind::Export | TokenKind::Local | TokenKind::Global | TokenKind::Type
            ))
    }

    #[inline(always)]
    fn simple_name(&mut self) -> TryDo<Name, DukaSpannedError> {
        self.expect_ident()
    }

    fn type_annotation(&mut self) -> TryDo<TypeDesc, DukaSpannedError> {
        if self.config.type_annotations && self.then(TokenKind::Colon)? {
            Ok(Some(self.parse_type_annotation()?))
        } else {
            Ok(None)
        }
    }

    #[inline]
    /// Not only attribute, but also type
    fn var_attr_name(&mut self) -> Result<AttrTypedName, DukaSpannedError> {
        // `@declare x: int` and `x: int @declare` are the same statement, and the
        // one written in front is the one a declaration usually takes.
        let prefix = self.attrs(true)?;
        let (name, span) = must!(self.simple_name(), clex::ID)?;
        let ty = self.type_annotation()?;
        let suffix = self.suffix_attrs()?;
        let merged: Attrs = prefix.into_iter().chain(suffix).collect();
        Ok((((name, span), merged, ty), span))
    }

    /// The attributes written after a variable's name, and only those.
    ///
    /// A suffix attribute sits where the declaration goes on after it, and the
    /// only two things that go on are another name and the initialiser -- so
    /// `,` and `=` are what prove an `@` belongs to the variable in front of it.
    /// That has to be read *before* the run, because an attribute run cannot be
    /// given back once it has been read.
    ///
    /// Without that, the `@` that starts the next statement was read as this
    /// variable's own: `local a: int` followed by `@const b = 3` moved `@const`
    /// onto `a` and left `b` plain, and neither line was an error.
    fn suffix_attrs(&mut self) -> Result<Attrs, DukaSpannedError> {
        if !self.attr_run_continues_declaration()? {
            return Ok([].into());
        }
        self.attrs(false)
    }

    /// Look ahead over an `@name(...)` run and answer whether the variable
    /// declaration it was written in goes on after it.
    #[inline]
    fn attr_run_continues_declaration(&mut self) -> Result<bool, DukaSpannedError> {
        let mut i = 0usize;
        loop {
            if !matches!(self.peek_token(i)?.0, TokenKind::At) {
                return Ok(false);
            }
            i += 1;
            if !matches!(self.peek_token(i)?.0, TokenKind::Ident(_)) {
                return Ok(false);
            }
            i += 1;
            if matches!(self.peek_token(i)?.0, TokenKind::LParen) {
                let mut depth = 0usize;
                loop {
                    match &self.peek_token(i)?.0 {
                        TokenKind::LParen => depth += 1,
                        TokenKind::RParen => depth -= 1,
                        t if t.is_terminator() => return Ok(false),
                        _ => {}
                    }
                    i += 1;
                    if depth == 0 {
                        break;
                    }
                }
            }
            if !matches!(self.peek_token(i)?.0, TokenKind::At) {
                break;
            }
        }
        Ok(matches!(
            self.peek_token(i)?.0,
            TokenKind::Comma | TokenKind::Assign
        ))
    }

    // 涉及左递归
    fn prefix_exp(&mut self) -> TryDo<Expr, DukaSpannedError> {
        // `type` is a name unless it heads `type(...)`
        let type_is_name = matches!(self.peek_token(0)?.0, TokenKind::Type)
            && !matches!(self.peek_token(1)?.0, TokenKind::LParen);
        let (tk, start_span) = self.span_start()?;
        let mut res = oneof!(
            try match tk =>
            TokenKind::Function => {
                self.next_token()?;
                let func = self.function_body(false)?;
                self.expr_end(NodeKind::Function(func, [].into()), start_span)
            }
            TokenKind::LBracket => {
                let array = must!(self.array_constructor())?;
                self.expr_end(array, start_span)
            }
            TokenKind::LBrace => {
                let table = must!(self.table_constructor())?;
                self.expr_end(table, start_span)
            }
            TokenKind::LParen => {
                self.next_token()?;
                let expr = must!(self.expr())?;
                self.must_token(TokenKind::RParen)?;
                expr
            }
            // `type` as a bare name; `type(...)` stays the type-literal form and an error here
            TokenKind::Type if type_is_name => {
                let name = self.must_ident()?;
                self.expr_end(NodeKind::Access(Box::new(Path::Base(name))), start_span)
            }
            tk if Self::is_name(tk) && *tk != TokenKind::Type => {
                let name = self.must_ident()?;

                if self.config.use_bang_expr && self.then(TokenKind::Bang)? {
                    let bang = self.bang_expr(name)?;
                    return Ok(Some(self.expr_end(bang, start_span)))
                }

                self.expr_end(NodeKind::Access(Box::new(Path::Base(name))), start_span)
            }
        );

        fn chain(former: Expr, new: PathSuffix, end: Span) -> Expr {
            let Node(kind, start) = former;
            Node(
                NodeKind::Access(Box::new(if let NodeKind::Access(base) = kind {
                    *base + new
                } else {
                    Path::Expr(Box::new(Node(kind, start))) + new
                })),
                start + end,
            )
        }

        many! {
            loop:

            if self.peek_token(0)?.0 == TokenKind::Question
                && [TokenKind::LBracket, TokenKind::Dot, TokenKind::Colon, TokenKind::LParen].contains(&self.peek_token(1)?.0) {
                self.next_token()?;
                let span = self.current_span;
                res = chain(res, PathSuffix::NilCheck(span), span);
            }

            res = oneof! {
                if self.then(TokenKind::LBracket)? {
                    let expr = must!(self.expr())?;
                    self.must_token(TokenKind::RBracket)?;

                    chain(res, PathSuffix::Index(Box::new(expr)), self.current_span)
                } else if self.then(TokenKind::Dot)? {
                    if self.config.type_annotations && matches!(&self.peek_token(0)?.0, TokenKind::Less) {
                        let suffix = self.type_args_suffix()?;
                        chain(res, suffix, self.current_span)
                    } else {
                        let name = self.must_attr_name()?;

                        chain(res, PathSuffix::Dot(name), self.current_span)
                    }
                } else if self.then(TokenKind::Colon)? {
                    let name = self.must_attr_name()?;
                    let ty_args = if self.config.type_annotations
                        && self.peek_token(0)?.0 == TokenKind::Dot
                        && self.peek_token(1)?.0 == TokenKind::Less
                    {
                        self.next_token()?;
                        Some(self.type_args_suffix()?)
                    } else {
                        None
                    };
                    let args = must!(self.args())?;
                    let mut func = chain(res, PathSuffix::Colon(name), self.current_span);
                    if let Some(suffix) = ty_args {
                        func = chain(func, suffix, self.current_span);
                    }
                    self.expr_end(NodeKind::Call(Box::new(func), args.into()), start_span)
                } else if let Some(args) = self.args()? {
                    // In a type context a bare name is a type literal, so a
                    // qualified builtin would parse as `(TypeLit "Patterns").GePat`.
                    // For a call the head has to remain a path: `Patterns.GePat`
                    // is a name the type module registered, not a member read
                    // off a type value.
                    // A qualified type function is a path, not a member read
                    // off a type literal, whichever context the call was
                    // written in -- a `where` concept is one of those.
                    let callee = Self::lift_type_literal_path(res);
                    self.expr_end(NodeKind::Call(Box::new(callee), args.into()), start_span)
                } else {
                    break
                }
            }
        }

        Ok(Some(res))
    }

    /// The `<T, U>` written after a name, angle brackets and all.
    fn type_args_suffix(&mut self) -> Result<PathSuffix, DukaSpannedError> {
        self.must_token(TokenKind::Less)?;
        let mut targs = vec![];
        let saved = self.config.default_nonnilable;
        self.config.default_nonnilable = true;
        let result = {
            loop {
                targs.push(self.parse_type_annotation()?);
                if self.close_angle()? {
                    break;
                }
                self.must_token(TokenKind::Comma)?;
            }
            Ok(())
        };
        self.config.default_nonnilable = saved;
        result?;
        Ok(PathSuffix::TypeArgs(targs.into(), self.current_span))
    }

    fn var(&mut self) -> Result<Spanned<VarDesc>, DukaSpannedError> {
        let start_span = self.current_span;
        let mut base = oneof!(if:
            case self.then(TokenKind::LParen)? => {
                let expr = must!(self.expr())?;
                self.must_token(TokenKind::RParen)?;

                let suffix = must!(self.var_suffix(), "'.', '[]' etc")?;
                let base = Path::Expr(Box::new(expr));
                base + suffix
            },
            else:
                let name = self.must_ident()?;
                Path::Base(name)
        );

        many! {
            loop:
            // `p?(...)`, `p?[i]`, `p?.k` at statement position: the same nil
            // check the expression parser accepts
            if self.peek_token(0)?.0 == TokenKind::Question
                && [
                    TokenKind::LBracket,
                    TokenKind::Dot,
                    TokenKind::Colon,
                    TokenKind::LParen,
                ]
                .contains(&self.peek_token(1)?.0)
            {
                self.next_token()?;
                let span = self.current_span;
                base = base + PathSuffix::NilCheck(span);
            }
            if let Some(suffix) = self.var_suffix()? {
                if let PathSuffix::Colon(_) = suffix {
                    let mut path = base + suffix;
                    if self.config.type_annotations
                        && self.peek_token(0)?.0 == TokenKind::Dot
                        && self.peek_token(1)?.0 == TokenKind::Less
                    {
                        self.next_token()?;
                        let ta = self.type_args_suffix()?;
                        path = path + ta;
                    }
                    let args = must!(self.args())?;

                    match self.var_func_suffix(path, args)? {
                        VarDesc::Var(p) => base = p,
                        VarDesc::Call(_) => unreachable!()
                    }
                } else {
                    base = base + suffix
                }
            }
            else if let Some(args) = self.args()? {
                match self.var_func_suffix(base, args)? {
                    VarDesc::Var(p) => base = p,
                    VarDesc::Call(_) => unreachable!()
                }
            } else {
                break
            }
        }

        let end_span = self.current_span;
        Ok((
            if let Some(args) = self.args()? {
                let callee = Node(NodeKind::Access(Box::new(base)), start_span + end_span);
                VarDesc::Call(Box::new(NodeKind::Call(Box::new(callee), args.into())))
            } else {
                match base {
                    Path::Expr(expr) => match *expr {
                        Node(NodeKind::Call(callee, args), _) => {
                            VarDesc::Call(Box::new(NodeKind::Call(callee, args)))
                        }
                        other => VarDesc::Var(Path::Expr(Box::new(other))),
                    },
                    other => VarDesc::Var(other),
                }
            },
            start_span + end_span,
        ))
    }
    fn var_suffix(&mut self) -> TryDo<PathSuffix, DukaSpannedError> {
        Ok(Some(oneof! { if:
            case self.then(TokenKind::LBracket)? => {
                let expr = must!(self.expr())?;
                self.must_token(TokenKind::RBracket)?;

                PathSuffix::Index(Box::new(expr))
            },
            case self.then(TokenKind::Dot)? => {
                if self.config.type_annotations && matches!(&self.peek_token(0)?.0, TokenKind::Less) {
                    self.type_args_suffix()?
                } else {
                    let name = self.must_attr_name()?;

                    PathSuffix::Dot(name)
                }
            },
            case self.then(TokenKind::Colon)? => {
                let name = self.must_attr_name()?;

                PathSuffix::Colon(name)
            }
            else: return Ok(None);
        }))
    }
    fn var_func_suffix(
        &mut self,
        base: Path,
        args: Vec<Expr>,
    ) -> Result<VarDesc, DukaSpannedError> {
        let span = self.current_span;
        let call = NodeKind::Call(
            Box::new(self.expr_end(NodeKind::Access(Box::new(base)), span)),
            args.into(),
        );
        let path = Path::Expr(Box::new(self.expr_end(call, span)));

        Ok(VarDesc::Var(if let Some(suffix) = self.var_suffix()? {
            path + suffix
        } else {
            path
        }))
    }

    fn func_name(&mut self) -> TryDo<Path, DukaSpannedError> {
        if let Some((base, start_span)) = self.expect_ident()? {
            let mut base = Path::Base((base, start_span));

            many! {
                self then Dot:
                let name = self.must_ident()?;
                base = base + PathSuffix::Dot(name);
            }

            opt![
                self then Colon:
                let last = self.must_ident()?;
                base = base + PathSuffix::Colon(last);
            ];

            Ok(Some(base))
        } else {
            Ok(None)
        }
    }

    #[inline]
    fn type_fn(&mut self) -> Result<(Box<[TypeFnParam]>, FuncBody), DukaSpannedError> {
        let saved = self.typing_context;
        self.typing_context = true;
        let (params, body) = self.type_fn_expr_body()?;
        self.typing_context = saved;
        Ok((params, body))
    }

    fn type_fn_expr_body(&mut self) -> Result<(Box<[TypeFnParam]>, FuncBody), DukaSpannedError> {
        let generics = self.opt_ty_par_def_list()?;
        let params = between!(self:
            must opt(self.type_fn_params().map(|b| b.into_vec()))[vec![]]
            in LParen, RParen
        );

        let ret = if self.config.type_annotations && self.then(TokenKind::Colon)? {
            let start = self.current_span;

            let saved_kind = self.kinding_context;
            self.kinding_context = true;

            // An expression type function has no declaration attributes, so
            // its `:` always owes a type annotation.
            let read = Some(must!(self.parse_fn_returns())?);

            self.kinding_context = saved_kind;
            let (tys, var_arg, ensure, var_arg_bind) = match read {
                Some(read) => read,
                None => ([].into(), false, None, None),
            };

            Some(ReturnAnnotation {
                tys,
                var_arg,
                var_arg_bind,
                span: start + self.current_span,
                ensure,
                concept: false,
            })
        } else {
            None
        };

        let body = if self.in_type_args {
            must!(self.expr_limit(Self::type_fn_body_limit(), false))?
        } else {
            must!(self.expr())?
        };
        let span = body.1;

        Ok((
            params.into_boxed_slice(),
            FuncBody(
                [].into(),
                generics.into(),
                ret,
                [].into(),
                Box::new(Block(Box::new([Node(
                    NodeKind::Return(Box::new([body]), false),
                    span,
                )]))),
            ),
        ))
    }

    /// The precedence at which a `type fn` body stops reading operators.
    ///
    /// `type fn(t) t?` can sit inside a type argument list, and that list is
    /// closed by `>`. The expression grammar has one meaning for `>` and it is
    /// "compare", so an unbounded reading swallows the closing bracket and then
    /// demands a right-hand side that is not there -- which is how
    /// `array<type fn(t) t>` failed to parse. This is the same boundary a
    /// bracketed expression gets for free from its closer, written down because
    /// the body of an inline `type fn` is not bracketed.
    ///
    /// It is the precedence of the comparison group, plus one: at exactly that
    /// precedence the operator is reported as misplaced rather than treated as
    /// the end of the expression.
    ///
    /// `and` and `or` are ordinary binary operators, looser than the
    /// comparisons, so a body that wants them is written as a `type function`
    /// with a block -- which is the value-context spelling too.
    fn type_fn_body_limit() -> u8 {
        get_binop_info(&TokenKind::Equal)
            .map(|(_, (l, _))| l.saturating_add(1))
            .unwrap_or_default()
    }

    /// without fn keyword
    fn fn_body(&mut self) -> Result<FuncBody, DukaSpannedError> {
        let generics = self.opt_ty_par_def_list()?;
        let params = between!(self:
            must opt(self.par_list(true, false))[vec![]]
            in LParen, RParen
        );

        let ret = if self.config.type_annotations && self.then(TokenKind::Colon)? {
            let start = self.current_span;
            let (tys, var_arg, ensure, var_arg_bind) = must!(self.parse_fn_returns())?;
            Some(ReturnAnnotation {
                tys,
                var_arg,
                var_arg_bind,
                span: start + self.current_span,
                ensure,
                concept: false,
            })
        } else {
            None
        };

        // Inside a `<...>` list the `>` that follows is the end of the list, so
        // the body stops at it. Everywhere else this is an ordinary expression
        // and runs as far as it likes, which is what the standard library's own
        // `type fn` bodies rely on.
        let body = if self.in_type_args {
            must!(self.expr_limit(Self::type_fn_body_limit(), false))?
        } else {
            must!(self.expr())?
        };
        let span = body.1;

        Ok(FuncBody(
            params.into_boxed_slice(),
            generics.into(),
            ret,
            [].into(),
            Box::new(Block(Box::new([Node(
                NodeKind::Return(Box::new([body]), false),
                span,
            )]))),
        ))
    }

    /// Consumes one closing `>` of a type argument list. `array<array<int>>`
    /// lexes both closers as a single `>>` shift token, so it is split in place
    /// and the leftover `>` stays for the enclosing list. One closer is consumed
    /// per call, which makes `array<array<array<int>>>` work out as well.
    fn close_angle(&mut self) -> Result<bool, DukaSpannedError> {
        if self.then(TokenKind::Greater)? {
            return Ok(true);
        }
        let (kind, span) = self.peek_token(0)?.clone();
        if !matches!(kind, TokenKind::ShiftR) {
            return Ok(false);
        }
        self.tokens.replace_nth(0, (TokenKind::Greater, span));
        self.tokens.rollback((TokenKind::Greater, span));
        self.next_token()?;
        self.token_index -= 1;
        Ok(true)
    }

    fn close_angle_must(&mut self) -> Result<(), DukaSpannedError> {
        if self.close_angle()? {
            return Ok(());
        }
        self.must_token(TokenKind::Greater).map(|_| ())
    }

    /// `<T, U: int = string>`, the whole list is optional
    fn opt_ty_par_def_list(&mut self) -> Result<Vec<TypeParam>, DukaSpannedError> {
        if !self.then(TokenKind::Less)? || self.close_angle()? {
            return Ok(vec![]);
        }
        let params = self.ty_par_def_list()?;
        self.close_angle_must()?;
        Ok(params)
    }

    /// A name in the type namespace. `Self` is the enclosing type, never a
    /// declaration, so it cannot be one.
    fn must_type_name(&mut self) -> Result<Spanned<String>, DukaSpannedError> {
        let (name, span) = self.must_ident()?;
        if name == "Self" {
            return Err(self.err(DukaParserError::UnexpectedToken {
                got: "Self".into(),
                expected: "a name other than `Self`".into(),
            }));
        }
        Ok((name, span))
    }

    /// `<T, U: int, V = string>`, bound and default are both optional and may
    /// be combined
    fn ty_par_def_list(&mut self) -> Result<Vec<TypeParam>, DukaSpannedError> {
        let mut res: Vec<TypeParam> = vec![];
        loop {
            let (mode, behavior) = oneof! {if self.then(TokenKind::Dots)? {
                (TypeParamMode::Pack, TypeParamBehavior::Default)
            } else {
                (TypeParamMode::Fixed, if self.then_keyword(ctype::CONST)? {
                    TypeParamBehavior::Const
                } else if self.then(TokenKind::In)? {
                    TypeParamBehavior::In
                } else if self.then_keyword("out")? {
                    TypeParamBehavior::Out
                } else if self.then_keyword("reified")? {
                    TypeParamBehavior::Reified
                } else {
                    TypeParamBehavior::Default
                })
            }};
            let name = self.must_type_name()?;
            let read_type = |p: &mut Self| {
                let saved = p.config.default_nonnilable;
                p.config.default_nonnilable = true;
                let result = p.parse_type_annotation();
                p.config.default_nonnilable = saved;
                result
            };
            let bound = opt![if self.then(TokenKind::Colon)? {
                Some(read_type(self)?)
            } else {
                None
            }];
            let default = opt![if self.then(TokenKind::Assign)? {
                Some(read_type(self)?)
            } else {
                None
            }];
            res.push(TypeParam(name, bound, default, mode, behavior));
            if !self.then(TokenKind::Comma)? {
                break;
            }
        }
        Ok(res)
    }

    /// without function keyword
    fn function_body(&mut self, declared: bool) -> Result<FuncBody, DukaSpannedError> {
        let generics = self.opt_ty_par_def_list()?;

        let params = between!(self:
            must opt(self.par_list(true, false))[vec![]]
            in LParen, RParen
        );
        self.function_body_tail(generics, params, declared, false, false)
    }

    fn function_body_tail(
        &mut self,
        generics: Vec<TypeParam>,
        params: Vec<Param>,
        declared: bool,
        kind_returns: bool,
        is_concept: bool,
    ) -> Result<FuncBody, DukaSpannedError> {
        let ret = if self.config.type_annotations && self.then(TokenKind::Colon)? {
            let start = self.current_span;

            let saved_kind = self.kinding_context;
            if kind_returns {
                self.kinding_context = true;
            }

            let read = if is_concept {
                // `concept` allows the return annotation to be omitted; the
                // body starts with a statement in that case.
                let body_start = matches!(
                    self.peek_token(0)?.0,
                    TokenKind::If
                        | TokenKind::Assign
                        | TokenKind::Do
                        | TokenKind::Local
                        | TokenKind::Return
                        | TokenKind::LBrace
                );
                if body_start {
                    None
                } else {
                    Some(must!(self.parse_fn_returns())?)
                }
            } else {
                // A plain `:` always owes a type annotation.
                Some(must!(self.parse_fn_returns())?)
            };

            self.kinding_context = saved_kind;
            let (tys, var_arg, ensure, var_arg_bind) = match read {
                Some(read) => read,
                None => ([].into(), false, None, None),
            };
            Some(ReturnAnnotation {
                tys,
                var_arg,
                var_arg_bind,
                span: start + self.current_span,
                ensure,
                concept: is_concept,
            })
        } else {
            None
        };

        let constraints = self.opt_where_clause()?;

        let body = if self.then(TokenKind::Assign)? {
            let expr = must!(self.expr())?;
            let span = expr.1;
            Block(Box::new([Node(
                NodeKind::Return(vec![expr].into_boxed_slice(), false),
                span,
            )]))
        } else if declared {
            Block::empty()
        } else {
            self.block([TokenKind::End])?
        };

        let (generics, constraints) = Self::fold_where_bounds(generics, constraints);
        Ok(FuncBody(
            params.into(),
            generics.into(),
            ret,
            constraints.into(),
            Box::new(body),
        ))
    }

    /// Folds `where T: B` into the parameter list, and drops it from the `where`.
    ///
    /// The two spellings are one statement, so the list carries every bound and
    /// the `where` keeps only what a list cannot say. A parameter that already
    /// wrote a bound in the list keeps it.
    fn fold_where_bounds(
        mut generics: Vec<TypeParam>,
        constraints: Vec<WhereClause>,
    ) -> (Vec<TypeParam>, Vec<WhereClause>) {
        let mut kept = Vec::with_capacity(constraints.len());
        for clause in constraints {
            let WhereClause::Bound((name, _), bound, _) = &clause else {
                kept.push(clause);
                continue;
            };
            let Some(param) = generics
                .iter_mut()
                .find(|TypeParam((declared, _), ..)| declared.as_str() == name.as_str())
            else {
                // a bound on a name that is not a parameter says nothing about
                // the list, and the checker already reports it
                kept.push(clause);
                continue;
            };
            if param.1.is_none() {
                param.1 = Some((**bound).clone());
            }
        }
        (generics, kept)
    }

    /// `where U: Point, Sized(T), type V = T`, the whole list is optional.
    fn opt_where_clause(&mut self) -> Result<Vec<WhereClause>, DukaSpannedError> {
        if !self.then(TokenKind::Where)? {
            return Ok(vec![]);
        }
        let mut clauses = vec![];
        loop {
            clauses.push(self.where_clause()?);
            if !self.then(TokenKind::Comma)? {
                break;
            }
        }
        Ok(clauses)
    }

    fn where_clause(&mut self) -> Result<WhereClause, DukaSpannedError> {
        // `require` stays an identifier in the lexer: the runtime has a
        // `require` function. It is a keyword only where a `where` starts.
        if matches!(&self.peek_token(0)?.0, TokenKind::Ident(name) if name == "require") {
            self.next_token()?;
            let start = self.current_span;
            let concept = self.concept_expr()?;
            let end = self.current_span;
            return Ok(WhereClause::Require(Box::new(concept), start + end));
        }
        if self.then(TokenKind::Match)? {
            let start = self.current_span;
            let pattern = match self.destruct_term()? {
                DestructingTerm::Bind(name, _, _) => Destructuring::Name(name, None),
                DestructingTerm::Term(d) => d,
                DestructingTerm::Group(d, _, _) => *d,
                DestructingTerm::Ignored(..) | DestructingTerm::Rest(..) => {
                    return Err(self.err(DukaParserError::UnexpectedToken {
                        got: "_".into(),
                        expected: "a type name, or a pattern of [ ] and { }".into(),
                    }));
                }
            };
            self.must_token(TokenKind::Assign)?;
            let value = self.concept_expr()?;
            let end = self.current_span;
            return Ok(WhereClause::Match(pattern, Box::new(value), start + end));
        }
        if self.then(TokenKind::Type)? {
            let start = self.current_span;
            let names = match self.destruct_term()? {
                DestructingTerm::Bind(name, td, _) => Destructuring::Name(name, td),
                DestructingTerm::Term(d) => d,
                DestructingTerm::Group(d, _, _) => *d,
                DestructingTerm::Ignored(..) | DestructingTerm::Rest(..) => {
                    return Err(self.err(DukaParserError::UnexpectedToken {
                        got: "_".into(),
                        expected: "a type name, or a pattern of [ ] and { }".into(),
                    }));
                }
            };
            self.must_token(TokenKind::Assign)?;
            let value = self.where_type()?;
            let end = self.current_span;
            return Ok(WhereClause::Bind(names, Box::new(value), start + end));
        }
        let start = self.current_span;
        // `U: Point` is the only clause whose left-hand side is a bare name; the
        // `:` is what tells the two apart, and a name followed by anything else is
        // a concept.
        if matches!(&self.peek_token(0)?.0, TokenKind::Ident(_))
            && matches!(&self.peek_token(1)?.0, TokenKind::Colon)
        {
            let name = must!(self.simple_name())?;
            self.must_token(TokenKind::Colon)?;
            let bound = self.where_type()?;
            let end = self.current_span;
            return Ok(WhereClause::Bound(name, Box::new(bound), start + end));
        }
        let concept = self.concept_expr()?;
        let end = self.current_span;
        Ok(WhereClause::Require(Box::new(concept), start + end))
    }

    /// The right-hand side of a bound or a binding.
    ///
    /// Nilability off, like a type alias and a type parameter's bound: `T: Point`
    /// means `T` is a `Point`. The type grammar and nothing else -- a clause that
    /// computes says so with brackets, because `(...)` is where a type position
    /// reads an expression.
    fn where_type(&mut self) -> Result<TypeDesc, DukaSpannedError> {
        let saved = self.config.default_nonnilable;
        self.config.default_nonnilable = true;
        let result = self.parse_type_annotation();
        self.config.default_nonnilable = saved;
        result
    }

    /// A concept, which is an expression rather than a type: `T == int` computes
    /// an answer, it does not name one.
    ///
    /// Read with the typing context on, so `Sized(T)` is a type call and
    /// `array<T>` is a generic rather than a comparison. The list separator `,`
    /// is not an operator, so the reading stops at the next clause on its own --
    /// there is nothing here to rewind, which is the property that made the old
    /// two-reading parse of a type position untenable.
    fn concept_expr(&mut self) -> Result<Expr, DukaSpannedError> {
        let saved = self.typing_context;
        self.typing_context = true;
        let parsed = self.expr();
        self.typing_context = saved;
        match parsed? {
            Some(expr) => Ok(expr),
            None => Err(self.expected("a concept")),
        }
    }

    #[inline]
    fn expr(&mut self) -> TryDo<Expr, DukaSpannedError> {
        self.nested(|p| p.expr_inner(p.config.use_stmt_expr))
    }

    /// One recursive step of the grammar, refused past the limit.
    ///
    /// `depth` is lowered on the way out -- including on an error -- so the
    /// counter describes the live recursion rather than the parse as a whole.
    fn nested<T>(
        &mut self,
        f: impl FnOnce(&mut Self) -> Result<T, DukaSpannedError>,
    ) -> Result<T, DukaSpannedError> {
        if self.depth >= MAX_NESTING {
            return Err(self.err(DukaParserError::NestingTooDeep(MAX_NESTING)));
        }
        self.depth += 1;
        let out = f(self);
        self.depth -= 1;
        out
    }

    #[inline]
    fn expr_inner(&mut self, use_expr_stmt: bool) -> TryDo<Expr, DukaSpannedError> {
        self.expr_limit(0, use_expr_stmt)
    }

    #[inline]
    fn expr_limit(&mut self, limit: u8, use_expr_stmt: bool) -> TryDo<Expr, DukaSpannedError> {
        let Node(expr, span) = match self.atom_exp(use_expr_stmt)? {
            Some(e) => e,
            None => return Ok(None),
        };
        self.expr_limit_from(limit, use_expr_stmt, expr, span)
    }

    fn expr_limit_from(
        &mut self,
        limit: u8,
        use_expr_stmt: bool,
        mut expr: NodeKind,
        start_span: Span,
    ) -> TryDo<Expr, DukaSpannedError> {
        Ok(Some(many! {
            loop:
            let (tk, _) = self.peek_token(0)?;

            if !tk.is_binop() {
                break self.expr_end(expr, start_span)
            }

            let Some((op, (l, r))) = get_binop_info(tk) else {
                return Err(
                    DukaSpannedError::new( DukaParserError::UnknownOperator(tk.name().into()).into(),  self.current_span,  self.source_info.clone())
                )
            };

            if op.is_single() && l == limit {
                return Err(
                    DukaSpannedError::new( DukaParserError::InvalidOperator(tk.name().into()).into(),  self.current_span,  self.source_info.clone())
                )
            }

            if l <= limit {
                break Node(expr, start_span)
            }

            // consume op
            self.next_token()?;
            let Some(right) = self.expr_limit(r, use_expr_stmt)? else {
                return Err(self.expected(cpar::EXPR));
            };
            expr = NodeKind::Binary(Box::new(self.expr_end(expr, start_span)), Box::new(right), op)

        }))
    }

    fn atom_exp(&mut self, use_expr_stmt: bool) -> TryDo<Expr, DukaSpannedError> {
        let start = self.current_span;
        if self.typing_context {
            oneof! {
                if self.then(TokenKind::Where)? {
                    let start = self.current_span;
                    self.must_token(TokenKind::LParen)?;
                    let pred = self.pattern_type()?;
                    self.must_token(TokenKind::RParen)?;
                    let span = start + self.current_span;
                    return self.finish_member(TypeDesc::Pattern(Box::new(pred), span))
                        .map(|v| v.map(|i| self.expr_end(NodeKind::TypeLit(i), start)));
                }

                if self.then(TokenKind::Type)? {
                    if self.then(TokenKind::LParen)? {
                        let start_span = self.current_span;
                        let expr = must!(self.expr())?;
                        let end = self.current_span;
                        self.must_token(TokenKind::RParen)?;
                        return Ok(Some(self.expr_end(
                            NodeKind::TypeLit(TypeDesc::TypeOf(
                                Box::new(expr),
                                start_span + end,
                            )),
                            start,
                        )));
                    }
                    let (params, body) = if self.then(TokenKind::Fn)? {
                        self.type_fn()?
                    } else {
                        self.must_token(TokenKind::Function)?;
                        self.type_function()?
                    };
                    return Ok(Some(self.expr_end(
                        NodeKind::TypeLit(TypeDesc::FnLit(params, Box::new(body))),
                        start,
                    )));
                }
                if let Some(ty) = self.try_simple_type_value()? {
                    return Ok(Some(self.expr_end(NodeKind::TypeLit(ty), start)));
                }
            }
        }

        let expr = if let Some(res) = self.prefix_exp()? {
            Some(res)
        } else {
            let (tk, start_span) = self.span_start()?;
            let kind = oneof!(
                try match tk =>
                TokenKind::If if use_expr_stmt => {
                    self.next_token()?;
                    self.if_block(true)?
                }
                TokenKind::Match if use_expr_stmt => {
                    self.next_token()?;
                    NodeKind::Match(self.match_block(true)?)
                }
                TokenKind::Do if use_expr_stmt => {
                    self.next_token()?;
                    // a `do` written where a value is wanted takes the same
                    // label a statement one does: `break ::name::` inside it
                    // has to know which block it leaves
                    let label = self.label()?;
                    let block = self.block([TokenKind::End])?;
                    NodeKind::Do(block.into(), false, label)
                }
                TokenKind::While if use_expr_stmt => {
                    self.next_token()?;
                    let banged = self.then(TokenKind::Bang)?;
                    let label = self.label()?;
                    let cond = must!(self.expr())?;
                    self.must_token(TokenKind::Do)?;
                    let body = self.block([TokenKind::End])?;
                    NodeKind::While(Box::new(cond), Box::new(body), banged, label)
                }
                TokenKind::For if use_expr_stmt => {
                    self.next_token()?;
                    let banged = self.then(TokenKind::Bang)?;
                    self.for_stmt(banged)?
                }
                TokenKind::Nil => {
                    self.next_token()?;
                    NodeKind::Literal(ConstValue::Nil)
                }
                TokenKind::True => {
                    self.next_token()?;
                    NodeKind::Literal(ConstValue::Bool(true))
                }
                TokenKind::False => {
                    self.next_token()?;
                    NodeKind::Literal(ConstValue::Bool(false))
                }
                TokenKind::Float(f) => {
                    let k = NodeKind::Literal(ConstValue::Float(*f));
                    self.next_token()?;
                    k
                }
                TokenKind::Int(i) => {
                    let k = NodeKind::Literal(ConstValue::Int(*i));
                    self.next_token()?;
                    k
                }
                TokenKind::String(..) => {
                    let TokenKind::String(v) = self.next_token()?.0 else {
                        unreachable!()
                    };
                    NodeKind::Literal(
                        ConstValue::String(v)
                    )
                }
                TokenKind::Dots => {
                    self.next_token()?;
                    NodeKind::VarArg
                }
                TokenKind::LBrace => must!(self.table_constructor())?,
                TokenKind::LBracket => must!(self.array_constructor())?,
                TokenKind::Function => {
                    self.next_token()?;
                    NodeKind::Function(self.function_body(false)?, [].into())
                }
                TokenKind::At => {
                    let attrs = self.attrs(false)?;
                    self.must_token(TokenKind::Fn)?;
                    NodeKind::Function(self.fn_body()?, attrs)
                },
                TokenKind::Fn => {
                    self.next_token()?;
                    NodeKind::Function(self.fn_body()?, [].into())
                }
                t if t.is_unop() => self.unop_exp()?
            );
            Some(self.expr_end(kind, start_span))
        };
        match expr {
            Some(expr)
                if self.peek_token(0)?.0 == TokenKind::Bang
                    && self.peek_token(1)?.0 == TokenKind::Do =>
            {
                self.next_token()?;
                self.next_token()?;

                let body = self.block([TokenKind::End])?;

                Ok(Some(self.expr_end(
                    NodeKind::BangDo(BangDoNode {
                        context: Box::new(expr),
                        body: Box::new(body),
                    }),
                    start,
                )))
            }
            _ => Ok(expr),
        }
    }

    fn unop_exp(&mut self) -> Result<NodeKind, DukaSpannedError> {
        let tk = self.next_token()?.0;
        Ok(NodeKind::Unary(
            // ATTENTION! unary expression should be the max
            Box::new(must!(self.expr_limit(u8::MAX, true))?),
            match tk {
                TokenKind::Minus => UnOp::Minus,
                TokenKind::Not => UnOp::Not,
                TokenKind::Length => UnOp::Length,
                TokenKind::BitTilde => UnOp::BitNot,
                _ => unreachable!(),
            },
        ))
    }

    fn args(&mut self) -> TryDo<Vec<Expr>, DukaSpannedError> {
        let (tk, start_span) = self.span_start()?;
        Ok(Some(oneof!(
            try match tk =>
            TokenKind::LParen =>
                between!(self:
                    must opt(self.expr_list())[Some(vec![])]
                    in LParen, RParen
                ).unwrap_or_default(),
            TokenKind::LBracket => {
                let array = must!(self.array_constructor())?;
                vec![self.expr_end(array, start_span)]
            }
            TokenKind::LBrace => {
                let table = must!(self.table_constructor())?;
                vec![self.expr_end(table, start_span)]
            }
            TokenKind::String(..) => {
                let TokenKind::String(val) = self.next_token()?.0 else {
                    unreachable!()
                };
                let str = NodeKind::Literal(ConstValue::String(val));
                vec![self.expr_end(str, start_span)]
            }
        )))
    }

    /// already checked
    fn array_constructor(&mut self) -> TryDo<NodeKind, DukaSpannedError> {
        self.next_token()?; //already checked
        let mut items = vec![];
        if !self.then(TokenKind::RBracket)? {
            opt![if let Some(e) = self.expr()? {
                items.push(e);
            }];
            many! {
                self then Comma or SemiColon:
                if self.lookahead_token(TokenKind::RBracket, 0)? {
                    break;
                } else {
                    let e = must!(self.expr())?;
                    items.push(e);
                }
            }
            self.must_token(TokenKind::RBracket)?;
        }
        Ok(Some(NodeKind::Array(items.into())))
    }

    /// already checked
    fn table_constructor(&mut self) -> TryDo<NodeKind, DukaSpannedError> {
        self.next_token()?; // already checked
        let mut fields = vec![];

        if !self.then(TokenKind::RBrace)? {
            opt![if let Some(f) = self.field()? {
                fields.push(f);
            }];

            many! {
                self then Comma or SemiColon:
                // {...,}
                if self.lookahead_token(TokenKind::RBrace, 0)? {
                    break
                } else {
                    let f = must!(self.field())?;
                    fields.push(f)
                }
            }

            self.must_token(TokenKind::RBrace)?;
        }

        Ok(Some(NodeKind::Table(fields.into())))
    }

    fn field(&mut self) -> TryDo<Field, DukaSpannedError> {
        Ok(oneof! {if:
            case self.then(TokenKind::LBracket)? => {
                let key = must!(self.expr())?;

                self.must_token(TokenKind::RBracket)?;

                let ty = opt![self
                    then Colon:
                    {
                        Some(self.parse_type_annotation()?)
                    }
                    else: None
                ];

                self.must_token(TokenKind::Assign)?;

                let val = must!(self.expr())?;

                Some(Field::KeyValue(key, val, ty))
            },
            case self.lookahead_token(TokenKind::Assign, 1)? || self.lookahead_token(TokenKind::Colon, 1)? => {
                let (key, start_span) = self.must_ident()?;

                let ty = opt![self
                    then Colon:
                    {
                        Some(self.parse_type_annotation()?)
                    }
                    else: None
                ];

                self.must_token(TokenKind::Assign)?;

                let val = must!(self.expr())?;

                Some(Field::NameValue((key, start_span), val, ty))
            }
            else: {
                self.expr()?.map(Field::Value)
            }
        })
    }

    fn name_list(&mut self) -> Result<Vec<Name>, DukaSpannedError> {
        Ok(list!(self:
            by Comma separate (self.must_ident())
            nonempty
        ))
    }

    fn attr_name_list(&mut self) -> Result<Vec<AttrTypedName>, DukaSpannedError> {
        Ok(list!(self:
            by Comma separate (self.var_attr_name())
            nonempty
        ))
    }

    fn expr_list(&mut self) -> TryDo<Vec<Expr>, DukaSpannedError> {
        Ok(list!(self:
            by Comma separate (self.expr())
            empty[None]
        ))
    }

    /// A type position.
    #[inline(always)]
    fn parse_type_annotation(&mut self) -> Result<TypeDesc, DukaSpannedError> {
        self.nested(|p| p.parse_annotated(0))
    }

    /// Simple type value, (no type function)
    fn try_simple_type_value(&mut self) -> Result<Option<TypeDesc>, DukaSpannedError> {
        let starts_type = match &self.peek_token(0)?.0 {
            TokenKind::Ident(_)
            | TokenKind::String(_)
            | TokenKind::Int(_)
            | TokenKind::Float(_)
            | TokenKind::True
            | TokenKind::False
            | TokenKind::Nil
            | TokenKind::LParen
            // `[a, b]` is a tuple type and `{k: v}` a record type here; left out of this
            // list they were read as array and table literals instead.
            | TokenKind::LBracket
            | TokenKind::LBrace
            | TokenKind::Function
            | TokenKind::Fn => true,
            _ => return Ok(None),
        };
        if !starts_type {
            return Ok(None);
        }

        if self.typing_context
            && matches!(&self.peek_token(0)?.0, TokenKind::Ident(name) if name != "func")
            && matches!(&self.peek_token(1)?.0, TokenKind::LParen)
        {
            return Ok(None);
        }

        if self.typing_context
            && matches!(&self.peek_token(0)?.0, TokenKind::LBrace)
            && matches!(&self.peek_token(2)?.0, TokenKind::Assign)
        {
            return Ok(None);
        }
        let saved = self.config.default_nonnilable;
        self.config.default_nonnilable = true;
        // A type read from an expression atom stops at the atom: `a and b` is
        // the expression's `and`, not a type-level conjunction of two values.
        let saved_logic = self.suppress_type_logic;
        self.suppress_type_logic = true;
        let result = self.parse_annotated(0);
        self.suppress_type_logic = saved_logic;
        self.config.default_nonnilable = saved;
        result.map(Some)
    }

    #[inline(always)]
    /// Parse a type annotation.
    /// Each atom is nullable by default (depend on config); `!` strips its `| nil`, `?` adds it.
    fn parse_annotated(&mut self, limit: u8) -> Result<TypeDesc, DukaSpannedError> {
        let mut atom = must!(self.try_type_atom())?;
        Ok(many! {
            loop:
            let (tk, _) = self.peek_token(0)?;

            if !tk.is_typeop() {
                break atom
            }

            if let Some((op, (l, r))) = get_typeop_info(tk)
            {
                if l <= limit {
                    break atom
                }

                // consume op
                self.next_token()?;
                let right = self.parse_annotated(r)?;
                match op {
                    TypeOp::Intersect => atom = atom.intersect(right),
                    TypeOp::Union => atom = atom.union(right)
                }
            } else {
                return Err(
                    DukaSpannedError::new(DukaParserError::UnknownOperator(tk.name().into()).into(),  self.current_span,  self.source_info.clone())
                )
            }
        })
    }

    /// `<` names a generic application only when a matching `>` closes it
    /// before an expression terminator. Otherwise a comparison such as
    /// `pat < #vals then` would be read as a type argument list.
    fn generic_application_follows(&mut self) -> Result<bool, DukaSpannedError> {
        let mut depth = 0usize;
        let mut i = 1;
        while i < 128 {
            let (tk, _) = self.peek_token(i)?;
            match tk {
                TokenKind::Less => depth += 1,
                TokenKind::Greater if depth == 1 => {
                    return Ok(true);
                }
                TokenKind::Greater if depth > 1 => depth -= 1,
                TokenKind::ShiftR if depth <= 2 => return Ok(true),
                TokenKind::ShiftR => depth -= 2,
                TokenKind::GreaterEqual | TokenKind::LessEqual => return Ok(false),
                TokenKind::Then
                | TokenKind::Do
                | TokenKind::End
                | TokenKind::And
                | TokenKind::Or
                | TokenKind::SemiColon
                | TokenKind::Assign => return Ok(false),
                _ => {}
            }
            i += 1;
        }
        Ok(false)
    }

    /// without '<', nonempty, '>' is consumed
    fn ty_par_list(&mut self) -> Result<Vec<TypeDesc>, DukaSpannedError> {
        let mut args = vec![];
        let saved_args = self.in_type_args;
        let saved_nil = self.config.default_nonnilable;
        self.in_type_args = true;
        self.config.default_nonnilable = true;
        let result = {
            loop {
                // The shape parser, not `parse_type_annotation`, which is the
                // same reader; the difference is the flag above.
                args.push(self.parse_annotated(0)?);
                if self.close_angle()? {
                    break;
                }
                self.must_token(TokenKind::Comma)?;
            }
            Ok(args)
        };
        self.in_type_args = saved_args;
        self.config.default_nonnilable = saved_nil;
        result
    }

    fn try_kind_shape(&mut self) -> Result<Option<(KindShape, Span)>, DukaSpannedError> {
        let shape = oneof! { match &self.peek_token(0)?.0 {
            TokenKind::Object => Some(KindShape::Object),
            TokenKind::Enum => Some(KindShape::Enum),
            TokenKind::Ident(name) => KindShape::from_name(name),
            _ => None,
        }};
        let Some(shape) = shape else {
            return Ok(None);
        };
        let span = self.next_token()?.1;
        Ok(Some((shape, span)))
    }

    fn kind_bound_follows(&mut self) -> Result<bool, DukaSpannedError> {
        Ok(matches!(
            &self.peek_token(0)?.0,
            TokenKind::Ident(_)
                | TokenKind::Type
                | TokenKind::Fn
                | TokenKind::Function
                | TokenKind::Object
                | TokenKind::String(_)
                | TokenKind::Int(_)
                | TokenKind::Float(_)
                | TokenKind::True
                | TokenKind::False
                | TokenKind::Nil
                | TokenKind::LBracket
                | TokenKind::LBrace
                | TokenKind::Minus
                | TokenKind::LParen
        ))
    }

    fn try_type_atom(&mut self) -> Result<Option<TypeDesc>, DukaSpannedError> {
        if self.then(TokenKind::Not)?
            && let Some(operand) = self.try_type_atom_inner()?
        {
            let span = self.current_span;
            let node = Node(
                NodeKind::Unary(Box::new(Node(NodeKind::TypeLit(operand), span)), UnOp::Not),
                span,
            );
            return Ok(Some(TypeDesc::Expr(Box::new(node))));
        }
        let Some(mut atom) = self.try_type_atom_inner()? else {
            return Ok(None);
        };
        while !self.suppress_type_logic
            && matches!(&self.peek_token(0)?.0, TokenKind::And | TokenKind::Or)
        {
            let op = if self.then(TokenKind::And)? {
                BinOp::And
            } else {
                self.next_token()?;
                BinOp::Or
            };
            let Some(rhs) = self.try_type_atom_inner()? else {
                break;
            };
            let span = atom.span().unwrap_or_default() + rhs.span().unwrap_or_default();
            let left = Node(NodeKind::TypeLit(atom), span);
            let right = Node(NodeKind::TypeLit(rhs), span);
            atom = TypeDesc::Expr(Box::new(Node(
                NodeKind::Binary(Box::new(left), Box::new(right), op),
                span,
            )));
        }
        Ok(Some(atom))
    }

    fn try_type_atom_inner(&mut self) -> Result<Option<TypeDesc>, DukaSpannedError> {
        // `where(...)` is a standalone pattern value. It is an atom like `int`;
        // `&` later attaches it to a base type.
        // `not where(...)` negates a standalone pattern, the same unary algebra
        // unit has. Only a `where(...)` operand is accepted here so a value-level
        // `not` elsewhere keeps its own meaning.
        if self.then(TokenKind::Not)? && matches!(&self.peek_token(0)?.0, TokenKind::Where) {
            let start = self.current_span;
            let operand = must!(self.try_type_atom())?;
            let span = start + self.current_span;
            let node = Node(
                NodeKind::Unary(Box::new(Node(NodeKind::TypeLit(operand), span)), UnOp::Not),
                span,
            );
            return self.finish_member(TypeDesc::Expr(Box::new(node)));
        }

        if self.then(TokenKind::Where)? {
            let start = self.current_span;
            self.must_token(TokenKind::LParen)?;
            let pred = self.pattern_type()?;
            self.must_token(TokenKind::RParen)?;
            let span = start + self.current_span;
            return self.finish_member(TypeDesc::Pattern(Box::new(pred), span));
        }

        if self.then(TokenKind::Type)? {
            let ty_span = self.current_span;
            if self.then(TokenKind::LParen)? {
                let start_span = self.current_span;
                let expr = must!(self.expr())?;
                let end = self.current_span;
                self.must_token(TokenKind::RParen)?;
                return self.finish_member(TypeDesc::TypeOf(Box::new(expr), start_span + end));
            }
            let (params, body) = oneof! { if self.then(TokenKind::Fn)? {
                self.type_fn()?
            } else if self.then(TokenKind::Function)? {
                self.type_function()?
            } else if self.kinding_context {
                if let Some((shape, span)) = self.try_kind_shape()? {
                    let args = opt![if matches!(self.peek_token(0)?.0, TokenKind::Less) {
                        self.next_token()?;
                        self.ty_par_list()?
                    } else {
                        vec![]
                    }];
                    return self.finish_member(TypeDesc::ShapeTypeKind(
                        shape,
                        args.into_boxed_slice(),
                        span,
                    ));
                }
                return self.finish_member(TypeDesc::AnyTypeKind(ty_span));
            } else {
                let got = self.peek_token(0)?.0.name().into();
                return Err(self.err(DukaParserError::UnexpectedToken {
                    got,
                    expected: "fn, function, or ( after type".into(),
                }));
            }};
            return self.finish_member(TypeDesc::FnLit(params, Box::new(body)));
        }

        if self.config.type_annotations {
            let qual_kind = match &self.peek_token(0)?.0 {
                TokenKind::Object => Some(QualKind::Object),
                TokenKind::Enum => Some(QualKind::Enum),
                TokenKind::Ident(n) if n == ctype::USERDATA => {
                    // `userdata` is an ordinary identifier; it is a qualifier only
                    // when another name (or a dotted path) follows it.
                    if matches!(
                        self.peek_token(1)?.0,
                        TokenKind::Ident(_) | TokenKind::Object | TokenKind::Enum
                    ) {
                        Some(QualKind::UserData)
                    } else {
                        None
                    }
                }
                _ => None,
            };
            if let Some(kind) = qual_kind {
                self.next_token()?;
                let (first, span) = self.must_ident()?;
                let mut modules = vec![];
                let mut name = first;
                while self.then(TokenKind::Dot)? {
                    modules.push(name.into_boxed_str());
                    let (part, _) = self.must_ident()?;
                    name = part;
                }
                let args = if self.peek_token(0)?.0 == TokenKind::Less {
                    self.next_token()?;
                    self.ty_par_list()?.into_boxed_slice()
                } else {
                    [].into()
                };
                return self.finish_member(TypeDesc::Qualified(
                    kind,
                    QualName {
                        modules: modules.into(),
                        name: name.into_boxed_str(),
                    },
                    args,
                    span,
                ));
            }
        }

        // oneof
        let keywordish = match &self.peek_token(0)?.0 {
            TokenKind::Ident(name) => Some(name.clone()),
            _ => None,
        };

        // `Self` is the type that encloses this annotation. It is read as a
        // type of its own rather than as a name, so no alias can shadow it.
        if keywordish.as_deref() == Some("Self") {
            let (_, span) = self.next_token()?;
            return self.finish_member(TypeDesc::SelfType(span));
        }

        if self.kinding_context && keywordish.as_deref() == Some(ctype::CONST) {
            let (_, span) = self.next_token()?;
            let bound = if self.kind_bound_follows()? {
                Some(Box::new(self.parse_type_annotation()?))
            } else {
                None
            };
            return self.finish_member(TypeDesc::ConstLitKind(bound, span));
        }

        if self.config.type_annotations
            && keywordish.is_some()
            && matches!(&self.peek_token(1)?.0, TokenKind::Less)
            && self.generic_application_follows()?
        {
            let (name, name_span) = match self.peek_token(0)? {
                (TokenKind::Ident(name), span) => (name.clone(), *span),
                _ => unreachable!(),
            };

            self.next_token()?; // ident
            self.next_token()?; // less <
            let mut args = self.ty_par_list()?;

            let ty = match name.as_str() {
                ctype::ARR | ctype::LIST if args.len() == 1 => TypeDesc::array_of(args.pop()),
                ctype::TAB if args.len() == 2 => {
                    let v = args.pop().unwrap();
                    let k = args.pop().unwrap();
                    TypeDesc::table_of(Some(k), Some(v))
                }
                _ => TypeDesc::Generic(name.into_boxed_str(), args.into(), name_span),
            };
            return self.finish_member(ty);
        }

        // function
        let is_func = matches!(
            &self.peek_token(0)?.0,
            TokenKind::Ident(name) if name.as_str() == "func"
        ) || matches!(&self.peek_token(0)?.0, TokenKind::Function | TokenKind::Fn);
        if is_func {
            self.next_token()?;
            if !self.then(TokenKind::LParen)? {
                return self.finish_member(TypeDesc::function_of(None));
            }
            let (params, var_arg) = self.parse_fn_params()?;
            let (returns, return_var_arg, _, return_var_arg_bind) =
                if self.then(TokenKind::Arrow)? {
                    must!(self.parse_fn_returns())?
                } else {
                    ([].into(), false, None, None)
                };

            let effects = opt![if self.lookahead_token(TokenKind::Colon, 0)?
                && self.lookahead_token(TokenKind::At, 1)?
            {
                self.next_token()?;
                let attrs = self.attrs(false)?;
                attributes::get_effects(&attrs).map_err(|(atom, reason, span)| {
                    DukaSpannedError::new(
                        DukaParserError::InvalidAttribute(
                            catt::EFFECTS.into(),
                            format!("\"{atom}\" is invalid: {reason}").into_boxed_str(),
                        )
                        .into(),
                        span,
                        self.source_info.clone(),
                    )
                })?
            } else {
                None
            }];

            return self.finish_member(TypeDesc::function_of(Some(FunctionSig {
                params,
                var_arg,
                returns,
                return_var_arg,
                return_var_arg_bind,
                effects,
            })));
        }

        // keywordish ident to type
        if let Some(ty) = self.try_parse_basic_type()? {
            return self.finish_member(TypeDesc::Pure(ty));
        }

        // literal type
        if self.config.type_annotations {
            oneof! {
                let tk = &self.peek_token(0)?.0;

                if matches!(tk, TokenKind::LBracket) {
                    self.next_token()?;
                    let mut items = vec![];
                    let mut rest = false;
                    if !self.lookahead_token(TokenKind::RBracket, 0)? {
                        loop {
                            if self.then(TokenKind::Dots)? {
                                if self.lookahead_token(TokenKind::RBracket, 0)? {
                                    rest = true;
                                    break;
                                }
                                let ty = self.parse_type_annotation()?;
                                let span = ty.span().unwrap_or(Span::EMPTY);
                                items.push(TypeDesc::Splice(Box::new(ty), span));
                            } else {
                                items.push(self.parse_type_annotation()?);
                            }
                            if !self.then(TokenKind::Comma)? {
                                break;
                            }
                            if self.lookahead_token(TokenKind::RBracket, 0)? {
                                break;
                            }
                        }
                    }
                    self.must_token(TokenKind::RBracket)?;
                    return self.finish_member(TypeDesc::tuple_of(items.into_boxed_slice(), rest))
                }
                else if matches!(tk, TokenKind::LBrace) {
                    // `{k = v}` is a table and `{k: v}` is a record
                    if matches!(&self.peek_token(2)?.0, TokenKind::Assign) {
                        let start_span = self.current_span;
                        let Node(kind, end) = must!(self.expr())?;
                        return self.finish_member(TypeDesc::Expr(Box::new(Node(
                            kind,
                            start_span + end,
                        ))));
                    }
                    let pairs = between!(self:
                        must opt({
                            Ok(list!(self:
                                by Comma separate ({
                                    let (name, span) = self.must_ident()?;
                                    self.must_token(TokenKind::Colon)?;
                                    let ty = self.parse_type_annotation()?;
                                    Ok(TypeField::new(name.into_boxed_str(), span, ty))
                                })
                                nonempty
                            ))
                        })[vec![]]
                        in LBrace, RBrace
                    );
                    return self.finish_member(TypeDesc::typetable_of(pairs.into_boxed_slice()))
                }
                else if matches!(tk, TokenKind::Minus) {
                    if let TokenKind::Int(i) = &self.peek_token(1)?.0 {
                        let i = -*i;
                        self.next_token()?;
                        self.next_token()?;
                        return self.finish_member(TypeDesc::Pure(Type::Literal(
                            ConstValue::Int(i)
                        )));
                    }
                }
                else if let Some(lit) = match tk {
                    TokenKind::String(s) => Some(ConstValue::String(s.clone())),
                    TokenKind::Int(i) => Some(ConstValue::Int(*i)),
                    TokenKind::Float(f) => Some(ConstValue::Float(*f)),
                    TokenKind::True => Some(ConstValue::Bool(true)),
                    TokenKind::False => Some(ConstValue::Bool(false)),
                    TokenKind::Nil => Some(ConstValue::Nil),
                    _ => None,
                } {
                    self.next_token()?;
                    let atom = TypeDesc::Pure(Type::Literal(lit));
                    if matches!(
                        self.peek_token(0)?.0,
                        TokenKind::Plus
                            | TokenKind::Minus
                            | TokenKind::Multiply
                            | TokenKind::Divide
                            | TokenKind::IDivide
                            | TokenKind::Mod
                            | TokenKind::Pow
                    ) {
                        let span = atom.span().unwrap_or_default();
                        let left = NodeKind::TypeLit(atom);
                        let Node(kind, span) = must!(self.expr_limit_from(0, false, left, span))?;
                        return self.finish_member(TypeDesc::Expr(Box::new(Node(kind, span))));
                    }
                    return self.finish_member(atom);
                }
            }
        }

        // `(` `)`
        if self.then(TokenKind::LParen)? {
            let saved_typing = self.typing_context;
            let saved_nil = self.config.default_nonnilable;
            self.typing_context = true;
            self.config.default_nonnilable = true;
            let Node(kind, inner) = must!(self.expr())?;
            self.typing_context = saved_typing;
            self.config.default_nonnilable = saved_nil;
            let group = match kind {
                NodeKind::TypeLit(td) => td,
                other => TypeDesc::Expr(Box::new(Node(other, inner))),
            };
            self.must_token(TokenKind::RParen)?;
            return self.finish_member(group);
        }

        // try for TypeCall
        let (name, name_span) = match self.peek_token(0)? {
            (TokenKind::Ident(name), span) => (name.clone(), *span),
            _ => return Ok(None),
        };
        self.next_token()?;

        if self.config.type_annotations && self.peek_token(0)?.0 == TokenKind::LParen {
            let saved = self.config.default_nonnilable;
            self.config.default_nonnilable = true;
            let result = {
                let args = between!(self:
                    must opt({
                        Ok(list!(self:
                            by Comma separate (self.parse_type_annotation())
                            nonempty
                        ))
                    })[vec![]]
                    in LParen, RParen
                );
                Ok(Some(type_application(
                    name.clone().into_boxed_str(),
                    args.into(),
                    name_span,
                )))
            }?;
            self.config.default_nonnilable = saved;
            if let Some(ty) = result {
                return self.finish_member(ty);
            }
        }
        self.finish_member(TypeDesc::Named(name.into_boxed_str(), name_span))
    }

    /// Apply the `!` / `?` postfix (at the atom level), or the default
    /// nullability from the config when neither suffix is present.
    /// One `.name`, read as far past the name as it goes.
    ///
    /// `m.f(a)` applies something and `m.Pair<int, string>` says what a class was
    /// applied to; the arguments of the second belong to the name in front of them,
    /// so they stay on the path rather than becoming a call.
    fn step_member(
        &mut self,
        base: &TypeDesc,
        member: TypeDesc,
        span: Span,
    ) -> Result<TypeDesc, DukaSpannedError> {
        let named = matches!(
            &(member),
            TypeDesc::Pure(DukaType {
                kind: TypeKind::Literal(ConstValue::String(_)),
                ..
            })
        );
        if named && self.config.type_annotations && self.then(TokenKind::Less)? {
            let saved = self.config.default_nonnilable;
            self.config.default_nonnilable = true;
            // `ty_par_list` closes the list itself, which is why nothing is read
            // after it here: closing a second time finds whatever follows the
            // `>` -- the `=` of a binding -- and asks for another `>`.
            let args = self.ty_par_list()?;
            self.config.default_nonnilable = saved;
            let TypeDesc::Pure(DukaType {
                kind: TypeKind::Literal(ConstValue::String(name)),
                ..
            }) = &(member)
            else {
                unreachable!("`named` said so")
            };
            let name = String::from_utf8_lossy(&name).into_owned();
            let base = path_of(base, span);
            let path = Path::Chain(
                Box::new(Path::Chain(Box::new(base), PathSuffix::Dot((name, span)))),
                PathSuffix::TypeArgs(args.into(), span),
            );
            return Ok(TypeDesc::Expr(Box::new(Node(
                NodeKind::Access(Box::new(path)),
                span,
            ))));
        }
        let args = if self.config.type_annotations && self.peek_token(0)?.0 == TokenKind::LParen {
            let saved = self.config.default_nonnilable;
            self.config.default_nonnilable = true;
            let args = between!(self:
                must opt({
                    Ok(list!(self:
                        by Comma separate (self.parse_type_annotation())
                        nonempty
                    ))
                })[vec![]]
                in LParen, RParen
            );
            self.config.default_nonnilable = saved;
            Some(args)
        } else {
            None
        };
        Ok(type_access(
            base.clone(),
            member,
            args.map(|a| a.into()),
            span,
        ))
    }

    fn finish_member(&mut self, ty: TypeDesc) -> Result<Option<TypeDesc>, DukaSpannedError> {
        let mut ty = ty;
        loop {
            // A type-position call can be chained: `Make()(x)` applies the type
            // closure returned by `Make` to `x`. Only a call expression can be
            // called again; other shapes keep their existing meaning of `(`.
            let chainable = matches!(&ty, TypeDesc::Expr(e) if matches!(e.0, NodeKind::Call(..)));
            if chainable && self.peek_token(0)?.0 == TokenKind::LParen {
                let start = self.current_span;
                let saved = self.config.default_nonnilable;
                self.config.default_nonnilable = true;
                let args = between!(self:
                    must opt({
                        Ok(list!(self:
                            by Comma separate (self.parse_type_annotation())
                            nonempty
                        ))
                    })[vec![]]
                    in LParen, RParen
                );
                self.config.default_nonnilable = saved;
                let span = start + self.current_span;
                let callee = match &ty {
                    TypeDesc::Expr(e) => e.clone(),
                    _ => unreachable!("chainable"),
                };
                let args = args
                    .into_iter()
                    .map(|a| Node(NodeKind::TypeLit(a), span))
                    .collect();
                ty = TypeDesc::Expr(Box::new(Node(NodeKind::Call(callee, args), span)));
                continue;
            }
            oneof! {
                let (member, span) = if self.then(TokenKind::Dot)? {
                    let (member, member_span) = match self.peek_token(0)? {
                        (TokenKind::Ident(name), span) => (name.clone(), *span),
                        _ => {
                            let (tok, _) = self.peek_token(0)?;
                            let got: Box<str> = tok.name().into();
                            return Err(self.err(DukaParserError::UnexpectedToken {
                                got,
                                expected: "identifier".into(),
                            }));
                        }
                    };
                    self.next_token()?;
                    (TypeDesc::Pure(Type::Literal(ConstValue::String(member.into_bytes().into_boxed_slice()))), member_span)
                }
                else if self.then(TokenKind::LBracket)? {
                    let start = self.current_span;
                    let idx = must!(self.try_simple_type_value())?;
                    let end = self.current_span;
                    self.must_token(TokenKind::RBracket)?;
                    (idx, start + end)
                }
                else {
                    break
                };
                ty = self.step_member(&ty, member, span)?;
            }
        }
        Ok(Some(oneof! {
            if self.then(TokenKind::Bang)? {
                ty.nonnilable()
            } else if self.then(TokenKind::Question)? {
                ty.nilable()
            }             else if matches!( &(ty),
                TypeDesc::Pure(DukaType { kind: TypeKind::Literal(_), .. })
                    | TypeDesc::Expr(_)
                    | TypeDesc::TypeOf(..)
            ) || self.config.default_nonnilable
            {
                ty
            } else {
                ty.nilable()
            }
        }))
    }

    /// `->` is consumed
    /// returns `(returns, return_var_arg, ensure)`
    fn parse_fn_returns(
        &mut self,
    ) -> TryDo<
        (
            Box<[TypeDesc]>,
            bool,
            Option<(Box<Expr>, Span)>,
            Option<Name>,
        ),
        DukaSpannedError,
    > {
        let saved = self.config.default_nonnilable;
        self.config.default_nonnilable = true;
        let result = self.parse_fn_returns_inner();
        self.config.default_nonnilable = saved;
        result
    }

    /// The optional collect target behind a return position's `...`
    fn opt_pack_name(&mut self) -> Result<Option<Name>, DukaSpannedError> {
        if let TokenKind::Ident(_) = &self.peek_token(0)?.0 {
            Ok(Some(self.must_ident()?))
        } else {
            Ok(None)
        }
    }

    fn parse_fn_returns_inner(
        &mut self,
    ) -> TryDo<
        (
            Box<[TypeDesc]>,
            bool,
            Option<(Box<Expr>, Span)>,
            Option<Name>,
        ),
        DukaSpannedError,
    > {
        oneof! {
            if self.then(TokenKind::Ensure)? {
                let start = self.current_span;
                let expr = Box::new(self.concept_expr()?);
                let span = start + self.current_span;
                return Ok(Some(([].into(), false, Some((expr, span)), None)));
            }
            if self.then(TokenKind::Dots)? {
                let bind = self.opt_pack_name()?;
                return Ok(Some(([].into(), true, None, bind)));
            }
            if !self.then(TokenKind::LParen)? {
                let ty = self.parse_type_annotation()?;
                return Ok(Some(([ty].into(), false, None, None)));
            }
            let mut returns = vec![];
            if self.then(TokenKind::RParen)? {
                return Ok(Some(([].into(), false, None, None)));
            }
            if self.then(TokenKind::Dots)? {
                let bind = self.opt_pack_name()?;
                self.must_token(TokenKind::RParen)?;
                return Ok(Some(([].into(), true, None, bind)));
            }
            loop {
                returns.push(self.parse_type_annotation()?);
                if !self.then(TokenKind::Comma)? {
                    break;
                }
                if self.then(TokenKind::Dots)? {
                    let bind = self.opt_pack_name()?;
                    self.must_token(TokenKind::RParen)?;
                    return Ok(Some((returns.into(), true, None, bind)));
                }
            }
            self.must_token(TokenKind::RParen)?;
            Ok(Some((returns.into(), false, None, None)))
        }
    }

    /// `(` is consumed
    /// returns `(params, var_arg)`
    fn parse_fn_params(&mut self) -> Result<(Box<[TypeDesc]>, bool), DukaSpannedError> {
        let mut params = vec![];
        if self.peek_token(0)?.0 == TokenKind::RParen {
            self.next_token()?;
            return Ok(([].into(), false));
        }
        if self.then(TokenKind::Dots)? {
            self.must_token(TokenKind::RParen)?;
            return Ok(([].into(), true));
        }
        loop {
            params.push(self.parse_type_annotation()?);
            if !self.then(TokenKind::Comma)? {
                break;
            }
            if self.then(TokenKind::Dots)? {
                self.must_token(TokenKind::RParen)?;
                return Ok((params.into(), true));
            }
        }
        self.must_token(TokenKind::RParen)?;
        Ok((params.into(), false))
    }

    fn try_parse_basic_type(&mut self) -> Result<Option<Type>, DukaSpannedError> {
        match &self.peek_token(0)?.0 {
            TokenKind::Ident(name) => {
                let Some(ty) = Type::from_keyword(name.as_str()) else {
                    return Ok(None);
                };
                self.next_token()?;
                Ok(Some(ty))
            }
            TokenKind::Nil => {
                self.next_token()?;
                Ok(Some(Type::Nil))
            }
            _ => Ok(None),
        }
    }

    // without `<` `>`
    fn par_list(
        &mut self,
        has_var: bool,
        after_defaults: bool,
    ) -> Result<Vec<Param>, DukaSpannedError> {
        let parse_param = |me: &mut Self| {
            if has_var && matches!(me.peek_token(0)?.0, TokenKind::LBrace | TokenKind::LBracket) {
                let term = me.destruct_term()?;
                let ty = me.type_annotation()?;
                let default =
                    opt![me then Assign: { Some(Box::new(must!(me.expr())?)) } else: None];
                return match term {
                    DestructingTerm::Term(d) => Ok(Param::Destructure(d, ty, default)),
                    DestructingTerm::Group(d, group_ty, group_default) => Ok(Param::Destructure(
                        *d,
                        group_ty.or(ty),
                        default.or(group_default),
                    )),
                    DestructingTerm::Bind((name, span), td, dv) => {
                        Ok(Param::Named((name, span), td.or(ty), default.or(dv)))
                    }
                    DestructingTerm::Ignored(..) | DestructingTerm::Rest(..) => {
                        Err(me.err(DukaParserError::UnexpectedToken {
                            got: "_".into(),
                            expected: "a destructuring pattern of { } or [ ]".into(),
                        }))
                    }
                };
            }

            let name = me.must_ident()?;
            let ty = if me.config.type_annotations && me.then(TokenKind::Colon)? {
                Some(me.parse_type_annotation()?)
            } else {
                None
            };
            let default = opt![me then Assign: { Some(Box::new(must!(me.expr())?)) } else: None];
            Ok(Param::Named(name, ty, default))
        };
        Ok(if has_var && self.then(TokenKind::Dots)? {
            // `(...)` 单独作为唯一参数
            vec![if self.typing_context {
                self.type_rest_value_param()?
            } else {
                Param::Var(
                    self.current_span,
                    opt![if self.then(TokenKind::Colon)? {
                        Some(self.must_ident()?)
                    } else {
                        None
                    }],
                )
            }]
        } else {
            let mut res: Vec<Param> = vec![];
            res.push(parse_param(self)?);
            while self.then(TokenKind::Comma)? {
                if has_var && self.then(TokenKind::Dots)? {
                    res.push(if self.typing_context {
                        self.type_rest_value_param()?
                    } else {
                        Param::Var(
                            self.current_span,
                            opt![if self.then(TokenKind::Colon)? {
                                Some(self.must_type_name()?)
                            } else {
                                None
                            }],
                        )
                    });
                    break;
                }
                let param = parse_param(self)?;
                if !after_defaults
                    && res.iter().any(|p| p.default().is_some())
                    && param.default().is_none()
                {
                    let span = param.name().map(|n| n.1).unwrap_or(self.current_span);
                    return Err(DukaSpannedError::new(
                        DukaParserError::RequiredAfterDefault.into(),
                        span,
                        self.source_info.clone(),
                    ));
                }
                res.push(param);
            }
            res
        })
    }
    fn type_fn_params(&mut self) -> Result<Box<[TypeFnParam]>, DukaSpannedError> {
        let saved_kind = self.kinding_context;
        self.kinding_context = true;
        let parse_param = |p: &mut Self| {
            let name = p.must_type_name()?;
            let param = if p.config.type_annotations && p.then(TokenKind::Colon)? {
                let desc = p.parse_type_annotation()?;
                TypeFnParam::lower(name, desc)
            } else {
                TypeFnParam::Name(name, None)
            };
            let default = if p.then(TokenKind::Assign)? {
                let saved = p.config.default_nonnilable;
                p.config.default_nonnilable = true;
                let ty = p.parse_type_annotation();
                p.config.default_nonnilable = saved;
                Some(ty?)
            } else {
                None
            };
            Ok(param.with_default(default))
        };
        let mut res: Vec<TypeFnParam> = vec![];
        if self.then(TokenKind::Dots)? {
            self.kinding_context = saved_kind;
            return Ok(vec![self.type_rest_param()?].into_boxed_slice());
        }
        loop {
            let param = parse_param(self)?;
            if res.iter().any(|p| p.default().is_some()) && param.default().is_none() {
                let span = param.name().map(|n| n.1).unwrap_or(self.current_span);
                return Err(DukaSpannedError::new(
                    DukaParserError::RequiredAfterDefault.into(),
                    span,
                    self.source_info.clone(),
                ));
            }
            res.push(param);
            if !self.then(TokenKind::Comma)? {
                break;
            }
            // the rest parameter goes last, the way it does in a function's
            // own parameter list
            if self.then(TokenKind::Dots)? {
                res.push(self.type_rest_param()?);
                break;
            }
        }
        self.kinding_context = saved_kind;
        Ok(res.into_boxed_slice())
    }

    /// The `...` of a type context: a name after it collects the arguments it
    /// stands for, a bare `...` keeps the position as one of ignore-what-follows
    fn type_rest_param(&mut self) -> Result<TypeFnParam, DukaSpannedError> {
        match &self.peek_token(0)?.0 {
            TokenKind::Ident(_) => {
                let (name, span) = self.must_type_name()?;
                Ok(TypeFnParam::Var(span, Some((name, span))))
            }
            _ => Ok(TypeFnParam::Var(self.current_span, None)),
        }
    }

    /// The same `...` read as a value-level parameter, which is what a regular
    /// parameter list in a type context holds
    fn type_rest_value_param(&mut self) -> Result<Param, DukaSpannedError> {
        match self.type_rest_param()? {
            TypeFnParam::Var(span, Some(name)) => Ok(Param::Pack((name.0, span), span)),
            TypeFnParam::Var(span, None) => Ok(Param::Var(span, None)),
            _ => unreachable!("type_rest_param yields a Var"),
        }
    }

    // external
}

impl Parser<Token> {
    fn logic_block(&mut self) -> Result<(), DukaSpannedError> {
        many! {
            loop:
            if self.lookahead_token(TokenKind::RBrace, 0)? {
                break
            }
            self.logic_clause()?;
        }
        Ok(())
    }
    fn logic_clause(&mut self) -> Result<(), DukaSpannedError> {
        let ident = self.must_ident()?;
        oneof!(
            err match ident.0.as_str();
                self(got -> DukaParserError::UnexpectedToken { got: got.into(), expected: "fact, rule".into()})
            =>
            "fact" => {
                let fact = self.logic_fact()?;
                self.logic.facts.push(fact);
            }
            "rule" => {
                let rule = self.logic_rule()?;
                self.logic.rules.push(rule);
            }
        );
        Ok(())
    }

    fn logic_fact(&mut self) -> Result<Fact, DukaSpannedError> {
        let name = self.must_ident()?.0;
        let terms = between!(self:
            must opt(self.logic_terms())[vec![]]
            in LParen, RParen
        );
        Ok(Fact(name, terms))
    }

    fn logic_term(&mut self) -> TryDo<Term, DukaSpannedError> {
        Ok(Some(oneof!(
            try match self.peek_token(0)?.0 =>
            TokenKind::Ident(_) => {
                let i = self.must_ident()?.0;
                oneof!(if:
                    case self.then(TokenKind::LParen)? => {
                        let terms = self.logic_terms()?;
                        let res = Term::Compound(i, terms);
                        self.must_token(TokenKind::RParen)?;
                        res
                    },
                    case i == "_" => {
                        Term::Anonymous
                    },
                    case i.chars()
                        .nth(0)
                        .is_some_and(|c| c.is_uppercase() || c == '_') => {
                        Term::Var(i)
                    }
                    else: Term::Atom(i)
                )
            }
            TokenKind::String(_) => {
                if let (TokenKind::String(vec), span) = self.next_token()? {
                    Term::Atom(
                        String::from_utf8(vec.to_vec())
                            .map_err(|_| DukaSpannedError::new(
                                 DukaLexerError::InvalidUtf8.into(),
                                span,
                                 self.source_info.clone()
                            ))?
                    )
                } else {
                    unreachable!()
                }
            }
            TokenKind::Int(i) => {
                self.next_token()?;
                Term::Number(i)
            }
        )))
    }

    fn logic_terms(&mut self) -> Result<Vec<Term>, DukaSpannedError> {
        Ok(list!(self:
            by Comma separate (self.logic_term())
            empty[None]
        )
        .unwrap_or_default())
    }

    fn logic_rule(&mut self) -> Result<Rule, DukaSpannedError> {
        let name = self.must_ident()?.0;

        let terms = between!(self:
            must opt(self.logic_terms())[vec![]]
            in LParen, RParen
        );

        self.must_token(TokenKind::Assign)?;

        let goal = self.logic_goal(0)?;

        Ok(Rule(name, terms, goal))
    }

    // parent(A, B) :- father(A, B), mother(A, B).
    /// TODO: More goals
    fn logic_goal(&mut self, limit: u8) -> Result<Goal, DukaSpannedError> {
        let mut goals = vec![self.logic_goal_atom()?];
        let mut current_op = LogicOp::And;

        fn assemble(mut goals: Vec<Goal>, op: LogicOp) -> Goal {
            if goals.len() == 1 {
                goals.pop().unwrap()
            } else {
                match op {
                    LogicOp::And => Goal::And(goals),
                    LogicOp::Or => Goal::Or(goals),
                }
            }
        }

        Ok(many! {
            loop:
            let (tk, _) = self.peek_token(0)?;

            if !tk.is_logic_binop() {
                break assemble(goals, current_op)
            }

            let (op, (l, r)) = get_logicop_info(tk).ok_or(
                DukaSpannedError::new( DukaParserError::UnknownOperator(tk.name().into()).into(),  self.current_span,  self.source_info.clone())
            )?;
            if l <= limit {
                break assemble(goals, current_op)
            }

            self.next_token()?;
            let right = self.logic_goal(r)?;

            if current_op != op {
                goals = vec![assemble(goals, current_op), right];
                current_op = op;
            }
            else {
                goals.push(right);
            }

        })
    }

    fn logic_goal_atom(&mut self) -> Result<Goal, DukaSpannedError> {
        Ok(oneof!(try match self.peek_token(0)?.0 => {
            TokenKind::Bang => {
                self.next_token()?;
                Goal::Cut
            }
            TokenKind::Not => {
                self.next_token()?;
                let inner = self.logic_goal(u8::MAX)?;
                Goal::Not(Box::new(inner))
            }
            TokenKind::LParen => {
                self.next_token()?;
                let goal = self.logic_goal(0)?;
                self.must_token(TokenKind::RParen)?;
                goal
            }
            TokenKind::If => {
                self.next_token()?;
                let cond = self.logic_goal(0)?;
                self.must_token(TokenKind::Then)?;
                let then_goal = self.logic_goal(0)?;
                let else_goal = opt![
                    self then Else: {
                        Some(self.logic_goal(0)?)
                    }
                    else: None
                ];
                Goal::If(Box::new(cond), Box::new(then_goal), else_goal.map(Box::new))
            }
            TokenKind::Ident(_) => {
                let ident = self.must_ident()?;
                oneof! {
                    if self.then(TokenKind::LParen)? {
                        // Meta predicate call like is_list(X)
                        let args = self.logic_terms()?;
                        self.must_token(TokenKind::RParen)?;
                        Goal::Meta(ident.0, args)
                    } else if self.then(TokenKind::Assign)? {
                        // Unify: X = Y
                        let right = must!(self.logic_term())?;
                        Goal::Unify(Term::Atom(ident.0), right)
                    } else {
                        // Regular term
                        Goal::Term(Term::Atom(ident.0))
                    }
                }
            }
        }
        else:
            let term = must!(self.logic_term())?;
            // Check for comparison after getting the term
            if let Some(op) = self.expect(TokenKind::is_compare)? {
                let (binop, _) = get_binop_info(&op.0)
                    .filter(|o| o.0.is_compare())
                    .ok_or(
                        DukaSpannedError::new( DukaParserError::UnknownOperator(op.0.name().into()).into(),  self.current_span,  self.source_info.clone())
                )?;


                let right = must!(self.logic_term())?;
                Goal::Compare(term, right, binop.name().into())
            } else {
                Goal::Term(term)
            }
        ))
    }
    fn logic_binding(&mut self) -> TryDo<Spanned<String>, DukaSpannedError> {
        Ok(opt![
            self then At: {
                Some(self.must_ident()?)
            }
            else: None
        ])
    }
    fn logic_query(&mut self) -> Result<SysCall, DukaSpannedError> {
        let count = opt![
            self then For: {
                self.must_token(TokenKind::LBrace)?;
                let res = oneof! {
                    if let Some(bind) = self.logic_binding()? {
                        QueryCount::Binding(bind.0)
                    }
                    else if self.then_keyword(
                        "all"
                    )? {
                       QueryCount::All
                    } else {
                        let (TokenKind::Int(n), _) = self.must(|p| matches!(p, TokenKind::Int(..)), ctype::INT)? else { unreachable!() };
                        QueryCount::Exact(n as usize)
                    }
                };
                self.must_token(TokenKind::RBrace)?;
                res
            }
            else: QueryCount::Exact(1)
        ];
        let query = Query(self.logic_goal(0)?);
        let idx = self.logic.queries.push(query);
        Ok(SysCall::Query(idx, count))
    }
}

impl<T> Parser<T> {
    #[inline(always)]
    fn err(&self, kind: DukaParserError) -> DukaSpannedError {
        DukaSpannedError::new(kind.into(), self.current_span, self.source_info.clone())
    }

    #[inline(always)]
    pub fn span_end<V>(&self, val: V, start: Span) -> Spanned<V> {
        (val, start + self.current_span)
    }
}

impl Parser<Token> {
    #[inline(always)]
    fn check_end(&mut self) -> Result<bool, DukaSpannedError> {
        self.peek_token(0).map(|t| t.0.is_terminator())
    }

    #[inline(always)]
    fn stmt_end(&self, val: NodeKind, start: Span) -> Stmt {
        Node(val, start + self.current_span)
    }
    #[inline(always)]
    fn expr_end(&self, val: NodeKind, start: Span) -> Expr {
        Node(val, start + self.current_span)
    }
    #[inline(always)]
    fn span_start_doc(&mut self) -> Result<RefToken<'_>, DukaSpannedError> {
        let (tk, sp) = self.peek_token_doc(0)?;
        Ok((tk, *sp))
    }
    #[inline(always)]
    fn span_start(&mut self) -> Result<RefToken<'_>, DukaSpannedError> {
        let (tk, sp) = self.peek_token(0)?;
        Ok((tk, *sp))
    }

    fn must_keyword(&mut self, kw: &str) -> Result<(), DukaSpannedError> {
        let (tk, sp) = self.next_token()?;
        let TokenKind::Ident(id) = tk else {
            return Err(if tk.is_terminator() {
                DukaSpannedError::new(
                    DukaParserError::UnexpectedEnd(kw.into()).into(),
                    sp,
                    self.source_info.clone(),
                )
            } else {
                self.expected(kw)
            });
        };
        (id == kw).then_some(()).ok_or_else(|| self.expected(kw))
    }
    fn then_keyword(&mut self, kw: &str) -> Result<bool, DukaSpannedError> {
        let TokenKind::Ident(ref id) = self.peek_token(0)?.0 else {
            return Ok(false);
        };
        if id == kw {
            self.next_token()?;
            Ok(true)
        } else {
            Ok(false)
        }
    }

    #[inline(always)]
    fn then(&mut self, token: TokenKind) -> Result<bool, DukaSpannedError> {
        Ok(self.expect_token(token)?.is_some())
    }

    #[inline(always)]
    fn lookahead_token(&mut self, token: TokenKind, pos: usize) -> Result<bool, DukaSpannedError> {
        Ok(matches!(self.peek_token(pos)?, (tk, _) if *tk == token))
    }

    #[inline(always)]
    fn expect_ident(&mut self) -> TryDo<Spanned<String>, DukaSpannedError> {
        self.expect(Self::is_name)
            .map(|t| t.map(|(tk, span)| (tk.stringify().into_owned(), span)))
    }

    #[inline(always)]
    fn expect_token(&mut self, token: TokenKind) -> TryDo<Token, DukaSpannedError> {
        self.expect(|tk| *tk == token)
    }

    #[inline]
    fn no_more(&mut self) -> Result<(), DukaSpannedError> {
        (!self.check_end()?).then_error(|| {
            DukaSpannedError::new(
                DukaParserError::ShouldBeEnd.into(),
                self.next_token().unwrap().1,
                self.source_info.clone(),
            )
        })?;
        Ok(())
    }
    #[inline]
    fn expected(&mut self, expected: &str) -> DukaSpannedError {
        let cur = self.current_span;
        let (error_at, span) = self.peek_token(0).unwrap();
        DukaSpannedError::new(
            if !error_at.is_terminator() {
                DukaParserError::UnexpectedToken {
                    got: error_at.stringify().to_string().into_boxed_str(),
                    expected: expected.into(),
                }
            } else {
                DukaParserError::UnexpectedEnd(expected.into())
            }
            .into(),
            // same, im sure this won't be a panic when I call it
            if error_at.is_terminator() { cur } else { *span },
            self.source_info.clone(),
        )
    }

    #[inline]
    fn expect<T: FnOnce(&TokenKind) -> bool>(
        &mut self,
        predicate: T,
    ) -> TryDo<Token, DukaSpannedError> {
        Ok(match self.peek_token(0)? {
            (tk, _) if predicate(tk) => Some(self.next_token()?),
            _ => None,
        })
    }

    /// Whether this token is a name: an identifier, or a contextual keyword.
    #[inline]
    fn is_name(tk: &TokenKind) -> bool {
        matches!(tk, TokenKind::Ident(..)) || (tk.is_keyword() && tk.is_contextual())
    }

    /// Reads an identifier, and with it a contextual keyword.
    #[inline(always)]
    fn must_ident(&mut self) -> Result<Spanned<String>, DukaSpannedError> {
        if Self::is_name(&self.peek_token(0)?.0) {
            let (tk, span) = self.next_token()?;
            return Ok((tk.stringify().into_owned(), span));
        }
        let (tk, span) = self.peek_token(0)?;
        let s = *span;
        Err(if tk.is_terminator() {
            DukaSpannedError::new(
                DukaParserError::UnexpectedEnd(clex::ID.into()).into(),
                s,
                self.source_info.clone(),
            )
        } else {
            self.expected(clex::ID)
        })
    }

    fn must_attr_name(&mut self) -> Result<Spanned<String>, DukaSpannedError> {
        self.must_ident()
    }

    #[inline(always)]
    fn must_token(&mut self, token: TokenKind) -> Result<Token, DukaSpannedError> {
        self.must(|t| *t == token, token.name())
    }
    #[inline]
    fn must<T: FnOnce(&TokenKind) -> bool>(
        &mut self,
        predicate: T,
        msg: &str,
    ) -> Result<Token, DukaSpannedError> {
        self.expect(predicate)?.ok_or(self.expected(msg))
    }

    #[inline]
    fn peek_token_doc(&mut self, n: usize) -> Result<&Token, DukaSpannedError> {
        let mut index = 0;
        let mut seen = 0;
        while seen < n {
            match self.tokens.peek_nth(index) {
                None => break,
                Some(token) if matches!(token.0, TokenKind::Comment(..)) => {}
                Some(_) => seen += 1,
            }
            index += 1;
        }
        while self
            .tokens
            .peek_nth(index)
            .is_some_and(|token| matches!(token.0, TokenKind::Comment(..)))
        {
            index += 1;
        }
        Ok(self.tokens.peek_nth(index).unwrap_or(&EMPTY_TOKEN))
    }

    /// The `n`th token that is not a comment.
    ///
    /// Counted inside the look-ahead rather than reached by consuming: a `next` taken
    /// while a comment sat in the window takes the *current* token instead, and the
    /// parse then fails somewhere later than the mistake.
    #[inline]
    fn peek_token(&mut self, n: usize) -> Result<&Token, DukaSpannedError> {
        // counted over the buffer rather than reached by consuming: a `next`
        // taken while a comment sat in the window would take the *current*
        // token instead of the comment, shifting everything after it by one --
        // and the parse would then fail somewhere later than the mistake.
        let mut index = 0;
        let mut seen = 0;
        while seen < n {
            match self.tokens.peek_nth(index) {
                None => break,
                Some(token) if token.0.is_comment() => {}
                Some(_) => seen += 1,
            }
            index += 1;
        }
        while self
            .tokens
            .peek_nth(index)
            .is_some_and(|token| token.0.is_comment())
        {
            index += 1;
        }
        Ok(self.tokens.peek_nth(index).unwrap_or(&EMPTY_TOKEN))
    }

    #[inline]
    fn next_token_doc(&mut self) -> Result<Token, DukaSpannedError> {
        loop {
            let token = self
                .tokens
                .next()
                .inspect(|t| {
                    self.token_index += 1;
                    self.current_span = t.1;
                })
                .unwrap_or((TokenKind::EOF, self.current_span));

            if !matches!(token.0, TokenKind::Comment(..)) {
                if self.saving_mode {
                    self.saved.push(token.clone());
                }

                break Ok(token);
            }
        }
    }
    #[inline]
    fn next_token(&mut self) -> Result<Token, DukaSpannedError> {
        loop {
            let token = self
                .tokens
                .next()
                .inspect(|t| {
                    self.token_index += 1;
                    self.current_span = t.1;
                })
                .unwrap_or((TokenKind::EOF, self.current_span));

            if !token.0.is_comment() {
                if self.saving_mode {
                    self.saved.push(token.clone());
                }

                break Ok(token);
            }
        }
    }
}

impl DukaParser<Token> for Parser<Token> {
    type ChunkType = DukaChunk;

    fn parse(
        stream: TokenStream<Token>,
        config: DukaParserConfig,
    ) -> Result<Self::ChunkType, DukaSpannedError> {
        Self::new(stream, config).parse_into_chunk()
    }
}

impl Parser<Token> {
    /// Reads a chunk out of a parser that is already set up, so a caller that
    /// had to register handlers first can still finish the job.
    pub fn parse_into_chunk(mut self) -> Result<DukaChunk, DukaSpannedError> {
        let start_span = self.current_span;
        let chunk = self.parse_chunk()?;
        let span = start_span + self.current_span;
        Ok(DukaChunk {
            block: chunk,
            span,
            attrs: std::mem::take(&mut self.chunk_attrs),
            logic: Box::new(self.logic),
            source_info: self.source_info,
        })
    }
}

const MAX_PARSE_ERRORS: usize = 50;

impl Parser<Token> {
    pub fn parse_lenient(
        stream: TokenStream<Token>,
        config: DukaParserConfig,
    ) -> (DukaChunk, Vec<DukaSpannedError>) {
        let mut parser = Self::new(stream, config);
        let start_span = parser.current_span;
        let mut errors = vec![];
        if let Err(e) = parser.chunk_doc_run() {
            errors.push(e);
        }
        let block = parser.block_inner_recovery(
            &[TokenKind::terminator()],
            &[],
            &mut errors,
            MAX_PARSE_ERRORS,
            None,
            None,
        );
        match block {
            Some(block) => {
                let chunk = DukaChunk {
                    block,
                    attrs: std::mem::take(&mut parser.chunk_attrs),
                    span: start_span + parser.current_span,
                    logic: Box::new(parser.logic),
                    source_info: parser.source_info.clone(),
                };
                (chunk, errors)
            }
            None => {
                let chunk = DukaChunk {
                    block: Block::empty(),
                    attrs: std::mem::take(&mut parser.chunk_attrs),
                    span: start_span,
                    logic: Box::new(parser.logic),
                    source_info: parser.source_info.clone(),
                };
                (chunk, errors)
            }
        }
    }

    pub fn parse_lenient_incremental(
        stream: TokenStream<Token>,
        config: DukaParserConfig,
        previous: Option<IncrementalParseCache>,
        edit_at_char: Option<u32>,
    ) -> (DukaChunk, Vec<DukaSpannedError>, IncrementalParseCache) {
        let config_snapshot = config.clone();
        let source = String::from_utf8_lossy(&stream.source_info.source).into_owned();
        let tree_events = tree_events_from_tokens(&stream.tokens, &source);
        let old_tree = previous.as_ref().and_then(|cache| cache.tree.clone());
        let start_index = previous
            .as_ref()
            .filter(|cache| {
                cache.safe
                    && cache.checkpoints.len() == cache.nodes.len() + 1
                    && cache.config == config
                    // A cache recorded while the text had errors may hold a
                    // broken tree and checkpoints. Resuming from it carries the
                    // old mistakes into later edits (ghost diagnostics). Only
                    // a clean parse is a safe base to resume from; an errored
                    // one re-parses from scratch and heals itself.
                    && cache.errors.is_empty()
                    // a checkpoint past the head counts tokens the edit may have shifted
                    && edit_at_char
                        .is_none_or(|at| at > cache.chunk_head_end.map_or(0, |s| s.end.at_char))
            })
            .map(|cache| {
                edit_at_char.map_or(cache.nodes.len(), |at_char| {
                    cache
                        .nodes
                        .iter()
                        .position(|node| {
                            node.1.start.at_char <= at_char && at_char <= node.1.end.at_char
                        })
                        .or_else(|| {
                            cache
                                .nodes
                                .iter()
                                .position(|node| node.1.start.at_char >= at_char)
                        })
                        .unwrap_or_else(|| cache.nodes.len().saturating_sub(1))
                })
            });
        let mut checkpoints = start_index
            .and_then(|index| {
                previous
                    .as_ref()
                    .map(|cache| cache.checkpoints[..index].to_vec())
            })
            .unwrap_or_default();
        let mut errors: Vec<DukaSpannedError> = vec![];
        let mut error_indices: Vec<usize> = vec![];
        let mut prefix = vec![];
        let (mut parser, resumed, collect_head) =
            if let (Some(index), Some(previous)) = (start_index, previous) {
                let checkpoint = previous.checkpoints[index].clone();
                for (error, at) in previous
                    .errors
                    .iter()
                    .zip(previous.error_indices.iter())
                    .filter(|(_, at)| **at < index)
                {
                    let from = error.span.start.at_char as usize;
                    let to = error.span.end.at_char as usize;
                    let old_text = String::from_utf8_lossy(&error.source_info.source);
                    // An error at or after the edit belongs to a statement that
                    // is re-parsed from the checkpoint. Its span offsets shift
                    // with the edit, so a text-only comparison can hold by
                    // coincidence and leak the old error into the new run.
                    let still_valid = from <= to
                        && to <= source.len()
                        && to <= old_text.len()
                        && source.is_char_boundary(from)
                        && source.is_char_boundary(to)
                        && source.get(from..to) == old_text.get(from..to);
                    if still_valid {
                        errors.push(error.clone());
                        error_indices.push(*at);
                    }
                }
                let tokens = stream.from_index(checkpoint.token_index);
                let mut parser = Self::from_tokens(tokens, config);
                parser.token_index = checkpoint.token_index;
                parser.current_span = checkpoint.current_span;
                // an edit after the head leaves it as it was, so its tokens are
                // already behind the checkpoint and its words come from the cache
                let collect = previous.chunk_head_end.is_none() && checkpoint.token_index == 0;
                parser.chunk_head_end = previous.chunk_head_end;
                parser.chunk_attrs = previous.chunk_attrs.clone();
                let (facts, rules, queries) = checkpoint.logic_lengths;
                parser.logic = LogicDatabase {
                    facts: previous.logic.facts[..facts].to_vec(),
                    rules: previous.logic.rules[..rules].to_vec(),
                    queries: previous.logic.queries.to_slice()[..queries].to_vec().into(),
                };
                parser.typing_context = checkpoint.typing_context;
                parser.suppress_type_logic = checkpoint.suppress_type_logic;
                parser.in_type_args = checkpoint.in_type_args;
                parser.kinding_context = checkpoint.kind_position;
                prefix.extend(previous.nodes.into_iter().take(index));
                (parser, true, collect)
            } else {
                (Self::new(stream, config), false, true)
            };
        let start_span = parser.current_span;
        if collect_head && let Err(e) = parser.chunk_doc_run() {
            error_indices.push(0);
            errors.push(e);
        }
        let block = parser.block_inner_recovery(
            &[TokenKind::terminator()],
            &[],
            &mut errors,
            MAX_PARSE_ERRORS,
            Some(&mut checkpoints),
            Some(&mut error_indices),
        );
        let (block, span) = if let Some(block) = block {
            prefix.extend(block.0);
            (
                Block(prefix.clone().into()),
                if resumed {
                    Span::EMPTY + parser.current_span
                } else {
                    start_span + parser.current_span
                },
            )
        } else {
            prefix.clear();
            (
                Block::empty(),
                if resumed { Span::EMPTY } else { start_span },
            )
        };
        let mut session = duka_syntax::SyntaxSession::new();
        if let Some(old) = old_tree {
            session.set_tree(old);
        }
        let tree = session.reparse(&source, &tree_events);
        let chunk = DukaChunk {
            block,
            span,
            attrs: std::mem::take(&mut parser.chunk_attrs),
            logic: Box::new(parser.logic),
            source_info: parser.source_info.clone(),
        };
        let cache = IncrementalParseCache {
            nodes: prefix,
            errors: errors.clone(),
            error_indices,
            safe: checkpoints.len() == chunk.block.0.len() + 1,
            checkpoints,
            logic: (*chunk.logic).clone(),
            config: config_snapshot,
            chunk_attrs: chunk.attrs.clone(),
            chunk_head_end: parser.chunk_head_end,
            tree: Some(tree),
        };
        (chunk, errors, cache)
    }
}

/// WRAPPER FOR PARSER API
struct ParserWrapper<'a> {
    inner: &'a mut Parser<Token>,
}

impl<'a> ParserAPI for ParserWrapper<'a> {
    fn must_keyword(&mut self, kw: &str) -> Result<(), DukaSpannedError> {
        self.inner.must_keyword(kw)
    }

    fn then_keyword(&mut self, kw: &str) -> Result<bool, DukaSpannedError> {
        self.inner.then_keyword(kw)
    }

    fn then(&mut self, token: TokenKind) -> Result<bool, DukaSpannedError> {
        self.inner.then(token)
    }

    fn lookahead_token(&mut self, token: TokenKind, pos: usize) -> Result<bool, DukaSpannedError> {
        self.inner.lookahead_token(token, pos)
    }

    fn expect_ident(&mut self) -> TryDo<Spanned<String>, DukaSpannedError> {
        self.inner.expect_ident()
    }

    fn expect_token(&mut self, token: TokenKind) -> TryDo<Token, DukaSpannedError> {
        self.inner.expect_token(token)
    }

    fn expected(&mut self, expected: &str) -> DukaSpannedError {
        self.inner.expected(expected)
    }

    fn must_ident(&mut self) -> Result<Spanned<String>, DukaSpannedError> {
        self.inner.must_ident()
    }

    fn must_token(&mut self, token: TokenKind) -> Result<Token, DukaSpannedError> {
        self.inner.must_token(token)
    }

    fn peek_token(&mut self, n: usize) -> Result<&Token, DukaSpannedError> {
        self.inner.peek_token(n)
    }

    fn next_token(&mut self) -> Result<Token, DukaSpannedError> {
        self.inner.next_token()
    }
}
