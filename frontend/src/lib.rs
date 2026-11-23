//! Frontend of Duka
//!
//! Including lexer, parser, analyzer, adapter

use duka_macros::史書云;
use duka_shared::utils::SemVer;

pub use duka_shared;

pub mod analyzer;
pub mod expander;
pub mod ir;
pub mod lexer;
pub mod parser;
pub mod solver;
pub mod transpiler;

pub mod prelude {
    pub use crate::{
        analyzer::{Adapter, BasicAnalyzer},
        expander::BangExpander,
        ir::IRGenerator,
        lexer::LexerWithMacro,
        parser::Parser,
    };
}

pub const VERSION: SemVer = 史書云! {
    <<前端>> 者
    為 世家 "項目之創立" 也
    // 失
    為 世家 "Value之優化" 也
};

/// # 要用ASSERT!
#[cfg(test)]
mod tests {

    use crate::{
        analyzer::visitors::*, analyzer::*, lexer::span_mut::*, lexer::token::*, lexer::*,
        parser::ast::NodeKind, parser::*,
    };
    use duka_shared::{errors::*, types::*};
    use std::io::Cursor;

    macro_rules! expect_kinds {
        ($lex: ident match) => {
            assert!(
                $lex.next().is_none(),
                "expected end of token stream, got more tokens"
            );
        };

        ($lex: ident match $cur: expr $(, $rest: expr)* $(,)?) => {
            match $lex.next() {
                Some(t) => {
                    println!("{:#?}", t);
                    assert!(t.0 == $cur);
                    expect_kinds!($lex match $($rest),*);
                }
                _ => panic!("NO"),
            }
        };
    }
    macro_rules! from_string {
        ($s: expr) => {
            LexerWithMacro::new(Cursor::new($s), SourceName::Unnamed, Default::default())
                .tokenize()
                .unwrap()
        };
    }

    #[test]
    fn token_kind_codes_are_distinct() {
        use crate::parser::token_kind_code;
        let kinds = [
            TokenKind::Bang,
            TokenKind::Question,
            TokenKind::Export,
            TokenKind::Match,
            TokenKind::Ident("x".into()),
            TokenKind::String([].into()),
            TokenKind::LParen,
            TokenKind::RParen,
        ];
        let codes: Vec<_> = kinds.iter().map(token_kind_code).collect();
        for (i, code) in codes.iter().enumerate() {
            for other in codes.iter().skip(i + 1) {
                assert_ne!(code, other, "two token kinds got the same syntax code");
            }
        }
    }

    #[test]
    fn span_mut_reaches_every_span() {
        let src = "local function f(a: int)\nlocal x = a\nreturn x\nend\nreturn f\n";
        let (mut chunk, _) = Parser::parse_lenient(from_string!(src), Default::default());
        let mut count = 0usize;
        chunk.span_mut(&mut |span| {
            assert_ne!(span, &Span::EMPTY);
            count += 1;
        });
        assert!(count > 10, "expected many spans, got {count}");

        remap(&mut chunk, |span| Span {
            start: Position {
                at_char: span.start.at_char + 7,
                ..span.start
            },
            end: Position {
                at_char: span.end.at_char + 7,
                ..span.end
            },
        });
        let mut after = 0usize;
        chunk.span_mut(&mut |span| {
            assert!(span.start.at_char >= 7, "span not remapped: {span:?}");
            after += 1;
        });
        assert_eq!(after, count);
    }

    #[test]
    fn incomplete_lexer_test() {
        let mut lexer = Lexer::new(
            Cursor::new(
                r#"[=[s
        "#,
            ),
            SourceName::Unnamed,
            Default::default(),
        );
        while let Ok(tk) = lexer.next_kind() {
            println!("{:?}", tk);

            if let DukaResumable::Complete(ref tk) = tk
                && tk.is_terminator()
            {
                break;
            }
            if let DukaResumable::Incomplete(..) = tk {
                break;
            }
        }
    }

    #[test]
    fn required_param_after_default_is_rejected() {
        let result = Parser::parse(
            from_string!("local function f(a = 1, b) return a + b end\n"),
            Default::default(),
        );
        assert!(
            result.is_err(),
            "a required param after a default must be rejected"
        );
    }

