//! Canonical source language names shared by the editor, previews and highlighter.

const LANGUAGES: &[(&str, &[&str])] = &[
    ("rust", &["rs"]),
    ("javascript", &["js", "jsx", "mjs", "cjs"]),
    ("typescript", &["ts", "mts", "cts"]),
    ("tsx", &[]),
    ("python", &["py", "pyi"]),
    ("go", &[]),
    ("java", &[]),
    ("c", &["h"]),
    ("cpp", &["cc", "cxx", "hh", "hpp", "hxx"]),
    ("csharp", &["cs"]),
    ("swift", &[]),
    ("bash", &["shell", "sh", "zsh"]),
    ("ruby", &["rb"]),
    ("elixir", &["ex", "exs"]),
    ("scala", &["sbt"]),
    ("zig", &[]),
    ("json", &["jsonc"]),
    ("yaml", &["yml"]),
    ("toml", &[]),
    ("markdown", &["md", "mkd", "mdown"]),
    ("html", &["htm"]),
    ("xml", &[]),
    ("svg", &[]),
    ("css", &["scss"]),
    ("sql", &[]),
    ("graphql", &["gql"]),
    ("proto", &[]),
    ("cmake", &[]),
    ("make", &["mk"]),
    ("diff", &["patch"]),
];

pub fn from_alias(alias: &str) -> Option<&'static str> {
    // Limit metadata work before trimming or comparing an untrusted fence label.
    if alias.len() > 32 || !alias.is_ascii() {
        return None;
    }
    let alias = alias.trim_ascii();
    LANGUAGES.iter().find_map(|&(language, aliases)| {
        (language.eq_ignore_ascii_case(alias)
            || aliases
                .iter()
                .any(|known| known.eq_ignore_ascii_case(alias)))
        .then_some(language)
    })
}

pub fn from_path(path: &str) -> Option<&'static str> {
    let name = path.rsplit(['/', '\\']).next()?;
    if let Some(language) = [
        ("cmake", &["cmakelists.txt"][..]),
        ("make", &["makefile", "gnumakefile"][..]),
        ("ruby", &["gemfile", "rakefile"][..]),
        (
            "bash",
            &[".bashrc", ".bash_profile", ".zshrc", ".zprofile"][..],
        ),
    ]
    .into_iter()
    .find_map(|(language, names)| {
        names
            .iter()
            .any(|known| known.eq_ignore_ascii_case(name))
            .then_some(language)
    }) {
        return Some(language);
    }
    let suffix = std::path::Path::new(name).extension()?.to_str()?;
    // Filenames with a trailing space have a different extension from the
    // corresponding fence label.
    if suffix != suffix.trim_ascii() {
        return None;
    }
    from_alias(suffix)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths_and_fence_aliases_resolve_to_the_same_language() {
        assert_eq!(from_path(r"src\Module.PYI"), from_alias("python"));
        assert_eq!(from_path("src/view.TSX"), Some("tsx"));
        assert_eq!(from_path("project/Makefile"), Some("make"));
        assert_eq!(from_path("home/.zshrc"), Some("bash"));
        assert_eq!(from_path("project/README.md "), None);
        assert_eq!(from_alias("python linenos"), None);
    }
}
