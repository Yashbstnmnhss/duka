//! Commandline Tool for Duka
//!
//!
use crate::docgen::gen_doc_cmd;
use crate::pipeline::{
    AdapterNode, AnalyzerNode, BangExpanderNode, ChunkToBytes, CodegenNode, DukaSpannedDiagnoses,
    EvidenceSlot, FileNode, FileToChunk, FileToIR, FileToProto, FileToRaw, FileToTokens,
    GlobalsSlot, IRToBytes, IrNode, LexerNode, MacroLexerNode, OptimizerNode, ParserNode,
    ProtoToBytes, ResultsToBytes, RunNode, StringToBytes, TokensToBytes, TypeCheckerNode,
    WriterNode, to_spanned,
};
use clap::{ArgAction, Parser as ClapParser, Subcommand, ValueEnum};
use colored::Colorize;
use duka_lib::duka_frontend::analyzer::ScopeAnalysis;
use duka_lib::duka_frontend::analyzer::prelude::inject_type_prelude;
use duka_lib::duka_frontend::transpiler::DebugTranspiler;
use duka_lib::duka_frontend::{
    analyzer::{ScopeAnalyzer, TypeChecker},
    expander::BangExpanderRegistry,
    ir::IRGenerator,
    lexer::{Lexer, token::Token},
    parser::ast::{Block, DukaChunk, ExprOrStmt, Node, NodeKind, TypeDesc},
    prelude::*,
};
use duka_lib::duka_gc::Heap;
use duka_lib::duka_shared::types::{DukaTypeChecker, SourceName};
use duka_lib::duka_shared::{
    config::{DukaAnalyzerConfig, DukaIRConfig, DukaLexerConfig, DukaParserConfig, StrictConfig},
    constants::COMPILED_SUFFIX,
    errors::{DukaErrorKind, DukaErrorLevel, DukaParserError, DukaSpannedError},
    types::{
        DukaAdapter, DukaAnalyzer, DukaGenerator, DukaLexer, DukaParser, DukaResumable, TokenStream,
    },
};
use duka_lib::optimizer::{OptimizeData, TypeEvidence};
use duka_lib::{
    DukaVM,
    codegen::DefaultGenerator,
    errors::{DukaRuntimeError, DukaStackTrace},
    vm::VM,
};
use duka_pipeline::{Pipeline, Recipe, RecipeStep};
use miette::{Diagnostic, IntoDiagnostic, MietteHandlerOpts, Result, miette};
use rustyline::{
    ColorMode, Editor, Helper,
    completion::{Candidate, Completer},
    config::Configurer,
    error::ReadlineError,
    highlight::Highlighter,
    hint::{Hint, Hinter},
    history::FileHistory,
    validate::Validator,
};
use std::{
    borrow::Cow,
    error::Error,
    fmt::Display,
    io::Cursor,
    path::{Path, PathBuf},
};
use syntect::{highlighting::ThemeSet, parsing::SyntaxSetBuilder};
use thiserror::Error;

mod docgen;
mod pipeline;

const VERSION: &str = env!("CARGO_PKG_VERSION");

#[derive(Debug, clap::Args, Clone)]
#[group(required = false, multiple = true)]
struct Configs {
    #[arg(long, action = ArgAction::Set, default_value_t = true)]
    enable_type_annotations: bool,
    #[arg(long, action = ArgAction::Set, default_value_t = true)]
    var_default_local: bool,
    #[arg(long, action = ArgAction::Set, default_value_t = true)]
    strict: bool,
}