    #[test]
    fn param_default_desugars_into_nil_guard() {
        let mut chunk = Parser::parse(
            from_string!("local function f(a: int, b: int = 2) return a + b end\n"),
            Default::default(),
        )
        .unwrap();
        transform(
            &mut crate::analyzer::visitors::ParamDefaultDesugar::new(chunk.source_info.clone()),
            &mut chunk,
        );
        let first = &chunk.block.0[0];
        let NodeKind::FunctionDecl(_, _, func, _) = &first.0 else {
            panic!("expected a function declaration");
        };
        let first = &func.4.0[0];
        assert!(
            matches!(first.0, NodeKind::If(_)),
            "expected a nil guard at the start of the body, got {first:?}"
        );
        assert_eq!(func.4.0.len(), 2, "the original body statement must remain");
    }

    #[test]
    fn transformer_test() {
        let mut chunk = Parser::parse(
            from_string!(
                r#"
global a = linq!(
    from x in array
    where x > 2
    from y in array2
    select x * y
)
global b = match a then
            true -> false;
            {1,...,2} -> true;
            else return false end
        "#
            ),
            Default::default(),
        )
        .unwrap();

        transform(
            &mut CalcFoldTransformer::new(chunk.source_info.clone()),
            &mut chunk,
        );
        transform(
            &mut MeaninglessTransformer::new(chunk.source_info.clone()),
            &mut chunk,
        );
        transform(
            &mut DesugarTransformer::new(chunk.source_info.clone()),
            &mut chunk,
        );

        println!("{:#?}", chunk)
    }

    // LabelChecker有问题
    #[test]
    fn checker_test() {
        let chunk = Parser::parse(
            from_string!(
                r#"
a = ...    
goto ::b::
function a()
    a = ...
    function b(...)
            b = ... +1
    end
goto ::b::
end
::b::  
break
        "#
            ),
            Default::default(),
        )
        .unwrap();

        let mut er: Vec<DukaSpannedError> = vec![];

        let (data, _) = ScopeAnalyzer.analyze(&chunk, Default::default());

        er.extend(check(
            &mut LabelChecker::new(chunk.source_info.clone(), &data),
            &chunk,
        ));

        er.extend(check(
            &mut VarArgChecker::new(chunk.source_info.clone(), &data),
            &chunk,
        ));

        er.extend(check(
            &mut LoopChecker::new(chunk.source_info.clone(), &data),
            &chunk,
        ));

        let er: Vec<DukaSemanticError> = er
            .into_iter()
            .map(|e| {
                if let DukaErrorKind::Semantic(err) = e.kind {
                    err
                } else {
                    unreachable!()
                }
            })
            .collect();

        assert_eq!(
            er,
            vec![
                DukaSemanticError::InvisibleGotoLabel("b".into()),
                DukaSemanticError::InvalidVarArg,
                DukaSemanticError::InvalidLoopFlowControl,
            ]
        )
    }

    #[test]
    fn parse_lenient_resyncs_on_unparseable_token() {
        // `args...` leaves a `...` the expression parser will not take. The
        // recovery loop used to `continue` without consuming it and spin
        // forever, which hung the language server on a typo.
        for src in [
            "local args = 1\nlocal picked = args...\n",
            "local x = ...\n",
            "local function f(...)\n    return 0\nend\n",
            "local t = { 1, 2 }\nlocal p = t...\n",
        ] {
            let lexer = crate::prelude::LexerWithMacro::new(
                Cursor::new(src.as_bytes()),
                SourceName::Unnamed,
                Default::default(),
            );
            let Ok(tokens) = lexer.tokenize() else {
                continue;
            };
            let (_chunk, errors) = Parser::parse_lenient(tokens, Default::default());
            if src.contains("args...") {
                assert!(!errors.is_empty(), "expected a diagnostic for {src:?}");
            }
        }
    }

    #[test]
    fn incremental_parse_matches_full_parse() {
        let old = "local a = 1\nlocal b = 2\nreturn a + b\n";
        let (old_chunk, old_errors, cache) =
            Parser::parse_lenient_incremental(from_string!(old), Default::default(), None, None);
        assert!(old_errors.is_empty());

        let new = "local a = 1\nlocal b = 20\nreturn a + b\n";
        let changed_at = old.find("local b").unwrap() as u32;
        let (incremental, incremental_errors, _) = Parser::parse_lenient_incremental(
            from_string!(new),
            Default::default(),
            Some(cache),
            Some(changed_at),
        );
        let (full, full_errors) = Parser::parse_lenient(from_string!(new), Default::default());

        assert!(incremental_errors.is_empty());
        assert!(full_errors.is_empty());
        assert_eq!(incremental.block, full.block);
        assert_eq!(*incremental.logic, *full.logic);
        assert_eq!(old_chunk.block.0.len(), incremental.block.0.len());
    }

