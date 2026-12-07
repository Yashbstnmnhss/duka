use duka_macros::Info;

use crate::types::BinOp;

macro_rules! const_str {
    ($n: ident = $c: literal) => {
        pub const $n: &'static str = $c;
    };
    (sugar $n: ident = $c: literal) => {
        pub const $n: &'static str = concat!("$\u{1}_s_", $c);
    };
    (prefix $n: ident = $c: literal) => {
        pub const $n: &'static str = concat!("$\u{1}__duka_", $c);
    };
    (type sugar $n: ident = $c: literal) => {
        pub const $n: &'static str = concat!("$\u{1}_ts_", $c);
    };
    (priv builtin $n: ident = $c: literal) => {
        pub const $n: &'static str = concat!("$\u{1}_b_", $c);
    };
    ([$name:ident; $count: literal] $($n: ident = $c: literal),*) => {
        $(const_str!($n = $c);)*
        pub const $name: [&'static str; $count] = [$($n),*];
    };
    ([$name:ident; $count: literal] $($n: expr),*) => {
        pub const $name: [&'static str; $count] = [$($n),*];
    };
}

const_str!(SOURCE_SUFFIX = "duka");
const_str!(COMPILED_SUFFIX = "dukac");

pub mod cvm {
    const_str!(STACK = "stack");
    const_str!(CONST = "constants");
    const_str!(UPVAL = "up_values");
}

pub mod cfn {
    const_str!(
        [FILE_TYPE; 2]
        FTFILE = "file",
        FTCLOSED_FILE = "closed file"
    );
    const_str!(
        [COSTATUS; 5]
        CODEAD = "dead",
        COREADY = "ready",
        COSUS = "suspended",
        CORUN = "running",
        COUK = "unknown"
    );
}

pub mod catt {
    const_str!(DEPRECATED = "deprecated");
    const_str!(DOC = "doc");
    const_str!(EFFECTS = "effects");
    const_str!(CLOSE = "close");
    const_str!(CONST = "const");
    const_str!(READONLY = "readonly");
    const_str!(MUST_USE = "must_use");
    const_str!(INLINE = "inline");
    const_str!(DATA = "data");
    const_str!(FLAGS = "flags");
    const_str!(DECLARE = "declare");
    const_str!(CONCEPT = "concept");
    const_str!(KEYWORDISH = "keywordish");
    const_str!(RETURNS = "returns");
    const_str!(RETURNS_RESULT = "result");
    const_str!(RETURNS_EXIT = "exit");
}

pub mod cpar {
    const_str!(EXPR = "<expr>");
    const_str!(VAR = "<var>");
    const_str!(CALL = "<call>");
    const_str!(INT = "<integer>");

    const_str!(TYPE_PATH_DEL = "::");
    // Used in destructuring & patterns, a special identifier
    const_str!(DISCARD = "_");
    // This label won't be captured by `break` statement
    const_str!(NOLAB = "false");

    // Preserved identifiers
    const_str!(
        [PRESERVED; 10]
        REQUIRE = "require",
        TYPEOF = "typeof",
        AS = "as",
        ASCONST = "as_const",
        BANG = "bang",
        ASSERT = "assert",
        IS = "is",
        REIFY = "reify",
        REFLECT = "reflect",
        REIFIED = "reified"
        // SELF = "self",
        // SUPER = "super"
    );

    const_str!(
        [TYPE_PRESERVED; 2]
        super::ctype::REQUIRE,
        "Self"
    );

    const_str!(PAT_QUAT_ALL = "forall");
    const_str!(PAT_QUAT_ALL_SYMBOL = "∀");
    const_str!(PAT_QUAT_ANY = "exists");
    const_str!(PAT_QUAT_ANY_SYMBOL = "∃");

    const_str!(PAT_LEN_ID = "len");
    const_str!(
        [TYPE_PATS; 18]
        PAT_REGEX = "regex",
        PAT_HAS = "has",
        PAT_MEMBER = "member",
        PAT_FIELD = "field",
        PAT_STARTS = "starts",
        PAT_ENDS = "ends",
        PAT_LEN_LE = "len_le",
        PAT_LEN_GE = "len_ge",
        PAT_LEN_GT = "len_gt",
        PAT_LEN_LT = "len_lt",
        PAT_LEN_EQ = "len_eq",
        PAT_GT = "gt",
        PAT_GE = "ge",
        PAT_LT = "lt",
        PAT_LE = "le",
        PAT_EQ = "eq",
        PAT_NE = "ne",
        PAT_RANGE = "range"
    );

    // What a value's metatable is
    const_str!(SET_METATABLE = "set_metatable");
    const_str!(GET_METATABLE = "get_metatable");
}

pub mod clex {
    const_str!(INCLUDE = "include");
    const_str!(LINE = "line");
    const_str!(PATH = "path");
    const_str!(NAMEOF = "nameof");
    const_str!(STRINGIFY = "stringify");
    const_str!(CONCAT = "concat");
    const_str!(COUNTER = "counter");
    const_str!(WHEN = "when");
    const_str!(NONEMPTY = "nonempty");
    const_str!(LENIS = "lenis");
    const_str!(ID = "<identifier>");
}

pub mod ckind {
    const_str!(TUPLE = "tuple");
    const_str!(RECORD = "record");
    const_str!(UNION = "union");
    const_str!(PATTERN = "pattern");
}

pub mod ctype {
    const_str!(type sugar REC_PARAM_PREFIX = "__rec_");
    const_str!(type sugar SELF_MARKER = "Self");

    const_str!(UNIT_UD = "Unit");
    const_str!(NOMINAL_UD = "Nominal");
    const_str!(PRED_UD = "Pred");

    const_str!(REQUIRE = "RequireType");

    const_str!(BANG_TRAIT = "Bang");

    const_str!(NUM = "number");
    const_str!(FLO = "float");
    const_str!(INT = "int");
    const_str!(STR = "string");
    const_str!(TAB = "table");
    const_str!(ARR = "array");
    const_str!(OBJ = "object");
    const_str!(ENUM = "enum");
    const_str!(USERDATA = "userdata");
    const_str!(LIST = "list");
    const_str!(FUN = "function");
    const_str!(BOO = "bool");
    const_str!(COR = "coroutine");

    const_str!(NIL = "nil");
    const_str!(ANY = "any");
    const_str!(UNK = "unknown");
    const_str!(NEV = "never");
    const_str!(CMP = "comparable");
    const_str!(ITER = "iterable");
    const_str!(PRO = "prototype");
    const_str!(CLO = "closure");
    const_str!(CONST = "const");
    const_str!(TYPEOF = "typeof");
}

pub mod csugar {
    const_str!(BANG_DO_BIND = "__bind");
    const_str!(BANG_DO_RETURN = "__return");
    const_str!(BANG_DO_ZERO = "__zero");
    const_str!(BANG_DO_WHILE = "__while");
    const_str!(BANG_DO_FORIN = "__forin");
    const_str!(BANG_DO_COMBINE = "__combine");

    const_str!(INIT_FUNC = "init");
    const_str!(NEW_FUNC = "new");

    const_str!(ENUM_TAG = "tag");
    const_str!(ENUM_VALUE = "value");

    // The receiver the generated `new` binds. It is `self` under a generated
    // name, because `self` itself is reserved and the scope pass reads this
    // tree after the desugarer has written into it.
    const_str!(sugar NEW_SELF = "self");

    const_str!(priv builtin TYPE_IS_TABLE = "タイテ");
    const_str!(priv builtin TYPE_IS_TABLE_ARRAY = "アリア");

    const_str!(sugar DESTRUCT_TABLE = "拆拆拆");
    const_str!(sugar LINQ_TABLE = "リスト");
    const_str!(sugar LINQ_INDEX = "イダス");
    const_str!(sugar OBJECT_TABLE = "オジェト");
    const_str!(sugar ENUM_TABLE = "イナム");
    const_str!(sugar MATCHEE = "お早う对");
    const_str!(sugar MATCHEE_CHECK = "お早う型");
    const_str!(sugar MATCH_PIPELINE = "返之反");
    const_str!(sugar EXPORT_TABLE = "导导导");
    const_str!(sugar GENERATED_DO = "生成的ど");

    const_str!(prefix IS_CHECK = "is");
    const_str!(prefix NIL_OR = "nil_or");
    const_str!(prefix PARAM = "param");
    const_str!(prefix DESTRUCT = "destruct");

    const_str!(
        [HIDDENS; 9]
        DESTRUCT_TABLE,
        LINQ_INDEX,
        LINQ_TABLE,
        OBJECT_TABLE,
        MATCHEE,
        MATCHEE_CHECK,
        MATCH_PIPELINE,
        EXPORT_TABLE,
        GENERATED_DO
    );

    // Identifiers of variables to be ignored in IR generation
    const_str!(
        [IGNOREDS; 1]
        super::csugar::MATCHEE_CHECK
    );
}

pub mod ccallish {
    const_str!(
        [TYPE_CALLISHES; 4]
        PROVIDE = "provide",
        ALL = "All",
        ANY = "Any",
        NOT = "Not"
    );
    const_str!(
        [CALLISHES; 3]
        SPAWN = "spawn",
        GO = "go",
        YIELD = "yield"
    );

    // Callee to be ignored in IR generation
    const_str!(
        [FAKES; 5]
        super::cpar::AS,
        super::cpar::ASCONST,
        super::cpar::BANG,
        super::cpar::IS,
        super::cpar::REFLECT
    );
}

pub mod cgen {
    pub const MAX_REGISTER_COUNT: usize = 256;
    pub const MAX_LOCAL_COUNT: usize = 200;

    pub const ENV_UPVAL_IDX: usize = 0;
    const_str!(MAIN = "main");
    const_str!(GLOBAL = "_ENV");
    const_str!(SELF = "self");
    const_str!(SUPER = "super");
    // the locals a `do`-expression parks its `break` values in
    const_str!(EXPR_BLOCK = "__blk");
}
pub const MAX_EXPANDING_DEPTH: u16 = 256;

/// ### Meta method name list for duka meta table
/// NOTICE: NAME OF THEM MUST BE SHORTER THAN <code>SHORT_STR_LEN</code>
///
#[derive(Debug, Info, PartialEq, Clone)]
#[idcard(u8)]
pub enum MetaMethod {
    #[name("__index")]
    Index,
    #[name("__newindex")]
    NewIndex,
    #[name("__gc")]
    Gc,
    #[name("__mode")]
    Mode,
    #[name("__len")]
    Len,
    #[name("__eq")]
    Eq,
    #[name("__add")]
    Add,
    #[name("__sub")]
    Sub,
    #[name("__mul")]
    Mul,
    #[name("__mod")]
    Mod,
    #[name("__pow")]
    Pow,
    #[name("__div")]
    Div,
    #[name("__idiv")]
    IDiv,
    #[name("__band")]
    BAnd,
    #[name("__bor")]
    BOr,
    #[name("__bxor")]
    BXor,
    #[name("__shl")]
    ShL,
    #[name("__shr")]
    ShR,
    #[name("__unm")]
    Unm,
    #[name("__bnot")]
    BNot,
    #[name("__lt")]
    LT,
    #[name("__le")]
    LE,
    #[name("__concat")]
    Concat,
    #[name("__call")]
    Call,
    #[name("__close")]
    Close,
    #[name("__tostring")]
    ToString,
}

impl MetaMethod {
    pub fn from_binop(op: &BinOp) -> Option<(Self, bool)> {
        Some(match op {
            BinOp::Add => (Self::Add, false),
            BinOp::Sub => (Self::Sub, false),
            BinOp::Multiply => (Self::Mul, false),
            BinOp::Divide => (Self::Div, false),
            BinOp::IDivide => (Self::IDiv, false),
            BinOp::Mod => (Self::Mod, false),
            BinOp::Pow => (Self::Pow, false),
            BinOp::Equal => (Self::Eq, false),
            BinOp::NotEqual => (Self::Eq, true),
            BinOp::Greater => (Self::LE, true),
            BinOp::Less => (Self::LT, false),
            BinOp::GreaterEqual => (Self::LT, true),
            BinOp::LessEqual => (Self::LE, false),
            BinOp::BitAnd => (Self::BAnd, false),
            BinOp::BitOr => (Self::BOr, false),
            BinOp::BitXor => (Self::BXor, false),
            BinOp::ShiftL => (Self::ShL, false),
            BinOp::ShiftR => (Self::ShR, false),
            BinOp::Concat => (Self::Concat, false),
            _ => return None,
        })
    }
}

impl TryFrom<u8> for MetaMethod {
    type Error = u8;
    fn try_from(value: u8) -> Result<Self, Self::Error> {
        Self::from_disc(value)
    }
}
impl From<MetaMethod> for u8 {
    fn from(value: MetaMethod) -> Self {
        value.disc()
    }
}
