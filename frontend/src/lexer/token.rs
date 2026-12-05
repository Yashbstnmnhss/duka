use std::borrow::Cow;

use duka_macros::Info;
use duka_shared::{
    errors::Span,
    types::{Pipeline, Spanned},
    value::{DukaFloat, DukaInt},
};
use serde::{Deserialize, Serialize};

pub type Token = Spanned<TokenKind>;
pub static EMPTY_TOKEN: Token = (TokenKind::terminator(), Span::EMPTY);

#[derive(Debug, PartialEq, Clone, Info, Default, Serialize, Deserialize)]
#[idcard(u16)]
pub enum TokenKind {
    #[name("!")]
    Bang,
    #[name("?")]
    Question,
    #[name("??")]
    #[tag(binop)]
    NilOr,

    //SUGAR
    #[tag(keyword)]
    #[tag(sync)]
    Export,
    #[tag(keyword)]
    #[tag(sync)]
    Match,
    #[tag(keyword)]
    #[tag(sync)]
    #[tag(define)]
    Object,
    #[tag(keyword)]
    #[tag(sync)]
    #[tag(define)]
    Enum,
    #[tag(keyword)]
    Extends,
    //RAGUS
    //TYPE
    #[tag(keyword)]
    #[tag(contextual)]
    #[tag(sync)]
    Type,
    #[tag(keyword)]
    #[tag(contextual)]
    Where,
    #[tag(keyword)]
    #[tag(contextual)]
    Ensure,
    #[tag(keyword)]
    #[tag(contextual)]
    Concept,
    //EPYT
    #[tag(keyword)]
    #[tag(sync)]
    Global,
    #[tag(keyword)]
    #[tag(sync)]
    Local,
    #[tag(keyword)]
    #[tag(sync)]
    #[tag(define)]
    Function,
    #[tag(keyword)]
    Fn,
    #[tag(keyword)]
    #[tag(sync)]
    Return,
    #[tag(keyword)]
    End,
    #[tag(keyword)]
    #[tag(sync)]
    If,
    #[tag(keyword)]
    Else,
    #[tag(keyword)]
    Elseif,
    #[tag(keyword)]
    #[tag(sync)]
    Goto,
    #[tag(keyword)]
    #[tag(sync)]
    For,
    #[tag(keyword)]
    #[tag(sync)]
    While,
    #[tag(keyword)]
    #[tag(sync)]
    Break,
    #[tag(keyword)]
    #[tag(sync)]
    Continue,
    #[tag(keyword)]
    In,
    #[tag(keyword)]
    Then,
    #[tag(keyword)]
    #[tag(sync)]
    Do,

    #[name("=")]
    Assign,
    #[name("==")]
    #[tag(binop)]
    #[tag(compare)]
    Equal,
    #[name("!=")]
    #[tag(binop)]
    #[tag(compare)]
    NotEqual,
    #[name(">")]
    #[tag(binop)]
    #[tag(compare)]
    Greater,
    #[name("<")]
    #[tag(binop)]
    #[tag(compare)]
    Less,
    #[name(">=")]
    #[tag(binop)]
    #[tag(compare)]
    GreaterEqual,
    #[name("<=")]
    #[tag(binop)]
    #[tag(compare)]
    LessEqual,

    #[name("&")]
    #[tag(binop)]
    #[tag(typeop)]
    BitAnd,
    #[name("|")]
    #[tag(binop)]
    #[tag(typeop)]
    BitOr,
    #[name("~")]
    #[tag(binop)]
    #[tag(unop)]
    BitTilde,
    #[name("<<")]
    #[tag(binop)]
    ShiftL,
    #[name(">>")]
    #[tag(binop)]
    ShiftR,

    #[tag(binop)]
    #[tag(keyword)]
    #[tag(patop)]
    And,
    #[tag(binop)]
    #[tag(keyword)]
    #[tag(patop)]
    Or,
    #[tag(unop)]
    #[tag(keyword)]
    Not,
    #[tag(binop)]
    #[tag(keyword)]
    #[tag(patop)]
    Xor,

    #[name("+")]
    #[tag(binop)]
    Plus,
    #[name("-")]
    #[tag(unop)]
    #[tag(binop)]
    Minus,
    #[name("*")]
    #[tag(binop)]
    Multiply,
    #[name("/")]
    #[tag(binop)]
    Divide,
    #[name("//")]
    #[tag(binop)]
    IDivide,
    #[name("%")]
    #[tag(binop)]
    Mod,
    #[name("^")]
    #[tag(binop)]
    Pow,
    /// ..
    #[name("..")]
    #[tag(binop)]
    Concat,
    #[name("..=")]
    RangeInclusive,
    #[name("|>")]
    #[tag(binop)]
    Pipeline(Pipeline),
    #[name("<|")]
    #[tag(binop)]
    PipelineL,
    /// ->
    #[name("->")]
    Arrow,
    /// .
    #[name(".")]
    Dot,
    /// ...
    #[name("...")]
    Dots,
    #[name("#")]
    #[tag(unop)]
    Length,

    /// [
    #[name("[")]
    #[tag(left)]
    LBracket,
    /// [
    #[name("]")]
    #[tag(right)]
    RBracket,
    #[name("{")]
    #[tag(left)]
    /// {
    LBrace,
    #[name("}")]
    #[tag(right)]
    /// }
    RBrace,
    #[name("(")]
    #[tag(left)]
    #[tag(sync)]
    /// (
    LParen,
    #[name(")")]
    #[tag(right)]
    /// )
    RParen,

    #[name("[:")]
    #[tag(_macro)]
    #[tag(left)]
    LSplicer,
    #[name(":]")]
    #[tag(_macro)]
    #[tag(right)]
    RSplicer,
    #[name("^#")]
    #[tag(_macro)]
    Reflex,
    #[name("$")]
    #[tag(_macro)]
    Dollar,
    #[name("@")]
    #[tag(sync)]
    #[tag(attr)]
    At,

    #[name("::")]
    #[tag(sync)]
    DoubleColon,
    #[name(";")]
    #[tag(logic_binop)]
    #[tag(sync)]
    SemiColon,
    #[name(":")]
    Colon,
    #[name(",")]
    #[tag(logic_binop)]
    Comma,

    #[name("<identifier>")]
    Ident(String),
    #[name("<comment>")]
    #[tag(comment)]
    Comment(String),
    #[name("<doc-commment>")]
    #[tag(attr)]
    #[tag(comment)]
    DocComment(String),
    #[tag(keyword)]
    #[tag(lit)]
    True,
    #[tag(keyword)]
    #[tag(lit)]
    False,
    #[name("<string>")]
    String(Box<[u8]>),
    #[name("<integer>")]
    Int(DukaInt),
    #[name("<float>")]
    Float(DukaFloat),
    #[tag(keyword)]
    #[tag(lit)]
    Nil,

    /// ## Special mark
    #[name("<EOF>")]
    #[tag(terminator)]
    #[default]
    EOF,
    // #[name("<Incomplete>")]
    // Incomplete,
}

impl TokenKind {
    #[inline]
    pub const fn terminator() -> Self {
        Self::EOF
    }
    // #[inline]
    // pub const fn incomplete() -> Self {
    //     Self::Incomplete
    // }

    #[inline]
    pub fn stringify(&self) -> Cow<'_, str> {
        match self {
            Self::Ident(id) => Cow::Owned(id.clone()),
            Self::Int(i) => Cow::Owned(i.to_string()),
            Self::Float(i) => Cow::Owned(i.to_string()),
            Self::String(str) => String::from_utf8_lossy(str),
            _ => Cow::Borrowed(self.name()),
        }
    }
}
