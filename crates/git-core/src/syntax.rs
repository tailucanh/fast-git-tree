//! Fast syntax highlighting for diff lines.
//!
//! A table-driven lexer per language (keywords, comments, strings, numbers, types, calls,
//! macros/attributes, variables/keys). No regex, no allocation per token: it runs on the read
//! worker thread while the diff is parsed, so the UI only paints spans it already has.
//! Comment and multi-line string state carries across lines (per side of the diff); a hunk
//! starts in the normal state, as most diff viewers do.

use crate::models::{SyntaxKind, SyntaxSpan};

/// A string literal form: `open ... close`, with backslash escapes or not.
#[derive(Debug)]
pub struct StrRule {
    pub open: &'static str,
    pub close: &'static str,
    pub escapes: bool,
    pub multiline: bool,
}

/// What the lexer needs to know about one language. `keywords` and `types` are sorted
/// (lower-case when `case_insensitive`) for binary search.
#[derive(Debug)]
pub struct LangSpec {
    pub name: &'static str,
    pub extensions: &'static [&'static str],
    pub line_comments: &'static [&'static str],
    pub block_comments: &'static [(&'static str, &'static str)],
    pub strings: &'static [StrRule],
    /// `'x'` / `'\n'` char literals (a lone `'` is a Rust lifetime or similar, left plain).
    pub char_literals: bool,
    pub keywords: &'static [&'static str],
    pub types: &'static [&'static str],
    /// `CamelCase` identifiers are types.
    pub caps_are_types: bool,
    /// `name!` is a macro call (Rust).
    pub macro_bang: bool,
    /// `#[...]` / `#![...]` attributes (Rust).
    pub attribute_hash: bool,
    /// A line starting with `#` is a preprocessor directive (C family).
    pub preprocessor: bool,
    /// `@name` decorators / annotations / at-rules.
    pub decorator: Option<char>,
    /// `$name` variables.
    pub dollar_vars: bool,
    pub case_insensitive: bool,
    /// `key:` / `key =` and `"key":` are keys (config formats).
    pub keys: bool,
    /// `<tag attr="...">` markup.
    pub tags: bool,
    /// `# heading` lines.
    pub markdown: bool,
}