#[derive(Debug, Subcommand, Default)]
enum Commands {
    /// Compilation pipeline
    Pipeline {
        /// Input path
        file: PathBuf,

        #[arg(short, help = "Output path (if has)")]
        output: Option<PathBuf>,

        /// Type of output
        #[arg(long, short, help = "Output type")]
        to: Option<DataType>,
        /// Type of input
        #[arg(long, short, help = "Input type")]
        from: Option<DataType>,

        #[arg(long, help = "Disable analyzer", action = ArgAction::SetTrue)]
        no_analyze: bool,
        #[arg(long, help = "Disable adapter", action = ArgAction::SetTrue)]
        no_adapt: bool,
        #[arg(long, help = "Disable macro expander", action = ArgAction::SetTrue)]
        no_macro: bool,
        #[arg(long, help = "Disable type eval & type checker", action = ArgAction::SetTrue)]
        no_type_check: bool,
        #[arg(long, help = "Disable optimize for bytecode", action = ArgAction::SetTrue)]
        no_optimize: bool,

        #[command(flatten)]
        configs: Configs,
    },
    /// Generate markdown document files
    DocGen {
        #[arg(long, help = "Print built-in docs", action = ArgAction::SetTrue)]
        builtin: bool,
        /// Documents source
        from: Option<PathBuf>,
        #[arg(short, help = "Output path (default to ./)")]
        output: Option<PathBuf>,
    },
    /// Run in REPL mode
    #[default]
    Repl,
}

#[derive(ClapParser, Debug)]
#[command(
    version(VERSION),
    about("Interpreter commandline tool for duka language"),
    author("AogangSolang")
)]
struct Args {
    #[command(subcommand)]
    cmd: Option<Commands>,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum StepName {
    File,
    Output,
    Lexer,
    MacroLexer,
    Parser,
    BangExpander,
    Adapter,
    TypeChecker,
    Analyzer,
    IRCompiler,
    Transpiler,
    Bytecode,
    Optimizer,
    Executor,
}
impl Display for StepName {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{:?}", self)
    }
}
#[derive(ValueEnum, Clone, Debug, Default, PartialEq)]
pub(crate) enum DataType {
    /// Raw code file .duka
    #[default]
    Raw,
    /// Tokens array in .json
    Tokens,
    /// AST object in .json
    Ast,
    AdaptedAst,
    IR,
    /// Tranpiled code
    Transpiled,
    /// Compiled bytecode in .dukac
    Bytecode,
    Run,
}
impl Display for DataType {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "Type({})",
            match self {
                DataType::Raw => "source code",
                DataType::Tokens => "tokens",
                DataType::Ast => "syntax tree",
                DataType::AdaptedAst => "desugared syntax tree",
                DataType::Bytecode => "bytecode",
                DataType::Run => "result",
                DataType::IR => "IR code",
                DataType::Transpiled => "Transpiled code",
            }
        )
    }
}

/// Entrypoint of Commandline Tool for Duka
fn main() -> Result<()> {
    let handle = std::thread::Builder::new()
        .stack_size(32 * 1024 * 1024)
        .name("duka-vm".into())
        .spawn(real_main)
        .into_diagnostic()?;
    match handle.join() {
        Ok(inner) => inner,
        Err(_) => Err(miette!("duka vm worker thread panicked")),
    }
}

fn real_main() -> Result<()> {
    miette::set_hook(Box::new(move |_| {
        let mut syntax_builder = SyntaxSetBuilder::new();
        syntax_builder
            .add_from_folder("./", true)
            .expect("Failed to load grammar file");
        let custom_set = syntax_builder.build();
        let theme_set = ThemeSet::load_defaults();
        use miette::highlighters::SyntectHighlighter;
        let highlighter = SyntectHighlighter::new(
            custom_set,
            theme_set.themes["base16-ocean.dark"].clone(),
            false,
        );
        Box::new(
            MietteHandlerOpts::new()
                .with_syntax_highlighting(highlighter)
                .build(),
        )
    }))?;

    let cmd = Args::parse().cmd.unwrap_or_default();
    do_cmd(cmd)
}

