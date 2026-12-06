//! The `crate::` paths a source file spells, read from its Rust tokens.
//!
//! Only that spelling is read: a path through `self::` or `super::`, and one a
//! macro builds (`$crate::`), stay ungraded, as the binding's `ordinary`
//! policy states. Comments and literals hold no path.

use proc_macro2::{Delimiter, LexError, Spacing, TokenStream, TokenTree};

/// One `crate::` path: the 1-based line it starts on and its segments after
/// `crate`, none for a glob of the crate root. A use tree's group yields one
/// path per leaf.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct CratePath {
    pub(crate) line: usize,
    pub(crate) segments: Vec<String>,
}

fn is_punct(token: Option<&TokenTree>, wanted: char) -> bool {
    matches!(token, Some(TokenTree::Punct(punct)) if punct.as_char() == wanted)
}

/// Whether `tokens` starts with `::`.
fn starts_with_separator(tokens: &[TokenTree]) -> bool {
    matches!(tokens.first(), Some(TokenTree::Punct(punct)) if punct.as_char() == ':' && punct.spacing() == Spacing::Joint)
        && is_punct(tokens.get(1), ':')
}

/// The leaf paths of the use tree or path `tokens` start after `prefix::`.
fn tree(tokens: &[TokenTree], prefix: &[String]) -> Vec<Vec<String>> {
    match tokens {
        [TokenTree::Group(group), ..] if group.delimiter() == Delimiter::Brace => {
            let members: Vec<TokenTree> = group.stream().into_iter().collect();
            members
                .split(|token| is_punct(Some(token), ','))
                .filter(|member| !member.is_empty())
                .flat_map(|member| tree(member, prefix))
                .collect()
        }
        [TokenTree::Ident(name), ..] if name == "self" => vec![prefix.to_vec()],
        [TokenTree::Ident(name), rest @ ..] => {
            let name = name.to_string();
            let segment = name.strip_prefix("r#").unwrap_or(&name).to_owned();
            let path: Vec<String> = prefix.iter().cloned().chain([segment]).collect();
            if starts_with_separator(rest) {
                tree(&rest[2..], &path)
            } else {
                vec![path]
            }
        }
        _ => vec![prefix.to_vec()],
    }
}

fn paths_in(stream: TokenStream) -> Vec<CratePath> {
    let tokens: Vec<TokenTree> = stream.into_iter().collect();
    tokens
        .iter()
        .enumerate()
        .flat_map(|(index, token)| match token {
            TokenTree::Group(group) => paths_in(group.stream()),
            TokenTree::Ident(name)
                if name == "crate"
                    && !is_punct(
                        index.checked_sub(1).and_then(|before| tokens.get(before)),
                        '$',
                    )
                    && starts_with_separator(&tokens[index + 1..]) =>
            {
                let line = name.span().start().line;
                tree(&tokens[index + 3..], &[])
                    .into_iter()
                    .map(|segments| CratePath { line, segments })
                    .collect()
            }
            _ => Vec::new(),
        })
        .collect()
}

/// Every `crate::` path `text` spells, or why `text` is no Rust tokens.
pub(crate) fn crate_paths(text: &str) -> Result<Vec<CratePath>, LexError> {
    text.parse().map(paths_in)
}

#[cfg(test)]
mod tests {
    use super::crate_paths;

    fn paths(text: &str) -> Vec<String> {
        crate_paths(text)
            .expect("Rust tokens")
            .into_iter()
            .map(|path| format!("{}:{}", path.line, path.segments.join("::")))
            .collect()
    }

    #[test]
    fn reads_a_plain_path_in_an_import_or_an_expression() {
        assert_eq!(
            paths("use crate::sql::render;\nlet x = crate::unit_work::Plan::new();"),
            ["1:sql::render", "2:unit_work::Plan::new"]
        );
    }

    #[test]
    fn reads_each_leaf_of_a_use_tree() {
        assert_eq!(
            paths("use crate::{sql::{self, render::Statement}, unit_work, edit::*};"),
            ["1:sql", "1:sql::render::Statement", "1:unit_work", "1:edit"]
        );
    }

    #[test]
    fn reads_a_tree_spread_across_lines_from_its_first_line() {
        assert_eq!(paths("use crate::{\n    sql,\n};"), ["1:sql"]);
    }

    #[test]
    fn an_alias_ends_its_subtree() {
        assert_eq!(
            paths("use crate::{sql as q, edit};\nuse crate::wire as w;"),
            ["1:sql", "1:edit", "2:wire"]
        );
    }

    #[test]
    fn reads_a_glob_of_the_crate_root_as_the_root() {
        assert_eq!(paths("use crate::*;\nuse crate::{*};"), ["1:", "2:"]);
    }

    #[test]
    fn a_double_slash_inside_a_string_starts_no_comment() {
        assert_eq!(
            paths(
                "connect(\"postgres://host\", crate::config::DEFAULT);\nlet u = \"a\"; // crate::x"
            ),
            ["1:config::DEFAULT"]
        );
    }

    #[test]
    fn literals_and_comments_hold_no_path_whatever_quotes_they_hold() {
        assert_eq!(
            paths(concat!(
                "let quote = '\"'; // See crate::wire::Codec.\n",
                "let url = \"a\\\"//b\"; let x = crate::config::X;\n",
                "let s = r#\"crate::sql \" // \"#; /* crate::edit /* nested */ */\n",
                "fn f<'a>(x: &'a str) -> char { 'c' }",
            )),
            ["2:config::X"]
        );
    }

    #[test]
    fn reads_the_path_rust_reads_through_spacing_comments_and_raw_names() {
        assert_eq!(
            paths("use crate :: sql;\nuse crate::/* why */edit;\nuse crate::r#type::Kind;"),
            ["1:sql", "2:edit", "3:type::Kind"]
        );
    }

    #[test]
    fn leaves_relative_macro_built_and_commented_paths_ungraded() {
        assert_eq!(
            paths(
                "use self::sql;\nuse super::edit;\nlet p = $crate::sql::x;\n// crate::sql\n/// [crate::sql]\nlet q = mycrate::sql;"
            ),
            Vec::<String>::new()
        );
    }
}