pub static LANGUAGES: &[LangSpec] = &[
    LangSpec {
        name: "Rust",
        extensions: &["rs"],
        line_comments: &["//"],
        block_comments: &[("/*", "*/")],
        strings: &[StrRule {
            open: "\"",
            close: "\"",
            escapes: true,
            multiline: true,
        }],
        char_literals: true,
        keywords: &[
            "Self", "as", "async", "await", "break", "const", "continue", "crate", "dyn", "else",
            "enum", "extern", "false", "fn", "for", "if", "impl", "in", "let", "loop", "match",
            "mod", "move", "mut", "pub", "ref", "return", "self", "static", "struct", "super",
            "trait", "true", "type", "union", "unsafe", "use", "where", "while", "yield",
        ],
        types: &[
            "Box", "Err", "None", "Ok", "Option", "Result", "Some", "String", "Vec", "bool",
            "char", "f32", "f64", "i128", "i16", "i32", "i64", "i8", "isize", "str", "u128", "u16",
            "u32", "u64", "u8", "usize",
        ],
        caps_are_types: true,
        macro_bang: true,
        attribute_hash: true,
        preprocessor: false,
        decorator: None,
        dollar_vars: false,
        case_insensitive: false,
        keys: false,
        tags: false,
        markdown: false,
    },
    LangSpec {
        name: "C",
        extensions: &["c", "h"],
        line_comments: &["//"],
        block_comments: &[("/*", "*/")],
        strings: &[StrRule {
            open: "\"",
            close: "\"",
            escapes: true,
            multiline: false,
        }],
        char_literals: true,
        keywords: &[
            "NULL", "auto", "bool", "break", "case", "char", "const", "continue", "default", "do",
            "double", "else", "enum", "extern", "false", "float", "for", "goto", "if", "inline",
            "int", "long", "nullptr", "register", "restrict", "return", "short", "signed",
            "sizeof", "static", "struct", "switch", "true", "typedef", "union", "unsigned", "void",
            "volatile", "while",
        ],
        types: &[
            "int16_t", "int32_t", "int64_t", "int8_t", "size_t", "uint16_t", "uint32_t",
            "uint64_t", "uint8_t",
        ],
        caps_are_types: false,
        macro_bang: false,
        attribute_hash: false,
        preprocessor: true,
        decorator: None,
        dollar_vars: false,
        case_insensitive: false,
        keys: false,
        tags: false,
        markdown: false,
    },
    LangSpec {
        name: "C++",
        extensions: &["cpp", "cc", "cxx", "hpp", "hh", "hxx", "ino", "mm", "m"],
        line_comments: &["//"],
        block_comments: &[("/*", "*/")],
        strings: &[
            StrRule {
                open: "R\"(",
                close: ")\"",
                escapes: false,
                multiline: true,
            },
            StrRule {
                open: "\"",
                close: "\"",
                escapes: true,
                multiline: false,
            },
        ],
        char_literals: true,
        keywords: &[
            "NULL",
            "alignas",
            "alignof",
            "and",
            "asm",
            "auto",
            "bool",
            "break",
            "case",
            "catch",
            "char",
            "class",
            "co_await",
            "co_return",
            "co_yield",
            "concept",
            "const",
            "consteval",
            "constexpr",
            "constinit",
            "continue",
            "decltype",
            "default",
            "delete",
            "do",
            "double",
            "else",
            "enum",
            "explicit",
            "export",
            "extern",
            "false",
            "final",
            "float",
            "for",
            "friend",
            "goto",
            "if",
            "inline",
            "int",
            "long",
            "mutable",
            "namespace",
            "new",
            "noexcept",
            "not",
            "nullptr",
            "operator",
            "or",
            "override",
            "private",
            "protected",
            "public",
            "register",
            "requires",
            "restrict",
            "return",
            "short",
            "signed",
            "sizeof",
            "static",
            "static_assert",
            "struct",
            "switch",
            "template",
            "this",
            "thread_local",
            "throw",
            "true",
            "try",
            "typedef",
            "typeid",
            "typename",
            "union",
            "unsigned",
            "using",
            "virtual",
            "void",
            "volatile",
            "while",
            "xor",
        ],
        types: &[
            "int32_t",
            "int64_t",
            "map",
            "shared_ptr",
            "size_t",
            "std",
            "string",
            "uint32_t",
            "uint64_t",
            "uint8_t",
            "unique_ptr",
            "unordered_map",
            "vector",
        ],
        caps_are_types: true,
        macro_bang: false,
        attribute_hash: false,
        preprocessor: true,
        decorator: None,
        dollar_vars: false,
        case_insensitive: false,
        keys: false,
        tags: false,
        markdown: false,
    },
    LangSpec {
        name: "C#",
        extensions: &["cs", "csx"],
        line_comments: &["//"],
        block_comments: &[("/*", "*/")],
        strings: &[
            StrRule {
                open: "@\"",
                close: "\"",
                escapes: false,
                multiline: true,
            },
            StrRule {
                open: "\"\"\"",
                close: "\"\"\"",
                escapes: false,
                multiline: true,
            },
            StrRule {
                open: "\"",
                close: "\"",
                escapes: true,
                multiline: false,
            },
        ],
        char_literals: true,
        keywords: &[
            "abstract",
            "as",
            "async",
            "await",
            "base",
            "bool",
            "break",
            "byte",
            "case",
            "catch",
            "char",
            "checked",
            "class",
            "const",
            "continue",
            "decimal",
            "default",
            "delegate",
            "do",
            "double",
            "else",
            "enum",
            "event",
            "explicit",
            "extern",
            "false",
            "finally",
            "fixed",
            "float",
            "for",
            "foreach",
            "get",
            "goto",
            "if",
            "implicit",
            "in",
            "init",
            "int",
            "interface",
            "internal",
            "is",
            "lock",
            "long",
            "namespace",
            "new",
            "null",
            "object",
            "operator",
            "out",
            "override",
            "params",
            "partial",
            "private",
            "protected",
            "public",
            "readonly",
            "record",
            "ref",
            "return",
            "sbyte",
            "sealed",
            "set",
            "short",
            "sizeof",
            "stackalloc",
            "static",
            "string",
            "struct",
            "switch",
            "this",
            "throw",
            "true",
            "try",
            "typeof",
            "uint",
            "ulong",
            "unchecked",
            "unsafe",
            "ushort",
            "using",
            "var",
            "virtual",
            "void",
            "volatile",
            "when",
            "where",
            "while",
            "yield",
        ],
        types: &[],
        caps_are_types: true,
        macro_bang: false,
        attribute_hash: false,
        preprocessor: true,
        decorator: None,
        dollar_vars: false,
        case_insensitive: false,
        keys: false,
        tags: false,
        markdown: false,
    },
    LangSpec {
        name: "Java",
        extensions: &["java"],
        line_comments: &["//"],
        block_comments: &[("/*", "*/")],
        strings: &[
            StrRule {
                open: "\"\"\"",
                close: "\"\"\"",
                escapes: false,
                multiline: true,
            },
            StrRule {
                open: "\"",
                close: "\"",
                escapes: true,
                multiline: false,
            },
        ],
        char_literals: true,
        keywords: &[
            "abstract",
            "assert",
            "boolean",
            "break",
            "byte",
            "case",
            "catch",
            "char",
            "class",
            "const",
            "continue",
            "default",
            "do",
            "double",
            "else",
            "enum",
            "extends",
            "false",
            "final",
            "finally",
            "float",
            "for",
            "if",
            "implements",
            "import",
            "instanceof",
            "int",
            "interface",
            "long",
            "native",
            "new",
            "null",
            "package",
            "private",
            "protected",
            "public",
            "record",
            "return",
            "short",
            "static",
            "strictfp",
            "super",
            "switch",
            "synchronized",
            "this",
            "throw",
            "throws",
            "transient",
            "true",
            "try",
            "var",
            "void",
            "volatile",
            "while",
            "yield",
        ],
        types: &[],
        caps_are_types: true,
        macro_bang: false,
        attribute_hash: false,
        preprocessor: false,
        decorator: Some('@'),
        dollar_vars: false,
        case_insensitive: false,
        keys: false,
        tags: false,
        markdown: false,
    },
    LangSpec {
        name: "Kotlin",
        extensions: &["kt", "kts", "gradle", "groovy"],
        line_comments: &["//"],
        block_comments: &[("/*", "*/")],
        strings: &[
            StrRule {
                open: "\"\"\"",
                close: "\"\"\"",
                escapes: false,
                multiline: true,
            },
            StrRule {
                open: "\"",
                close: "\"",
                escapes: true,
                multiline: false,
            },
        ],
        char_literals: true,
        keywords: &[
            "abstract",
            "actual",
            "annotation",
            "as",
            "break",
            "by",
            "catch",
            "class",
            "companion",
            "const",
            "constructor",
            "continue",
            "crossinline",
            "data",
            "def",
            "do",
            "else",
            "enum",
            "expect",
            "external",
            "false",
            "final",
            "finally",
            "for",
            "fun",
            "get",
            "if",
            "import",
            "in",
            "infix",
            "init",
            "inline",
            "inner",
            "interface",
            "internal",
            "is",
            "lateinit",
            "noinline",
            "null",
            "object",
            "open",
            "operator",
            "out",
            "override",
            "package",
            "private",
            "protected",
            "public",
            "reified",
            "return",
            "sealed",
            "set",
            "super",
            "suspend",
            "this",
            "throw",
            "true",
            "try",
            "typealias",
            "val",
            "var",
            "vararg",
            "when",
            "where",
            "while",
        ],
        types: &[],
        caps_are_types: true,
        macro_bang: false,
        attribute_hash: false,
        preprocessor: false,
        decorator: Some('@'),
        dollar_vars: false,
        case_insensitive: false,
        keys: false,
        tags: false,
        markdown: false,
    },
    LangSpec {
        name: "Go",
        extensions: &["go"],
        line_comments: &["//"],
        block_comments: &[("/*", "*/")],
        strings: &[
            StrRule {
                open: "`",
                close: "`",
                escapes: false,
                multiline: true,
            },
            StrRule {
                open: "\"",
                close: "\"",
                escapes: true,
                multiline: false,
            },
        ],
        char_literals: true,
        keywords: &[
            "break",
            "case",
            "chan",
            "const",
            "continue",
            "default",
            "defer",
            "else",
            "fallthrough",
            "false",
            "for",
            "func",
            "go",
            "goto",
            "if",
            "import",
            "interface",
            "iota",
            "map",
            "nil",
            "package",
            "range",
            "return",
            "select",
            "struct",
            "switch",
            "true",
            "type",
            "var",
        ],
        types: &[
            "any",
            "bool",
            "byte",
            "complex128",
            "complex64",
            "error",
            "float32",
            "float64",
            "int",
            "int16",
            "int32",
            "int64",
            "int8",
            "rune",
            "string",
            "uint",
            "uint16",
            "uint32",
            "uint64",
            "uint8",
            "uintptr",
        ],
        caps_are_types: false,
        macro_bang: false,
        attribute_hash: false,
        preprocessor: false,
        decorator: None,
        dollar_vars: false,
        case_insensitive: false,
        keys: false,
        tags: false,
        markdown: false,
    },
    LangSpec {
        name: "JavaScript",
        extensions: &["js", "mjs", "cjs", "jsx"],
        line_comments: &["//"],
        block_comments: &[("/*", "*/")],
        strings: &[
            StrRule {
                open: "`",
                close: "`",
                escapes: true,
                multiline: true,
            },
            StrRule {
                open: "\"",
                close: "\"",
                escapes: true,
                multiline: false,
            },
            StrRule {
                open: "'",
                close: "'",
                escapes: true,
                multiline: false,
            },
        ],
        char_literals: false,
        keywords: &[
            "as",
            "async",
            "await",
            "break",
            "case",
            "catch",
            "class",
            "const",
            "continue",
            "debugger",
            "default",
            "delete",
            "do",
            "else",
            "export",
            "extends",
            "false",
            "finally",
            "for",
            "from",
            "function",
            "get",
            "if",
            "import",
            "in",
            "instanceof",
            "let",
            "new",
            "null",
            "of",
            "return",
            "set",
            "static",
            "super",
            "switch",
            "this",
            "throw",
            "true",
            "try",
            "typeof",
            "undefined",
            "var",
            "void",
            "while",
            "with",
            "yield",
        ],
        types: &[],
        caps_are_types: true,
        macro_bang: false,
        attribute_hash: false,
        preprocessor: false,
        decorator: Some('@'),
        dollar_vars: true,
        case_insensitive: false,
        keys: false,
        tags: false,
        markdown: false,
    },
    LangSpec {
        name: "TypeScript",
        extensions: &["ts", "tsx", "mts", "cts"],
        line_comments: &["//"],
        block_comments: &[("/*", "*/")],
        strings: &[
            StrRule {
                open: "`",
                close: "`",
                escapes: true,
                multiline: true,
            },
            StrRule {
                open: "\"",
                close: "\"",
                escapes: true,
                multiline: false,
            },
            StrRule {
                open: "'",
                close: "'",
                escapes: true,
                multiline: false,
            },
        ],
        char_literals: false,
        keywords: &[
            "abstract",
            "any",
            "as",
            "async",
            "await",
            "boolean",
            "break",
            "case",
            "catch",
            "class",
            "const",
            "continue",
            "debugger",
            "declare",
            "default",
            "delete",
            "do",
            "else",
            "enum",
            "export",
            "extends",
            "false",
            "finally",
            "for",
            "from",
            "function",
            "get",
            "if",
            "implements",
            "import",
            "in",
            "instanceof",
            "interface",
            "keyof",
            "let",
            "namespace",
            "never",
            "new",
            "null",
            "number",
            "of",
            "private",
            "protected",
            "public",
            "readonly",
            "return",
            "satisfies",
            "set",
            "static",
            "string",
            "super",
            "switch",
            "symbol",
            "this",
            "throw",
            "true",
            "try",
            "type",
            "typeof",
            "undefined",
            "unknown",
            "var",
            "void",
            "while",
            "with",
            "yield",
        ],
        types: &[],
        caps_are_types: true,
        macro_bang: false,
        attribute_hash: false,
        preprocessor: false,
        decorator: Some('@'),
        dollar_vars: true,
        case_insensitive: false,
        keys: false,
        tags: false,
        markdown: false,
    },
    LangSpec {
        name: "Python",
        extensions: &["py", "pyi", "pyw"],
        line_comments: &["#"],
        block_comments: &[],
        strings: &[
            StrRule {
                open: "\"\"\"",
                close: "\"\"\"",
                escapes: true,
                multiline: true,
            },
            StrRule {
                open: "'''",
                close: "'''",
                escapes: true,
                multiline: true,
            },
            StrRule {
                open: "\"",
                close: "\"",
                escapes: true,
                multiline: false,
            },
            StrRule {
                open: "'",
                close: "'",
                escapes: true,
                multiline: false,
            },
        ],
        char_literals: false,
        keywords: &[
            "False", "None", "True", "and", "as", "assert", "async", "await", "break", "class",
            "continue", "def", "del", "elif", "else", "except", "finally", "for", "from", "global",
            "if", "import", "in", "is", "lambda", "match", "nonlocal", "not", "or", "pass",
            "raise", "return", "self", "try", "while", "with", "yield",
        ],
        types: &[
            "bool", "bytes", "dict", "float", "int", "list", "object", "set", "str", "tuple",
        ],
        caps_are_types: true,
        macro_bang: false,
        attribute_hash: false,
        preprocessor: false,
        decorator: Some('@'),
        dollar_vars: false,
        case_insensitive: false,
        keys: false,
        tags: false,
        markdown: false,
    },
    LangSpec {
        name: "Ruby",
        extensions: &["rb", "rake", "gemspec"],
        line_comments: &["#"],
        block_comments: &[("=begin", "=end")],
        strings: &[
            StrRule {
                open: "\"",
                close: "\"",
                escapes: true,
                multiline: false,
            },
            StrRule {
                open: "'",
                close: "'",
                escapes: true,
                multiline: false,
            },
        ],
        char_literals: false,
        keywords: &[
            "BEGIN",
            "END",
            "alias",
            "and",
            "attr_accessor",
            "attr_reader",
            "begin",
            "break",
            "case",
            "class",
            "def",
            "defined?",
            "do",
            "else",
            "elsif",
            "end",
            "ensure",
            "false",
            "for",
            "if",
            "in",
            "module",
            "next",
            "nil",
            "not",
            "or",
            "private",
            "redo",
            "require",
            "rescue",
            "retry",
            "return",
            "self",
            "super",
            "then",
            "true",
            "undef",
            "unless",
            "until",
            "when",
            "while",
            "yield",
        ],
        types: &[],
        caps_are_types: true,
        macro_bang: false,
        attribute_hash: false,
        preprocessor: false,
        decorator: None,
        dollar_vars: false,
        case_insensitive: false,
        keys: false,
        tags: false,
        markdown: false,
    },
    LangSpec {
        name: "PHP",
        extensions: &["php"],
        line_comments: &["//", "#"],
        block_comments: &[("/*", "*/")],
        strings: &[
            StrRule {
                open: "\"",
                close: "\"",
                escapes: true,
                multiline: false,
            },
            StrRule {
                open: "'",
                close: "'",
                escapes: true,
                multiline: false,
            },
        ],
        char_literals: false,
        keywords: &[
            "abstract",
            "and",
            "array",
            "as",
            "break",
            "callable",
            "case",
            "catch",
            "class",
            "clone",
            "const",
            "continue",
            "declare",
            "default",
            "do",
            "echo",
            "else",
            "elseif",
            "empty",
            "enddeclare",
            "endfor",
            "endforeach",
            "endif",
            "endswitch",
            "endwhile",
            "extends",
            "false",
            "final",
            "finally",
            "fn",
            "for",
            "foreach",
            "function",
            "global",
            "goto",
            "if",
            "implements",
            "include",
            "include_once",
            "instanceof",
            "insteadof",
            "interface",
            "isset",
            "list",
            "match",
            "namespace",
            "new",
            "null",
            "or",
            "print",
            "private",
            "protected",
            "public",
            "readonly",
            "require",
            "require_once",
            "return",
            "static",
            "switch",
            "throw",
            "trait",
            "true",
            "try",
            "unset",
            "use",
            "var",
            "while",
            "xor",
            "yield",
        ],
        types: &[],
        caps_are_types: true,
        macro_bang: false,
        attribute_hash: false,
        preprocessor: false,
        decorator: None,
        dollar_vars: true,
        case_insensitive: true,
        keys: false,
        tags: false,
        markdown: false,
    },
    LangSpec {
        name: "Shell",
        extensions: &["sh", "bash", "zsh", "fish", "ksh", "env", "bashrc", "zshrc"],
        line_comments: &["#"],
        block_comments: &[],
        strings: &[
            StrRule {
                open: "\"",
                close: "\"",
                escapes: true,
                multiline: true,
            },
            StrRule {
                open: "'",
                close: "'",
                escapes: false,
                multiline: true,
            },
        ],
        char_literals: false,
        keywords: &[
            "case", "do", "done", "echo", "elif", "else", "esac", "exit", "export", "fi", "for",
            "function", "if", "in", "local", "readonly", "return", "set", "shift", "source",
            "then", "trap", "unset", "until", "while",
        ],
        types: &[],
        caps_are_types: false,
        macro_bang: false,
        attribute_hash: false,
        preprocessor: false,
        decorator: None,
        dollar_vars: true,
        case_insensitive: false,
        keys: false,
        tags: false,
        markdown: false,
    },
    LangSpec {
        name: "PowerShell",
        extensions: &["ps1", "psm1", "psd1"],
        line_comments: &["#"],
        block_comments: &[("<#", "#>")],
        strings: &[
            StrRule {
                open: "@\"",
                close: "\"@",
                escapes: true,
                multiline: true,
            },
            StrRule {
                open: "@'",
                close: "'@",
                escapes: false,
                multiline: true,
            },
            StrRule {
                open: "\"",
                close: "\"",
                escapes: true,
                multiline: false,
            },
            StrRule {
                open: "'",
                close: "'",
                escapes: false,
                multiline: false,
            },
        ],
        char_literals: false,
        keywords: &[
            "begin",
            "break",
            "catch",
            "class",
            "continue",
            "data",
            "default",
            "do",
            "dynamicparam",
            "else",
            "elseif",
            "end",
            "enum",
            "exit",
            "filter",
            "finally",
            "for",
            "foreach",
            "from",
            "function",
            "if",
            "in",
            "param",
            "process",
            "return",
            "switch",
            "throw",
            "trap",
            "try",
            "until",
            "using",
            "while",
        ],
        types: &[],
        caps_are_types: false,
        macro_bang: false,
        attribute_hash: false,
        preprocessor: false,
        decorator: None,
        dollar_vars: true,
        case_insensitive: true,
        keys: false,
        tags: false,
        markdown: false,
    },
    LangSpec {
        name: "SQL",
        extensions: &["sql", "psql", "mysql"],
        line_comments: &["--"],
        block_comments: &[("/*", "*/")],
        strings: &[
            StrRule {
                open: "'",
                close: "'",
                escapes: true,
                multiline: false,
            },
            StrRule {
                open: "\"",
                close: "\"",
                escapes: false,
                multiline: false,
            },
        ],
        char_literals: false,
        keywords: &[
            "add",
            "all",
            "alter",
            "and",
            "as",
            "asc",
            "begin",
            "between",
            "by",
            "case",
            "check",
            "column",
            "commit",
            "constraint",
            "create",
            "cross",
            "database",
            "default",
            "delete",
            "desc",
            "distinct",
            "drop",
            "else",
            "end",
            "exists",
            "foreign",
            "from",
            "full",
            "group",
            "having",
            "if",
            "in",
            "index",
            "inner",
            "insert",
            "into",
            "is",
            "join",
            "key",
            "left",
            "like",
            "limit",
            "not",
            "null",
            "offset",
            "on",
            "or",
            "order",
            "outer",
            "primary",
            "references",
            "replace",
            "returning",
            "right",
            "rollback",
            "select",
            "set",
            "table",
            "then",
            "transaction",
            "union",
            "unique",
            "update",
            "values",
            "view",
            "when",
            "where",
            "with",
        ],
        types: &[
            "bigint",
            "bit",
            "blob",
            "boolean",
            "char",
            "date",
            "datetime",
            "decimal",
            "double",
            "float",
            "int",
            "integer",
            "json",
            "jsonb",
            "numeric",
            "real",
            "serial",
            "smallint",
            "text",
            "time",
            "timestamp",
            "uuid",
            "varchar",
        ],
        caps_are_types: false,
        macro_bang: false,
        attribute_hash: false,
        preprocessor: false,
        decorator: None,
        dollar_vars: false,
        case_insensitive: true,
        keys: false,
        tags: false,
        markdown: false,
    },
    LangSpec {
        name: "Lua",
        extensions: &["lua"],
        line_comments: &["--"],
        block_comments: &[("--[[", "]]")],
        strings: &[
            StrRule {
                open: "[[",
                close: "]]",
                escapes: false,
                multiline: true,
            },
            StrRule {
                open: "\"",
                close: "\"",
                escapes: true,
                multiline: false,
            },
            StrRule {
                open: "'",
                close: "'",
                escapes: true,
                multiline: false,
            },
        ],
        char_literals: false,
        keywords: &[
            "and", "break", "do", "else", "elseif", "end", "false", "for", "function", "goto",
            "if", "in", "local", "nil", "not", "or", "repeat", "return", "then", "true", "until",
            "while",
        ],
        types: &[],
        caps_are_types: false,
        macro_bang: false,
        attribute_hash: false,
        preprocessor: false,
        decorator: None,
        dollar_vars: false,
        case_insensitive: false,
        keys: false,
        tags: false,
        markdown: false,
    },
    LangSpec {
        name: "YAML",
        extensions: &["yml", "yaml"],
        line_comments: &["#"],
        block_comments: &[],
        strings: &[
            StrRule {
                open: "\"",
                close: "\"",
                escapes: true,
                multiline: false,
            },
            StrRule {
                open: "'",
                close: "'",
                escapes: false,
                multiline: false,
            },
        ],
        char_literals: false,
        keywords: &["false", "no", "null", "off", "on", "true", "yes"],
        types: &[],
        caps_are_types: false,
        macro_bang: false,
        attribute_hash: false,
        preprocessor: false,
        decorator: None,
        dollar_vars: false,
        case_insensitive: false,
        keys: true,
        tags: false,
        markdown: false,
    },
    LangSpec {
        name: "TOML",
        extensions: &[
            "toml",
            "lock",
            "ini",
            "cfg",
            "conf",
            "editorconfig",
            "gitconfig",
        ],
        line_comments: &["#", ";"],
        block_comments: &[],
        strings: &[
            StrRule {
                open: "\"\"\"",
                close: "\"\"\"",
                escapes: true,
                multiline: true,
            },
            StrRule {
                open: "'''",
                close: "'''",
                escapes: false,
                multiline: true,
            },
            StrRule {
                open: "\"",
                close: "\"",
                escapes: true,
                multiline: false,
            },
            StrRule {
                open: "'",
                close: "'",
                escapes: false,
                multiline: false,
            },
        ],
        char_literals: false,
        keywords: &["false", "true"],
        types: &[],
        caps_are_types: false,
        macro_bang: false,
        attribute_hash: false,
        preprocessor: false,
        decorator: None,
        dollar_vars: false,
        case_insensitive: false,
        keys: true,
        tags: false,
        markdown: false,
    },
    LangSpec {
        name: "JSON",
        extensions: &["json", "jsonc", "json5", "geojson", "webmanifest", "arb"],
        line_comments: &["//"],
        block_comments: &[("/*", "*/")],
        strings: &[StrRule {
            open: "\"",
            close: "\"",
            escapes: true,
            multiline: false,
        }],
        char_literals: false,
        keywords: &["false", "null", "true"],
        types: &[],
        caps_are_types: false,
        macro_bang: false,
        attribute_hash: false,
        preprocessor: false,
        decorator: None,
        dollar_vars: false,
        case_insensitive: false,
        keys: true,
        tags: false,
        markdown: false,
    },
    LangSpec {
        name: "Markup",
        extensions: &[
            "html", "htm", "xml", "svg", "vue", "svelte", "xaml", "csproj", "props", "targets",
            "plist", "xhtml", "resx",
        ],
        line_comments: &[],
        block_comments: &[("<!--", "-->")],
        strings: &[
            StrRule {
                open: "\"",
                close: "\"",
                escapes: false,
                multiline: false,
            },
            StrRule {
                open: "'",
                close: "'",
                escapes: false,
                multiline: false,
            },
        ],
        char_literals: false,
        keywords: &[],
        types: &[],
        caps_are_types: false,
        macro_bang: false,
        attribute_hash: false,
        preprocessor: false,
        decorator: None,
        dollar_vars: false,
        case_insensitive: false,
        keys: false,
        tags: true,
        markdown: false,
    },
    LangSpec {
        name: "CSS",
        extensions: &["css", "scss", "sass", "less"],
        line_comments: &["//"],
        block_comments: &[("/*", "*/")],
        strings: &[
            StrRule {
                open: "\"",
                close: "\"",
                escapes: true,
                multiline: false,
            },
            StrRule {
                open: "'",
                close: "'",
                escapes: true,
                multiline: false,
            },
        ],
        char_literals: false,
        keywords: &["!important", "and", "from", "not", "only", "to"],
        types: &[],
        caps_are_types: false,
        macro_bang: false,
        attribute_hash: false,
        preprocessor: false,
        decorator: Some('@'),
        dollar_vars: false,
        case_insensitive: false,
        keys: false,
        tags: false,
        markdown: false,
    },
    LangSpec {
        name: "Dart",
        extensions: &["dart"],
        line_comments: &["//"],
        block_comments: &[("/*", "*/")],
        strings: &[
            StrRule {
                open: "\"\"\"",
                close: "\"\"\"",
                escapes: true,
                multiline: true,
            },
            StrRule {
                open: "'''",
                close: "'''",
                escapes: true,
                multiline: true,
            },
            StrRule {
                open: "\"",
                close: "\"",
                escapes: true,
                multiline: false,
            },
            StrRule {
                open: "'",
                close: "'",
                escapes: true,
                multiline: false,
            },
        ],
        char_literals: false,
        keywords: &[
            "abstract",
            "as",
            "assert",
            "async",
            "await",
            "break",
            "case",
            "catch",
            "class",
            "const",
            "continue",
            "covariant",
            "default",
            "deferred",
            "do",
            "dynamic",
            "else",
            "enum",
            "export",
            "extends",
            "extension",
            "external",
            "factory",
            "false",
            "final",
            "finally",
            "for",
            "get",
            "hide",
            "if",
            "implements",
            "import",
            "in",
            "interface",
            "is",
            "late",
            "library",
            "mixin",
            "new",
            "null",
            "on",
            "operator",
            "part",
            "required",
            "rethrow",
            "return",
            "sealed",
            "set",
            "show",
            "static",
            "super",
            "switch",
            "sync",
            "this",
            "throw",
            "true",
            "try",
            "typedef",
            "var",
            "void",
            "when",
            "while",
            "with",
            "yield",
        ],
        types: &[
            "Future", "List", "Map", "Set", "Stream", "String", "Widget", "bool", "double", "int",
            "num",
        ],
        caps_are_types: true,
        macro_bang: false,
        attribute_hash: false,
        preprocessor: false,
        decorator: Some('@'),
        dollar_vars: true,
        case_insensitive: false,
        keys: false,
        tags: false,
        markdown: false,
    },
    LangSpec {
        name: "Swift",
        extensions: &["swift"],
        line_comments: &["//"],
        block_comments: &[("/*", "*/")],
        strings: &[
            StrRule {
                open: "\"\"\"",
                close: "\"\"\"",
                escapes: true,
                multiline: true,
            },
            StrRule {
                open: "\"",
                close: "\"",
                escapes: true,
                multiline: false,
            },
        ],
        char_literals: false,
        keywords: &[
            "Any",
            "Self",
            "as",
            "associatedtype",
            "async",
            "await",
            "break",
            "case",
            "catch",
            "class",
            "continue",
            "default",
            "defer",
            "deinit",
            "do",
            "else",
            "enum",
            "extension",
            "fallthrough",
            "false",
            "fileprivate",
            "for",
            "func",
            "guard",
            "if",
            "import",
            "in",
            "init",
            "inout",
            "internal",
            "is",
            "let",
            "nil",
            "open",
            "operator",
            "private",
            "protocol",
            "public",
            "repeat",
            "rethrows",
            "return",
            "self",
            "some",
            "static",
            "struct",
            "subscript",
            "super",
            "switch",
            "throw",
            "throws",
            "true",
            "try",
            "typealias",
            "var",
            "where",
            "while",
        ],
        types: &[],
        caps_are_types: true,
        macro_bang: false,
        attribute_hash: false,
        preprocessor: false,
        decorator: Some('@'),
        dollar_vars: false,
        case_insensitive: false,
        keys: false,
        tags: false,
        markdown: false,
    },
    LangSpec {
        name: "Markdown",
        extensions: &["md", "markdown", "mdx"],
        line_comments: &[],
        block_comments: &[("<!--", "-->")],
        strings: &[
            StrRule {
                open: "```",
                close: "```",
                escapes: false,
                multiline: true,
            },
            StrRule {
                open: "`",
                close: "`",
                escapes: false,
                multiline: false,
            },
        ],
        char_literals: false,
        keywords: &[],
        types: &[],
        caps_are_types: false,
        macro_bang: false,
        attribute_hash: false,
        preprocessor: false,
        decorator: None,
        dollar_vars: false,
        case_insensitive: false,
        keys: false,
        tags: false,
        markdown: true,
    },
];