macro_rules! repl_help {
    ($prefix: literal, @help ($cmd: ident, $head:literal) $(,($rest_cmd: ident, $rest:literal))*) => {
        concat!("- ", $prefix, stringify!($cmd), ": ", $head, "\n", repl_help!($prefix, @help $(($rest_cmd, $rest)),*))
    };
    ($prefix: literal, @help) => {
        concat!(
            "- ", $prefix, "help: get command list", "\n",
            "- ", $prefix, "type <expr>: infer the type of an expression", "\n"
        )
    }
}
macro_rules! repl_cmd {
    (fn $fn_name: ident($($pname:ident : $ptype:ty),*); prefix = $prefix: literal; $($name:ident($desc:literal) => $do:block),+) => {
        #[allow(dead_code)]
        const REPL_CMDS: &[&str] = &[
            "help",
            $(stringify!($name)),+
        ];
        fn $fn_name(input: &str, $($pname : $ptype),*) -> Result<()> {
            match input {
                $(stringify!($name) => $do),+,
                "help" => {
                    println!("{}", "Duka REPL Help".bright_blue());
                    println!(
                        repl_help!($prefix, @help $(($name, $desc)),+)
                    );
                },
                i if i.is_empty() => eprintln!("{}", "Empty command".red()),
                _ => eprintln!("{}", format!("Unknown command: {}", input).red())
            };
            Ok(())
        }
    };
}

repl_cmd! {
    fn parse_cmd(rl: &mut Editor<DukaHelper, FileHistory>);
    prefix = "?";
    exit("exit REPL") => { std::process::exit(0) },
    clear("clear screen") => { rl.clear_screen().into_diagnostic()? }
}

fn deal(i: Result<String, ReadlineError>) -> Result<String> {
    match i {
        Ok(str) => Ok(str),
        Err(ReadlineError::Eof | ReadlineError::Interrupted) => std::process::exit(0),
        Err(e) => Err(e).into_diagnostic(),
    }
}

/// Nearest project above `script` that holds its packages, so a script under
/// `src/` finds them; honors `[build] modules_dir`, falls back to `modules/`.
fn module_root(script: &Path) -> (PathBuf, String) {
    if let Ok(kao) = duka_lib::kao::find_kao(script) {
        return (
            kao.root().to_path_buf(),
            kao.modules_dir().to_string_lossy().into_owned(),
        );
    }
    let fallback = script
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .map_or_else(|| PathBuf::from("."), Path::to_path_buf);
    let mut dir = script.parent().filter(|p| !p.as_os_str().is_empty());
    while let Some(at) = dir {
        if at.join("modules").is_dir() {
            return (at.to_path_buf(), "modules".to_owned());
        }
        dir = at.parent();
    }
    (fallback, "modules".to_owned())
}

fn read_repl_input(
    rl: &mut Editor<DukaHelper, FileHistory>,
    first: String,
) -> Result<Option<(ExprOrStmt, duka_lib::duka_shared::types::SourceInfo)>> {
    let mut lexer = Lexer::new(
        Cursor::new(first),
        SourceName::Virtual("REPL".into()),
        Default::default(),
    );
    let mut tokens = vec![];
    loop {
        let res = lexer.next_token_resumable();
        match res {
            Ok(DukaResumable::Complete((t, _))) if t.is_terminator() => {
                let stream = TokenStream::new(tokens.clone().into(), lexer.source_info());
                match Parser::new(
                    stream,
                    DukaParserConfig {
                        var_default_local: false,
                        ..DukaParserConfig::default()
                    },
                )
                .parse_expr_or_stmt()
                {
                    Ok(k) => return Ok(Some((k, lexer.source_info()))),
                    Err(DukaSpannedError {
                        kind: DukaErrorKind::Parser(DukaParserError::UnexpectedEnd(_)),
                        ..
                    }) => (),
                    Err(e) => {
                        println!("{:?}", miette::Report::new(to_spanned(&e)));
                        return Ok(None);
                    }
                }
            }
            Ok(DukaResumable::Complete(tk)) => {
                tokens.push(tk);
                continue;
            }
            Ok(DukaResumable::Incomplete(..)) => (),
            Err(e) => {
                println!("{:?}", miette::Report::new(to_spanned(&e)));
                return Ok(None);
            }
        }
        let new_line = deal(rl.readline("... "))?;
        lexer.resume(Cursor::new(format!("\n{new_line}")));
    }
}