    #[test]
    fn incremental_parse_preserves_prefix_state() {
        let old = "logic! {\n    rule test() = if parent(X, Y) then ancestor(X, Y)\n}\n--- value documentation\nlocal value = 1\nreturn value\n";
        let (_, old_errors, cache) =
            Parser::parse_lenient_incremental(from_string!(old), Default::default(), None, None);
        assert!(old_errors.is_empty());

        let new = old.replace("return value", "return value + 1");
        let changed_at = old.find("return value").unwrap() as u32;
        let (incremental, incremental_errors, _) = Parser::parse_lenient_incremental(
            from_string!(&new),
            Default::default(),
            Some(cache),
            Some(changed_at),
        );
        let (full, full_errors) = Parser::parse_lenient(from_string!(&new), Default::default());

        assert!(incremental_errors.is_empty());
        assert!(full_errors.is_empty());
        assert_eq!(incremental.block, full.block);
        assert_eq!(*incremental.logic, *full.logic);
    }

    #[test]
    fn incremental_parse_reparses_a_node_at_its_end_boundary() {
        let old = "local result = f\nreturn result\n";
        let (_, errors, cache) =
            Parser::parse_lenient_incremental(from_string!(old), Default::default(), None, None);
        assert!(errors.is_empty());

        let new = "local result = f()\nreturn result\n";
        let changed_at = old.find('\n').unwrap() as u32;
        let (incremental, incremental_errors, _) = Parser::parse_lenient_incremental(
            from_string!(new),
            Default::default(),
            Some(cache),
            Some(changed_at),
        );
        let (full, full_errors) = Parser::parse_lenient(from_string!(new), Default::default());

        assert!(incremental_errors.is_empty());
        assert!(full_errors.is_empty());
        assert_eq!(incremental.block, full.block);
    }

    #[test]
    fn parser_emits_statement_nodes() {
        let source = "local a = 1\nlocal b = 2\nreturn a + b\n";
        let (_, _, cache) =
            Parser::parse_lenient_incremental(from_string!(source), Default::default(), None, None);
        let tree = cache.syntax_tree().unwrap();
        assert_eq!(tree.text(), source);
        let statements = tree
            .root
            .children()
            .iter()
            .filter(|child| child.kind() == duka_syntax::KIND_STMT)
            .count();
        assert_eq!(statements, 3);
    }

    #[test]
    fn parser_emits_a_lossless_syntax_tree() {
        let source = "local s = \"😀\"  -- note\nlocal n: int = 1\nreturn n\n";
        let (_, errors, cache) =
            Parser::parse_lenient_incremental(from_string!(source), Default::default(), None, None);
        assert!(errors.is_empty(), "{errors:?}");
        assert_eq!(cache.syntax_tree().unwrap().text(), source);

        let byte = source.find("= 1").unwrap();
        let changed_at = source[..byte].chars().count() as u32;
        let new = source.replace("= 1", "= 2");
        let (_, errors, cache) = Parser::parse_lenient_incremental(
            from_string!(&new),
            Default::default(),
            Some(cache),
            Some(changed_at),
        );
        assert!(errors.is_empty(), "{errors:?}");
        assert_eq!(cache.syntax_tree().unwrap().text(), new);
    }

    #[test]
    fn repeated_edits_keep_the_syntax_tree_lossless() {
        let mut current = "local a = 1\nlocal b = 2\nlocal c = 3\nreturn a + b + c\n".to_owned();
        let (_, _, mut cache) = Parser::parse_lenient_incremental(
            from_string!(&current),
            Default::default(),
            None,
            None,
        );
        for (from, to) in [("= 1", "= 100"), ("= 2", "= 2000"), ("a + b", "a + b + a")] {
            let byte = current.find(from).unwrap();
            let at = current[..byte].chars().count() as u32;
            let next = current.replacen(from, to, 1);
            let (_, _, next_cache) = Parser::parse_lenient_incremental(
                from_string!(&next),
                Default::default(),
                Some(cache),
                Some(at),
            );
            assert_eq!(
                next_cache.syntax_tree().unwrap().text(),
                next,
                "tree diverged from source after replacing {from}"
            );
            current = next;
            cache = next_cache;
        }
    }

