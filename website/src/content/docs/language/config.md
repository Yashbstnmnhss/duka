---
title: Config
description: The switches that change what the language accepts.
---

Duka has a handful of switches. They live in `DukaConfig`
(`shared/src/config.rs`) and a kao hands them over as `build.config` in
`kao.toml`. No section there means the defaults below.

## lexer

- `keep_comment` — keep comments in the token stream, `false`

## parser

- `use_bang_expr` — `keyword!` expressions, `true`
- `use_bang_stmt` — `keyword!` statements, `true`
- `use_stmt_expr` — expression statements, `true`
- `type_annotations` — `: type`, `true`
- `default_nonnilable` — see [nilable](/language/types/#nilable--nonnilable),
  `true`
- `var_default_local` — a bare name is local, `true`

## analyzer

The same three again, checked while types are validated: `var_default_local`,
`type_annotations`, `default_nonnilable`.

## adapter

- `do_inline_adapt` — inline adaptation, `true`

## Edition & features

The kao manifest's `[kao] edition` selects the language edition. If omitted,
Duka uses the latest edition. `[build] features`, when present, is an allowlist:
only the named features are available. If omitted, all features supported by
the selected edition are available.

```toml
[kao]
edition = "0.1"

[build]
features = ["core", "type-context", "type-reflect"]
```

Available feature names:

| Feature | Enables |
| --- | --- |
| `core` | Language globals and the `math`, `string`, `array`, `table`, `iter`, and `regex` libraries. |
| `type-context` | Compile-time type functions. |
| `json` | The `json` module. |
| `io` | File and stream operations in `io`. |
| `os` | The `os` module. |
| `platform` | Builtins that require an operating system. |
| `ffi` | Native code calls. |
| `logic` | Logic programming. |
| `effects` | Effect annotations, inference, and handlers. |
| `debug` | Duka's debug system. |
| `reify-type` | The `reify` pseudo-function. |
| `type-reflect` | Static type descriptions with `reflect.of.<T>()`. |

Some features are unavailable on targets that do not provide the required host
capability. See [Static reflection](reflection/) for the reflection result
shape.

## The REPL

The REPL turns `var_default_local` off, so a bare `function f() end` stays
global across lines. In a file the same line is local.
