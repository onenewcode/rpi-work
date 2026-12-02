//! Tree-sitter discovers definitions from the current buffer without running project code.

use gpui_component::input::Position;
use tree_sitter_tags::{TagsConfiguration, TagsContext};

pub(super) fn language(path: &str) -> &'static str {
    let name = path.rsplit('/').next().unwrap_or(path).to_ascii_lowercase();
    match name.as_str() {
        "cmakelists.txt" => return "cmake",
        "makefile" | "gnumakefile" => return "make",
        "gemfile" | "rakefile" => return "ruby",
        _ => {}
    }
    match name
        .rsplit_once('.')
        .map(|(_, suffix)| suffix)
        .unwrap_or("")
    {
        "rs" => "rust",
        "js" | "jsx" | "mjs" | "cjs" => "javascript",
        "ts" | "mts" | "cts" => "typescript",
        "tsx" => "tsx",
        "py" | "pyi" => "python",
        "go" => "go",
        "java" => "java",
        "c" | "h" => "c",
        "cc" | "cpp" | "cxx" | "hh" | "hpp" | "hxx" => "cpp",
        "cs" => "csharp",
        "swift" => "swift",
        "sh" | "bash" | "zsh" => "bash",
        "rb" => "ruby",
        "ex" | "exs" => "elixir",
        "scala" | "sbt" => "scala",
        "zig" => "zig",
        "json" | "jsonc" => "json",
        "yaml" | "yml" => "yaml",
        "toml" => "toml",
        "md" | "markdown" => "markdown",
        "html" | "htm" => "html",
        "css" => "css",
        "sql" => "sql",
        "graphql" | "gql" => "graphql",
        "proto" => "proto",
        "cmake" => "cmake",
        "mk" => "make",
        "diff" | "patch" => "diff",
        _ => "text",
    }
}

macro_rules! grammars {
    ($($name:literal => ($grammar:path, $query:path)),* $(,)?) => {
        pub(super) fn navigable(language: &str) -> bool {
            matches!(language, $($name)|*)
        }

        fn config(language: &str) -> Option<&'static TagsConfiguration> {
            match language {
                $($name => {
                    static CONFIG: std::sync::OnceLock<Option<TagsConfiguration>> = std::sync::OnceLock::new();
                    CONFIG.get_or_init(|| TagsConfiguration::new($grammar.into(), $query, "").ok()).as_ref()
                }),*
                _ => None,
            }
        }
    };
}

// The upstream C# query includes an @module capture that Tree-sitter Tags rejects.
const CSHARP_TAGS: &str = "
    (method_declaration name: (identifier) @name) @definition.method
    (local_function_statement name: (identifier) @name) @definition.function
    (constructor_declaration name: (identifier) @name) @definition.constructor
";

grammars! {
    "rust" => (tree_sitter_rust::LANGUAGE, tree_sitter_rust::TAGS_QUERY),
    "javascript" => (tree_sitter_javascript::LANGUAGE, tree_sitter_javascript::TAGS_QUERY),
    // TypeScript's upstream query covers signatures. The JavaScript query covers bodies.
    "typescript" => (tree_sitter_typescript::LANGUAGE_TYPESCRIPT, tree_sitter_javascript::TAGS_QUERY),
    "tsx" => (tree_sitter_typescript::LANGUAGE_TSX, tree_sitter_javascript::TAGS_QUERY),
    "python" => (tree_sitter_python::LANGUAGE, tree_sitter_python::TAGS_QUERY),
    "go" => (tree_sitter_go::LANGUAGE, tree_sitter_go::TAGS_QUERY),
    "java" => (tree_sitter_java::LANGUAGE, tree_sitter_java::TAGS_QUERY),
    "c" => (tree_sitter_c::LANGUAGE, tree_sitter_c::TAGS_QUERY),
    "cpp" => (tree_sitter_cpp::LANGUAGE, tree_sitter_cpp::TAGS_QUERY),
    "csharp" => (tree_sitter_c_sharp::LANGUAGE, CSHARP_TAGS),
    "swift" => (tree_sitter_swift::LANGUAGE, tree_sitter_swift::TAGS_QUERY),
    "ruby" => (tree_sitter_ruby::LANGUAGE, tree_sitter_ruby::TAGS_QUERY),
    "elixir" => (tree_sitter_elixir::LANGUAGE, tree_sitter_elixir::TAGS_QUERY),
}

#[derive(Debug)]
pub(super) struct Symbol {
    pub name: String,
    pub position: Position,
}

pub(super) fn definitions(language: &str, text: &str) -> Vec<Symbol> {
    let Some(config) = config(language) else {
        return Vec::new();
    };
    let mut context = TagsContext::new();
    let Ok((tags, _)) = context.generate_tags(config, text.as_bytes(), None) else {
        return Vec::new();
    };
    let mut symbols = tags
        .flatten()
        .filter(|tag| {
            tag.is_definition
                && matches!(
                    config.syntax_type_name(tag.syntax_type_id),
                    "function" | "method" | "constructor"
                )
        })
        .filter_map(|tag| {
            let name_start = tag.name_range.start;
            let line_start = name_start - tag.span.start.column;
            let character = text.get(line_start..name_start)?.chars().count();
            Some(Symbol {
                name: text.get(tag.name_range)?.to_owned(),
                position: Position::new(tag.span.start.row as u32, character as u32),
            })
        })
        .collect::<Vec<_>>();
    symbols.sort_by_key(|symbol| (symbol.position.line, symbol.position.character));
    symbols.dedup_by(|a, b| a.position == b.position);
    symbols
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_navigation_grammar_finds_definitions_and_ignores_references() {
        for (path, text) in [
            ("x.rs", "// fn decoy() {}\nfn actual() { actual(); }"),
            (
                "x.jsx",
                "// function decoy() {}\nfunction actual() { actual(); }",
            ),
            (
                "x.ts",
                "// function decoy() {}\nfunction actual() { actual(); }",
            ),
            (
                "x.tsx",
                "// function decoy() {}\nfunction actual() { actual(); }",
            ),
            ("x.py", "# def decoy():\ndef actual(): actual()"),
            ("x.go", "// func decoy() {}\nfunc actual() { actual() }"),
            (
                "X.java",
                "class X { // void decoy() {}\n  void actual() { actual(); } }",
            ),
            ("x.c", "// void decoy() {}\nvoid actual(void) { actual(); }"),
            ("x.cpp", "// void decoy() {}\nvoid actual() { actual(); }"),
            (
                "X.cs",
                "class X { // void decoy() {}\n  void actual() { actual(); } }",
            ),
            ("x.swift", "// func decoy() {}\nfunc actual() { actual() }"),
            ("x.rb", "# def decoy\ndef actual; actual(); end"),
            ("x.ex", "defmodule X do\n  def actual(), do: actual()\nend"),
        ] {
            let symbols = definitions(language(path), text);
            assert_eq!(symbols.len(), 1, "{path}: {symbols:?}");
            assert_eq!(symbols[0].name, "actual");
            assert_eq!(symbols[0].position.line, 1);
        }
    }

    #[test]
    fn jump_columns_count_characters() {
        let prefix = "/* 🌿 */ fn ";
        let symbols = definitions("rust", &format!("{prefix}actual() {{}}"));
        assert_eq!(
            symbols[0].position.character as usize,
            prefix.chars().count()
        );
    }
}