fn handle_type_query(rl: &mut Editor<DukaHelper, FileHistory>, src: String) -> Result<()> {
    let Some((ast, info)) = read_repl_input(rl, src.clone())? else {
        return Ok(());
    };
    let probe_expr = match ast {
        ExprOrStmt::Expr(e) => e,
        ExprOrStmt::Stmt(_) => {
            eprintln!("{}", "?type expects an expression".red());
            return Ok(());
        }
    };
    let probe_span = probe_expr.1;
    let alias = Node(
        NodeKind::TypeAlias(
            (
                ((PROBE.to_owned(), Default::default()), Default::default()),
                probe_span,
            ),
            Box::new(TypeDesc::TypeOf(Box::new(probe_expr), probe_span)),
        ),
        probe_span,
    );
    let chunk = DukaChunk {
        span: probe_span,
        attrs: [].into(),
        block: Block([alias].into()),
        logic: Default::default(),
        source_info: info,
    };

    let Some(sa) = analyze_with_prelude(&chunk) else {
        eprintln!("{}", "could not infer a type".red());
        return Ok(());
    };
    let ty = sa
        .symbols
        .lookup_anywhere(PROBE)
        .and_then(|s| s.ty_display.clone());
    let ty = match ty {
        Some(t) if t.as_ref() != "any" => Some(t),
        _ => infer_type_syntax(&src).or(ty),
    };
    match ty {
        Some(ty) => println!("{} : {}", src.trim(), ty),
        None => eprintln!("{}", "could not infer a type".red()),
    }
    Ok(())
}

fn analyze_with_prelude(chunk: &DukaChunk) -> Option<ScopeAnalysis> {
    let cfg = DukaAnalyzerConfig {
        type_annotations: true,
        var_default_local: false,
        ..Default::default()
    };
    let (d0, e0) = ScopeAnalyzer.analyze(chunk, cfg.clone());
    if e0.filter(|e| e.level == DukaErrorLevel::Error).count() > 0 {
        return None;
    }
    let (cfg2, mut sa) = d0;
    inject_type_prelude(&mut sa);
    let (d1, errs) = BasicAnalyzer.analyze(chunk, (cfg2, sa));
    let (d2, errs2) = TypeChecker::default().check(chunk, d1, None);

    if errs
        .chain(errs2)
        .filter(|e| e.level == DukaErrorLevel::Error)
        .count()
        > 0
    {
        return None;
    }
    Some(d2.0.1)
}

const PROBE: &str = "__private_ReplProbe__";
fn infer_type_syntax(src: &str) -> Option<Box<str>> {
    let text = format!("type {PROBE} = {src}");
    let lexer = Lexer::new(
        Cursor::new(&text),
        SourceName::Virtual("REPL".into()),
        Default::default(),
    );
    let stream = lexer.tokenize().ok()?;
    let chunk = Parser::parse(
        stream,
        DukaParserConfig {
            type_annotations: true,
            ..DukaParserConfig::default()
        },
    )
    .ok()?;
    analyze_with_prelude(&chunk)?
        .symbols
        .lookup_anywhere(PROBE)
        .and_then(|s| s.ty_display.clone())
}