/// Lexer state carried from one line to the next.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum LexState {
    #[default]
    Normal,
    /// Inside block comment `block_comments[i]`.
    Block(u8),
    /// Inside multi-line string `strings[i]`.
    Str(u8),
}

/// The language of a repository path, by file name or extension.
pub fn language_for_path(path: &str) -> Option<&'static LangSpec> {
    let file = path.rsplit(['/', '\\']).next()?.to_ascii_lowercase();
    let by_name = match file.as_str() {
        "dockerfile" | "makefile" | "gnumakefile" | ".gitignore" | ".gitattributes"
        | ".dockerignore" | ".npmrc" => Some("sh"),
        "cmakelists.txt" => Some("cmake"),
        _ => None,
    };
    let ext = match by_name {
        Some(e) => e,
        None => file.rsplit_once('.').map(|(_, e)| e)?,
    };
    LANGUAGES.iter().find(|l| l.extensions.contains(&ext))
}

fn is_ident_start(c: u8, spec: &LangSpec) -> bool {
    c.is_ascii_alphabetic() || c == b'_' || c >= 0x80 || (spec.dollar_vars && c == b'$')
}

fn is_ident_char(c: u8, spec: &LangSpec) -> bool {
    c.is_ascii_alphanumeric()
        || c == b'_'
        || c >= 0x80
        || ((spec.name == "CSS" || spec.tags) && c == b'-')
        || (spec.tags && (c == b':' || c == b'.'))
}