    #[test]
    fn incremental_parse_survives_syntax_errors() {
        let old = "local a = \nlocal b = 2\nreturn a + b\n";
        let (_, old_errors, cache) =
            Parser::parse_lenient_incremental(from_string!(old), Default::default(), None, None);
        assert!(
            !old_errors.is_empty(),
            "the first line must be a syntax error"
        );
        assert!(
            cache.is_safe(),
            "an error must not disable incremental reuse"
        );

        let new = "local a = \nlocal b = 20\nreturn a + b\n";
        let changed_at = old.find("local b").unwrap() as u32;
        let (incremental, incremental_errors, cache) = Parser::parse_lenient_incremental(
            from_string!(&new),
            Default::default(),
            Some(cache),
            Some(changed_at),
        );
        assert!(
            !incremental_errors.is_empty(),
            "an error before the edit must be carried over"
        );
        let (full, full_errors) = Parser::parse_lenient(from_string!(&new), Default::default());
        assert_eq!(incremental.block, full.block);
        assert_eq!(
            incremental_errors
                .iter()
                .map(|e| e.span)
                .collect::<Vec<_>>(),
            full_errors.iter().map(|e| e.span).collect::<Vec<_>>(),
        );
        assert!(cache.is_safe());
    }

    #[test]
    fn incremental_parse_drops_an_error_the_edit_fixed() {
        let old = "local a = \nlocal b = 2\nreturn a + b\n";
        let (_, old_errors, cache) =
            Parser::parse_lenient_incremental(from_string!(old), Default::default(), None, None);
        assert!(!old_errors.is_empty(), "first line is a syntax error");

        let new = "local a = 1\nlocal b = 2\nreturn a + b\n";
        let changed_at = old.find("local a").unwrap() as u32;
        let (_, errors, _) = Parser::parse_lenient_incremental(
            from_string!(&new),
            Default::default(),
            Some(cache),
            Some(changed_at),
        );
        assert!(
            errors.is_empty(),
            "an error fixed by the edit must not be carried over: {errors:?}"
        );
    }

    #[test]
    fn incremental_parse_tracks_split_type_closers() {
        let old = "local a: array<array<int>> = {{1}}\nlocal tail = 1\nreturn tail\n";
        let (_, errors, cache) =
            Parser::parse_lenient_incremental(from_string!(old), Default::default(), None, None);
        assert!(errors.is_empty());

        let new = old.replace("tail = 1", "tail = 2");
        let changed_at = old.find("local tail").unwrap() as u32;
        let (incremental, incremental_errors, _) = Parser::parse_lenient_incremental(
            from_string!(&new),
            Default::default(),
            Some(cache),
            Some(changed_at),
        );
        let (full, full_errors) = Parser::parse_lenient(from_string!(&new), Default::default());

        assert!(incremental_errors.is_empty());
        assert!(full_errors.is_empty());
        assert_eq!(incremental.block, full.block);
    }

    #[test]
    fn parse_logic_test() {
        let _ = Parser::parse(
            from_string!(
                r#"
logic! {
    rule test() =
        if parent(X, Y) then ancestor(X, Y)
}
        "#
            ),
            Default::default(),
        )
        .unwrap();
    }

    #[test]
    fn lexer_test() {
        let mut l = from_string!(r#"global a"#).tokens.into_iter();
        expect_kinds! { l match
            TokenKind::Global,
            TokenKind::Ident("a".to_owned())
        }
    }

    //  expect_kinds macro有问题
    #[test]
    fn number_test() {
        let mut l = from_string!(
            r#"
            1 114514
            0b1_0101_0110
            0e10
            0o777
            2f
            3.3f
            0f
        "#
        )
        .tokens
        .into_iter();
        expect_kinds! { l match
            TokenKind::Int(1),
            TokenKind::Int(114514),
            TokenKind::Int(0b1_0101_0110),
            TokenKind::Float(0.0),
            TokenKind::Int(0o777),
            TokenKind::Float(2.0),
            TokenKind::Float(3.3),
            TokenKind::Float(0.0),
        }
    }

    #[test]
    fn string_test() {
        let mut l = from_string!(
            r#"
            "\t"
            "\"\\"
            [=[
            \s
            ]=]
        "#
        )
        .tokens
        .into_iter();
        expect_kinds! { l match
            TokenKind::String("\t".as_bytes().into()),
            TokenKind::String("\"\\".as_bytes().into()),
            TokenKind::String("            \\s\n            ".as_bytes().into()),
        }
    }

    #[test]
    fn utf8_test() {
        let mut l = from_string!(
            r#"
            "你好Б б少し難しかったです😂"
            "\u{25}" -- %
            "\u{3999}\u{5000}" --㦙倀

        "#
        )
        .tokens
        .into_iter();
        expect_kinds! { l match
            TokenKind::String("你好Б б少し難しかったです😂".as_bytes().into()),
            TokenKind::String("%".as_bytes().into()),
            TokenKind::String("㦙倀".as_bytes().into()),
        }
    }

    #[test]
    fn ml_test() {
        let mut l = from_string!(
            r#"
            --[ss
            --[===[ 
            
            Comment ]==
            
            ]==]===]
[===[
[[String]==] ]==]===]
        "#
        )
        .tokens
        .into_iter();