fn do_cmd(cmd: Commands) -> Result<()> {
    match cmd {
        Commands::Pipeline {
            file,
            output,
            to,
            from,
            no_analyze,
            no_adapt,
            no_macro,
            no_type_check,
            no_optimize,
            configs,
        } => {
            let to = to.unwrap_or(DataType::Run);
            // Infer the input type from the file suffix: `{COMPILED_SUFFIX}`
            // files are pre-compiled bytecode and skip the whole compile chain.
            let from = from.unwrap_or_else(|| {
                if matches!(file.extension(), Some(t) if t == COMPILED_SUFFIX) {
                    DataType::Bytecode
                } else {
                    DataType::Raw
                }
            });

            // `require("foo.bar")` resolves against DUKA_PATH, defaulting to
            // the project's own modules directory.
            let (module_root, modules_dir) = module_root(&file);
            let paths = duka_lib::module::search_paths(&module_root, &modules_dir);
            let vm_state = duka_lib::builtin::require::new_vm_globals(
                duka_lib::module::file_loader(paths, Default::default()),
            );
            let bangs = BangExpanderRegistry::new().names();
            let (adapter_node, adapted_slot) = AdapterNode::new(Adapter);
            let evidence_slot = EvidenceSlot::default();
            let globals_slot = GlobalsSlot::default();

            let mut pipeline = Pipeline::new()
                .node(Box::new(FileNode))
                .node(Box::new(LexerNode))
                .node(Box::new(MacroLexerNode))
                .node(Box::new(ParserNode::<Parser<Token>>::new(
                    DukaParserConfig {
                        type_annotations: configs.enable_type_annotations,
                        var_default_local: configs.var_default_local,
                        default_nonnilable: configs.strict,
                        ..Default::default()
                    },
                    bangs.clone(),
                )))
                .node(Box::new(BangExpanderNode(BangExpanderRegistry::new())))
                .node(Box::new(AnalyzerNode::new(
                    // module build and type check belong to `TypeCheckerNode`,
                    // which holds the source provider; running them here too
                    // would report every type error twice
                    ScopeAnalyzer.chain(BasicAnalyzer),
                    DukaAnalyzerConfig {
                        var_default_local: configs.var_default_local,
                        type_annotations: configs.enable_type_annotations,
                        strict: StrictConfig::from_flag(configs.strict),
                        ..Default::default()
                    },
                )))
                .node(Box::new(TypeCheckerNode::new(
                    DukaAnalyzerConfig {
                        var_default_local: configs.var_default_local,
                        type_annotations: configs.enable_type_annotations,
                        strict: StrictConfig::from_flag(configs.strict),
                        ..Default::default()
                    },
                    DukaLexerConfig::default(),
                    DukaParserConfig {
                        type_annotations: configs.enable_type_annotations,
                        var_default_local: configs.var_default_local,
                        default_nonnilable: configs.strict,
                        ..Default::default()
                    },
                    adapted_slot,
                    evidence_slot.clone(),
                    globals_slot.clone(),
                )))
                .node(Box::new(adapter_node))
                .node(Box::new(IrNode::new(
                    StepName::IRCompiler,
                    DukaIRConfig {
                        var_default_local: configs.var_default_local,
                    },
                    globals_slot,
                )))
                .node(Box::new(CodegenNode::<DebugTranspiler, _, _>::new(
                    StepName::Transpiler,
                    (),
                )))
                .node(Box::new(CodegenNode::<DefaultGenerator, _, _>::new(
                    StepName::Bytecode,
                    (),
                )))
                .node(Box::new(OptimizerNode::new(
                    StepName::Optimizer,
                    duka_lib::optimizer::PeepholeOptimizer,
                    evidence_slot,
                )))
                .node(Box::new(RunNode::from(&file, vm_state)))
                .node(Box::new(WriterNode::to(output)))
                .converter(Box::new(FileToRaw))
                .converter(Box::new(FileToTokens))
                .converter(Box::new(FileToChunk))
                .converter(Box::new(FileToProto))
                .converter(Box::new(FileToIR))
                .converter(Box::new(TokensToBytes))
                .converter(Box::new(ChunkToBytes))
                .converter(Box::new(ProtoToBytes))
                .converter(Box::new(IRToBytes))
                .converter(Box::new(ResultsToBytes))
                .converter(Box::new(StringToBytes));
            let recipe = Recipe::new()
                .pre(StepName::File)
                .step(
                    RecipeStep::named(if no_macro {
                        StepName::Lexer
                    } else {
                        StepName::MacroLexer
                    })
                    .input(DataType::Raw)
                    .output(DataType::Tokens),
                )
                .step(
                    RecipeStep::named(StepName::Parser).input(DataType::Tokens), //.output(ArcType::AST),
                )
                .step(
                    RecipeStep::named(StepName::BangExpander)
                        .input(DataType::Ast)
                        .output(DataType::Ast),
                )
                .step(
                    RecipeStep::named(StepName::Adapter)
                        .output(DataType::AdaptedAst)
                        .when(!no_adapt),
                )
                .step(
                    RecipeStep::named(StepName::Analyzer)
                        .input(DataType::AdaptedAst)
                        .when(!no_analyze),
                )
                .step(RecipeStep::named(StepName::TypeChecker).when(!no_type_check))
                .fork(
                    Recipe::new().step(
                        RecipeStep::named(StepName::Transpiler)
                            .input(DataType::AdaptedAst)
                            .output(DataType::Transpiled),
                    ),
                )
                .step(RecipeStep::named(StepName::IRCompiler).output(DataType::IR))
                .step(
                    RecipeStep::named(StepName::Bytecode)
                        .input(DataType::IR)
                        .output(DataType::Bytecode),
                )
                .step(
                    RecipeStep::named(StepName::Optimizer)
                        .input(DataType::Bytecode)
                        .output(DataType::Bytecode)
                        .when(!no_optimize),
                )
                .step(
                    RecipeStep::named(StepName::Executor)
                        .input(DataType::Bytecode)
                        .output(DataType::Run),
                )
                .post(StepName::Output);

            let steps = recipe
                .find(from, to)
                .ok_or(miette!("Invalid parameter: no such recipe"))?;
            pipeline.process(steps, Box::new(file))?;
        }
        Commands::DocGen {
            output,
            builtin,
            from,
        } => gen_doc_cmd(output, from, builtin)?,
        _ => {
            let mut rl = Editor::<DukaHelper, FileHistory>::new().into_diagnostic()?;
            rl.set_color_mode(ColorMode::Enabled);
            rl.set_indent_size(4);
            rl.set_helper(Some(DukaHelper));

            println!("type ?exit to exit");

            let mut vm = VM::new(Heap::new());
            'main: loop {
                let line = deal(rl.readline(">>> "))?;
                rl.add_history_entry(&line).into_diagnostic()?;
                if let Some(rest) = line
                    .strip_prefix("?type ")
                    .or_else(|| line.strip_prefix("?t "))
                {
                    handle_type_query(&mut rl, rest.to_owned())?;
                    continue;
                }
                if let Some(cmd) = line.strip_prefix("?") {
                    parse_cmd(cmd, &mut rl)?;
                    continue;
                }

                let Some((ast, info)) = read_repl_input(&mut rl, line)? else {
                    continue 'main;
                };
                let mut chunk = DukaChunk {
                    span: ast.get_span(),
                    attrs: [].into(),
                    block: ast.into_block(),
                    logic: Default::default(),
                    source_info: info,
                };

                let errs: Vec<_> = Adapter.adapt(&mut chunk).1.collect();

                let analyzer = ScopeAnalyzer.chain(BasicAnalyzer);
                let (data, diagnostics) = analyzer.analyze(
                    &chunk,
                    DukaAnalyzerConfig {
                        var_default_local: false,
                        ..Default::default()
                    },
                );

                let (mut checked_data, diagnostics2) =
                    TypeChecker::default().check(&chunk, data, None);

                let diags: Vec<_> = diagnostics.chain(diagnostics2).chain(errs).collect();
                let (errors, warnings): (Vec<_>, Vec<_>) = diags
                    .into_iter()
                    .partition(|e| e.level == DukaErrorLevel::Error);
                // a warning is worth saying but does not stop the line
                for warning in &warnings {
                    println!("{:?}", miette::Report::new(to_spanned(warning)));
                }
                if !errors.is_empty() {
                    println!(
                        "{:?}",
                        miette::Report::new(DukaSpannedDiagnoses {
                            relates: errors.iter().map(to_spanned).collect()
                        })
                    );
                    continue 'main;
                }

                let ir = match IRGenerator::generate(
                    chunk,
                    DukaIRConfig {
                        var_default_local: false,
                        ..DukaIRConfig::default()
                    },
                ) {
                    Ok(ir) => ir,
                    Err(e) => {
                        eprintln!("{:?}", miette!("IRGenerator error").context(e));
                        continue 'main;
                    }
                };
                let mut proto = match DefaultGenerator::generate(ir, ()) {
                    Ok(p) => p,
                    Err(e) => {
                        eprintln!("{:?}", miette!("DefaultGenerator error").context(e));
                        continue 'main;
                    }
                };
                duka_lib::optimizer::optimize(
                    &mut proto,
                    OptimizeData {
                        evidence: Some(TypeEvidence::new(std::mem::take(
                            &mut checked_data.0.1.type_at_span,
                        ))),
                    },
                );

                let vc = match vm.execute(&proto) {
                    Ok(p) => p,
                    Err(e) => {
                        eprintln!(
                            "{:?}",
                            miette::Report::new(DukaRuntimeDiagnose {
                                source: e.kind,
                                stack_trace: DukaStackTraceDiagnose { inner: e.trace }
                            })
                        );
                        continue 'main;
                    }
                };
                println!(
                    "{}",
                    vm.scheduler
                        .main()
                        .inner
                        .get_stack_many(0, vc)
                        .iter()
                        .map(|v| v.to_string())
                        .collect::<Vec<_>>()
                        .join(", ")
                );
            }
        }
    };

    Ok(())
}

