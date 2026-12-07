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
mod tests;