fn lookup(list: &[&str], word: &str, case_insensitive: bool) -> bool {
    if case_insensitive && word.bytes().any(|c| c.is_ascii_uppercase()) {
        let lower = word.to_ascii_lowercase();
        list.binary_search(&lower.as_str()).is_ok()
    } else {
        list.binary_search(&word).is_ok()
    }
}

/// End (exclusive) of the string that starts its body at `from`, or `None` at end of line.
fn scan_close(b: &[u8], from: usize, rule: &StrRule) -> Option<usize> {
    let close = rule.close.as_bytes();
    let mut j = from;
    while j < b.len() {
        if rule.escapes && b[j] == b'\\' {
            j += 2;
            continue;
        }
        if b[j..].starts_with(close) {
            return Some(j + close.len());
        }
        j += 1;
    }
    None
}

fn find_bytes(b: &[u8], from: usize, needle: &[u8]) -> Option<usize> {
    if from > b.len() {
        return None;
    }
    b[from..]
        .windows(needle.len())
        .position(|w| w == needle)
        .map(|p| from + p)
}

fn next_non_space(b: &[u8], from: usize) -> Option<u8> {
    b.get(from..)?.iter().copied().find(|c| *c != b' ')
}

fn char_len(line: &str, i: usize) -> usize {
    line.get(i..)
        .and_then(|s| s.chars().next())
        .map_or(1, char::len_utf8)
}