#[derive(Debug, Diagnostic)]
struct DukaStackTraceDiagnose {
    inner: DukaStackTrace,
}
impl Error for DukaStackTraceDiagnose {}
impl Display for DukaStackTraceDiagnose {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.inner)
    }
}

#[derive(Debug, Diagnostic, Error)]
#[error("Duka error")]
#[diagnostic()]
pub struct DukaRuntimeDiagnose {
    #[source]
    source: DukaRuntimeError,
    #[help]
    stack_trace: DukaStackTraceDiagnose,
}

struct DukaHint {
    pub display: String,
    pub completion: Option<String>,
}
impl Hint for DukaHint {
    fn display(&self) -> &str {
        &self.display
    }
    fn completion(&self) -> Option<&str> {
        self.completion.as_deref()
    }
}

struct DukaCandidate {
    pub display: String,
    pub replacement: String,
}
impl Candidate for DukaCandidate {
    fn display(&self) -> &str {
        &self.display
    }
    fn replacement(&self) -> &str {
        &self.replacement
    }
}

struct DukaHelper;

impl Helper for DukaHelper {}
impl Hinter for DukaHelper {
    type Hint = DukaHint;
    fn hint(&self, line: &str, pos: usize, _ctx: &rustyline::Context<'_>) -> Option<Self::Hint> {
        if pos == line.len() && line.starts_with('?') {
            let prefix = &line[1..];
            for cmd in REPL_CMDS {
                if cmd.starts_with(prefix) && cmd.len() > prefix.len() {
                    let suffix = cmd[prefix.len()..].to_string();
                    return Some(DukaHint {
                        display: suffix,
                        completion: Some(format!("?{}", cmd)),
                    });
                }
            }
        }
        None
    }
}
impl Completer for DukaHelper {
    type Candidate = DukaCandidate;
    fn complete(
        &self,
        line: &str,
        pos: usize,
        _ctx: &rustyline::Context<'_>,
    ) -> rustyline::Result<(usize, Vec<Self::Candidate>)> {
        if line.starts_with('?') && pos >= 1 {
            let prefix = &line[1..pos];
            let matches: Vec<_> = REPL_CMDS
                .iter()
                .filter(|cmd| cmd.starts_with(prefix))
                .map(|cmd| DukaCandidate {
                    display: format!("?{}", cmd),
                    replacement: format!("?{}", cmd),
                })
                .collect();
            return Ok((0, matches));
        }
        Ok((pos, vec![]))
    }
}
impl Validator for DukaHelper {}
impl Highlighter for DukaHelper {
    fn highlight_hint<'h>(&self, hint: &'h str) -> Cow<'h, str> {
        Cow::Owned(hint.blue().to_string())
    }
}