        expect_kinds! { l match
            TokenKind::String("[[String]==] ]==".as_bytes().into())
        }
    }

    #[test]
    fn platform_macro_test() {
        let os = format!("OS_{}", std::env::consts::OS.to_uppercase());
        let arch = format!("ARCH_{}", std::env::consts::ARCH.to_uppercase());
        let family = format!("FAMILY_{}", std::env::consts::FAMILY.to_uppercase());
        let src = format!(
            "^#ifdef {os}\n1\n^#else\n0\n^#end\n^#ifdef {arch}\n2\n^#end\n^#ifndef {family}\n0\n^#else\n3\n^#end"
        );
        let mut lex = from_string!(src.as_str()).tokens.into_iter();
        expect_kinds! { lex match
            TokenKind::Int(1),
            TokenKind::Int(2),
            TokenKind::Int(3),
        }
    }

    #[test]
    fn macro_cond_nested_test() {
        let mut lex = from_string!(
            r#"
            ^#ifdef A
                1
                ^#ifdef B
                    2
                ^#else
                    3
                ^#end
                4
            ^#else
                5
            ^#end
            "#
        )
        .tokens
        .into_iter();
        expect_kinds! { lex match
            TokenKind::Int(5),
        }
    }

    #[test]
    fn macro_body_cond_uses_state_at_expansion_test() {
        let mut lex = from_string!(
            r#"
            ^#define X()
                ^#ifdef A
                    1
                ^#else
                    2
                ^#end
            ^#end
            ^#define A
            ^#end
            [:X():]
            "#
        )
        .tokens
        .into_iter();
        expect_kinds! { lex match
            TokenKind::Int(1),
        }
    }

    #[test]
    fn macro_cond_stray_end_test() {
        let err = LexerWithMacro::new(
            Cursor::new("^#end\n1"),
            SourceName::Unnamed,
            Default::default(),
        )
        .tokenize();
        assert!(err.is_err(), "a stray ^#end must be reported");
    }

    #[test]
    #[should_panic]
    fn macro_recursion_test() {
        let _ = from_string!(
            r#"
            ^#define test()
                [:test():]
            ^#end
            [:test():]
        "#
        );
    }

    #[test]
    fn macro_test() {
        let mut lex = from_string!(
            r#"
        ^#define tuple(a, ...)
            $a, 
            [:when!(
                [:nonempty!($...(,)):],
                [:~tuple($...(,)):],
                end
            ):]
        ^#end

        --^#define A1(...) -> {$...[;)};

        --[:A1(1,2,3):]
        [:tuple(1, 2, 3):]
        "#
        )
        .tokens
        .into_iter();
        expect_kinds!(lex match
            TokenKind::Int(1),
            TokenKind::Comma,
            TokenKind::Int(2),
            TokenKind::Comma,
            TokenKind::Int(3),
            TokenKind::Comma,
            TokenKind::End
        );
    }

    #[test]
    fn macro_builtin_depth_isolation_test() {
        let mut src = String::from("^#define foo()\n    [:counter!():]\n^#end\n");
        for _ in 0..300 {
            src.push_str("[:foo():]\n");
        }

        let mut lex = LexerWithMacro::new(
            Cursor::new(src),
            SourceName::Virtual("test".into()),
            Default::default(),
        )
        .tokenize()
        .expect("builtin macros must not leak into user-macro depth tracking")
        .tokens
        .into_iter();
        for _ in 0..300 {
            assert_eq!(lex.next().expect("token").0, TokenKind::Int(1));
        }
        assert!(lex.next().is_none());
    }

    #[test]
    fn macro_when_multi_token_body_test() {
        let mut lex = from_string!(
            r#"
            ^#define foo()
                [:counter!():]
            ^#end
            [:when!(true, 1 2 3, 0):]
        "#
        )
        .tokens
        .into_iter();
        expect_kinds!(lex match
            TokenKind::Int(1),
            TokenKind::Int(2),
            TokenKind::Int(3),
        );
    }

    #[test]
    fn macro_raw_splice_mismatch_test() {
        let err = LexerWithMacro::new(
            Cursor::new(r#"[:nonempty!([:~):]):]"#),
            SourceName::Virtual("test".into()),
            Default::default(),
        )
        .tokenize()
        .expect_err("mismatched closing bracket in raw splice must error, not panic");
        assert!(matches!(
            err.kind,
            DukaErrorKind::Macro(DukaMacroError::InvalidMacroBody)
        ));
    }
}