struct Out<'a> {
    spans: &'a mut Vec<SyntaxSpan>,
}

impl Out<'_> {
    fn push(&mut self, start: usize, end: usize, kind: SyntaxKind) {
        if end > start {
            self.spans.push(SyntaxSpan {
                start: u32::try_from(start).unwrap_or(u32::MAX),
                end: u32::try_from(end).unwrap_or(u32::MAX),
                kind,
            });
        }
    }
}

/// Appends the spans of `line` to `out` (byte offsets into `line`) and updates `state`.
pub fn highlight_line(
    spec: &LangSpec,
    line: &str,
    state: &mut LexState,
    out: &mut Vec<SyntaxSpan>,
) {
    let b = line.as_bytes();
    let n = b.len();
    let mut out = Out { spans: out };
    let mut i = 0usize;

    match *state {
        LexState::Normal => {}
        LexState::Block(k) => {
            let close = spec.block_comments[usize::from(k)].1.as_bytes();
            match find_bytes(b, 0, close) {
                Some(e) => {
                    out.push(0, e + close.len(), SyntaxKind::Comment);
                    i = e + close.len();
                    *state = LexState::Normal;
                }
                None => {
                    out.push(0, n, SyntaxKind::Comment);
                    return;
                }
            }
        }
        LexState::Str(k) => match scan_close(b, 0, &spec.strings[usize::from(k)]) {
            Some(e) => {
                out.push(0, e, SyntaxKind::String);
                i = e;
                *state = LexState::Normal;
            }
            None => {
                out.push(0, n, SyntaxKind::String);
                return;
            }
        },
    }

    let first = b.iter().position(|c| !c.is_ascii_whitespace()).unwrap_or(n);
    if i == 0 && first < n {
        if spec.markdown && b[first] == b'#' {
            out.push(first, n, SyntaxKind::Keyword);
            return;
        }
        if spec.preprocessor && b[first] == b'#' {
            out.push(first, n, SyntaxKind::Macro);
            return;
        }
    }

    let mut in_tag = false;
    let mut after_lt = false;

    'outer: while i < n {
        let c = b[i];
        if c.is_ascii_whitespace() {
            i += 1;
            continue;
        }
        let rest = &b[i..];

        for (k, (open, close)) in spec.block_comments.iter().enumerate() {
            if rest.starts_with(open.as_bytes()) {
                match find_bytes(b, i + open.len(), close.as_bytes()) {
                    Some(e) => {
                        out.push(i, e + close.len(), SyntaxKind::Comment);
                        i = e + close.len();
                        continue 'outer;
                    }
                    None => {
                        out.push(i, n, SyntaxKind::Comment);
                        *state = LexState::Block(u8::try_from(k).unwrap_or(0));
                        return;
                    }
                }
            }
        }
        for p in spec.line_comments {
            if rest.starts_with(p.as_bytes()) {
                out.push(i, n, SyntaxKind::Comment);
                return;
            }
        }
        if !spec.tags || in_tag {
            for (k, rule) in spec.strings.iter().enumerate() {
                if rest.starts_with(rule.open.as_bytes()) {
                    let start = i;
                    match scan_close(b, i + rule.open.len(), rule) {
                        Some(e) => {
                            let is_key =
                                spec.keys && next_non_space(b, e).is_some_and(|c| c == b':');
                            let kind = if is_key {
                                SyntaxKind::Variable
                            } else {
                                SyntaxKind::String
                            };
                            out.push(start, e, kind);
                            i = e;
                            continue 'outer;
                        }
                        None => {
                            out.push(start, n, SyntaxKind::String);
                            if rule.multiline {
                                *state = LexState::Str(u8::try_from(k).unwrap_or(0));
                            }
                            return;
                        }
                    }
                }
            }
        }
        if spec.char_literals && c == b'\'' {
            // 'x', '\n', '\'', '\u{1F600}'; anything else (a Rust lifetime) stays plain.
            let close = if b.get(i + 1) == Some(&b'\\') {
                let window = (i + 12).min(n);
                b.get(i + 3..window)
                    .and_then(|w| w.iter().position(|x| *x == b'\''))
                    .map(|p| i + 3 + p)
            } else {
                let after = i + 1 + char_len(line, i + 1);
                (i + 1 < n && b.get(after) == Some(&b'\'')).then_some(after)
            };
            match close {
                Some(e) => {
                    out.push(i, e + 1, SyntaxKind::String);
                    i = e + 1;
                }
                None => i += 1,
            }
            continue;
        }
        if c.is_ascii_digit() {
            let start = i;
            while i < n
                && (b[i].is_ascii_alphanumeric()
                    || b[i] == b'_'
                    || (b[i] == b'.' && b.get(i + 1).is_some_and(u8::is_ascii_digit)))
            {
                i += 1;
            }
            out.push(start, i, SyntaxKind::Number);
            continue;
        }
        if spec.attribute_hash && c == b'#' && (rest.starts_with(b"#[") || rest.starts_with(b"#!["))
        {
            let mut depth = 0i32;
            let start = i;
            while i < n {
                match b[i] {
                    b'[' => depth += 1,
                    b']' => {
                        depth -= 1;
                        if depth == 0 {
                            i += 1;
                            break;
                        }
                    }
                    _ => {}
                }
                i += 1;
            }
            out.push(start, i, SyntaxKind::Macro);
            continue;
        }
        if spec.decorator.is_some_and(|d| char::from(c) == d)
            && b.get(i + 1).is_some_and(|n1| is_ident_start(*n1, spec))
        {
            let start = i;
            i += 1;
            while i < n && (is_ident_char(b[i], spec) || b[i] == b'.' || b[i] == b'-') {
                i += 1;
            }
            out.push(start, i, SyntaxKind::Macro);
            continue;
        }
        if spec.tags {
            if c == b'<' {
                in_tag = true;
                after_lt = true;
                i += 1;
                if b.get(i) == Some(&b'/') {
                    i += 1;
                }
                continue;
            }
            if c == b'>' {
                in_tag = false;
                after_lt = false;
                i += 1;
                continue;
            }
        }
        if is_ident_start(c, spec) {
            let start = i;
            i += 1;
            while i < n && is_ident_char(b[i], spec) {
                i += 1;
            }
            // Ruby-style `defined?` and friends are not worth a special case.
            let word = line.get(start..i).unwrap_or("");
            let next = next_non_space(b, i);
            let kind = if spec.tags {
                if !in_tag {
                    None
                } else if after_lt {
                    after_lt = false;
                    Some(SyntaxKind::Keyword)
                } else {
                    Some(SyntaxKind::Variable)
                }
            } else if spec.dollar_vars && c == b'$' {
                Some(SyntaxKind::Variable)
            } else if spec.macro_bang && b.get(i) == Some(&b'!') && b.get(i + 1) != Some(&b'=') {
                i += 1;
                Some(SyntaxKind::Macro)
            } else if lookup(spec.keywords, word, spec.case_insensitive) {
                Some(SyntaxKind::Keyword)
            } else if lookup(spec.types, word, spec.case_insensitive) {
                Some(SyntaxKind::Type)
            } else if spec.keys && (next == Some(b':') || (next == Some(b'=') && start == first)) {
                Some(SyntaxKind::Variable)
            } else if next == Some(b'(') {
                Some(SyntaxKind::Function)
            } else if spec.caps_are_types
                && c.is_ascii_uppercase()
                && word.bytes().any(|x| x.is_ascii_lowercase())
            {
                Some(SyntaxKind::Type)
            } else {
                None
            };
            if let Some(kind) = kind {
                out.push(start, i, kind);
            }
            continue;
        }
        i += char_len(line, i);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kinds(path: &str, lines: &[&str]) -> Vec<Vec<(String, SyntaxKind)>> {
        let spec = language_for_path(path).expect("language");
        let mut state = LexState::Normal;
        lines
            .iter()
            .map(|l| {
                let mut spans = Vec::new();
                highlight_line(spec, l, &mut state, &mut spans);
                spans
                    .iter()
                    .map(|s| (l[s.start as usize..s.end as usize].to_string(), s.kind))
                    .collect()
            })
            .collect()
    }

    fn has(v: &[(String, SyntaxKind)], text: &str, kind: SyntaxKind) -> bool {
        v.iter().any(|(t, k)| t == text && *k == kind)
    }

    #[test]
    fn tables_are_sorted_for_binary_search() {
        for l in LANGUAGES {
            for list in [l.keywords, l.types] {
                let mut sorted = list.to_vec();
                sorted.sort_unstable();
                sorted.dedup();
                assert_eq!(list, sorted.as_slice(), "{} table not sorted", l.name);
            }
        }
    }

    #[test]
    fn rust_tokens() {
        let r = kinds(
            "src/main.rs",
            &[
                "#[derive(Debug)] pub fn run(x: u32) -> Vec<String> { println!(\"hi {x}\"); 42 }",
                "let c = 'a'; fn f<'a>(s: &'a str) {} // done",
            ],
        );
        assert!(has(&r[0], "#[derive(Debug)]", SyntaxKind::Macro));
        assert!(has(&r[0], "pub", SyntaxKind::Keyword));
        assert!(has(&r[0], "run", SyntaxKind::Function));
        assert!(has(&r[0], "u32", SyntaxKind::Type));
        assert!(has(&r[0], "String", SyntaxKind::Type));
        assert!(has(&r[0], "println!", SyntaxKind::Macro));
        assert!(has(&r[0], "\"hi {x}\"", SyntaxKind::String));
        assert!(has(&r[0], "42", SyntaxKind::Number));
        assert!(has(&r[1], "'a'", SyntaxKind::String));
        assert!(
            !r[1].iter().any(|(t, _)| t == "'a>(s: &'"),
            "lifetime is not a string"
        );
        assert!(has(&r[1], "// done", SyntaxKind::Comment));
    }

    #[test]
    fn block_comment_and_multiline_string_carry_over() {
        let r = kinds(
            "a.py",
            &["x = \"\"\"start", "middle", "end\"\"\" + 1", "# c"],
        );
        assert!(has(&r[1], "middle", SyntaxKind::String));
        assert!(has(&r[2], "end\"\"\"", SyntaxKind::String));
        assert!(has(&r[2], "1", SyntaxKind::Number));
        let c = kinds("a.ts", &["/* open", " still */ const x = 1;"]);
        assert!(has(&c[1], " still */", SyntaxKind::Comment));
        assert!(has(&c[1], "const", SyntaxKind::Keyword));
    }

    #[test]
    fn config_keys_and_markup() {
        let j = kinds("package.json", &[r#"  "name": "x", "n": 1, "ok": true"#]);
        assert!(has(&j[0], "\"name\"", SyntaxKind::Variable));
        assert!(has(&j[0], "\"x\"", SyntaxKind::String));
        assert!(has(&j[0], "true", SyntaxKind::Keyword));
        let y = kinds("ci.yml", &["jobs:  # comment"]);
        assert!(has(&y[0], "jobs", SyntaxKind::Variable));
        assert!(has(&y[0], "# comment", SyntaxKind::Comment));
        let h = kinds("index.html", &[r#"<div class="a">don't</div>"#]);
        assert!(has(&h[0], "div", SyntaxKind::Keyword));
        assert!(has(&h[0], "class", SyntaxKind::Variable));
        assert!(has(&h[0], "\"a\"", SyntaxKind::String));
        assert!(
            !h[0].iter().any(|(t, _)| t.starts_with("'t")),
            "text is not a string"
        );
    }

    #[test]
    fn case_insensitive_sql_and_unicode_is_safe() {
        let s = kinds("q.sql", &["SELECT tên FROM bảng WHERE id = 1 -- ghi chú"]);
        assert!(has(&s[0], "SELECT", SyntaxKind::Keyword));
        assert!(has(&s[0], "FROM", SyntaxKind::Keyword));
        assert!(has(&s[0], "-- ghi chú", SyntaxKind::Comment));
        // Must not panic on any char boundary.
        kinds("x.rs", &["let s = \"日本語 \\\"q\\\"\"; 'é' ü€ 🎉"]);
    }

    /// Throughput check; run with `cargo test --release -- --ignored --nocapture`.
    #[test]
    #[ignore = "timing, release only"]
    fn throughput() {
        let sample = [
            "    /// Docs for the thing, with `code` and \"quotes\".",
            "    pub fn parse_item(&mut self, input: &str) -> Result<Vec<Token>, Error> {",
            "        let mut out = Vec::with_capacity(input.len() / 4 + 16); // guess",
            "        for (i, ch) in input.char_indices() { if ch == '\\n' { out.push(Token::Nl(i)); } }",
            "        println!(\"done {} tokens in {:?}\", out.len(), t0.elapsed());",
        ];
        let spec = language_for_path("x.rs").expect("rust");
        let lines: Vec<&str> = sample.iter().copied().cycle().take(200_000).collect();
        let bytes: usize = lines.iter().map(|l| l.len()).sum();
        let t0 = std::time::Instant::now();
        let mut state = LexState::Normal;
        let mut spans = Vec::new();
        for l in &lines {
            spans.clear();
            highlight_line(spec, l, &mut state, &mut spans);
        }
        let secs = t0.elapsed().as_secs_f64();
        println!(
            "lexed {} lines / {:.1} MB in {:.1} ms = {:.0} MB/s",
            lines.len(),
            bytes as f64 / 1e6,
            secs * 1e3,
            bytes as f64 / 1e6 / secs
        );
    }

    #[test]
    fn unknown_extension_has_no_language() {
        assert!(language_for_path("photo.png").is_none());
        assert!(language_for_path("Dockerfile").is_some());
        assert!(language_for_path("dir.v2/README").is_none());
    }
}
