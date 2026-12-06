//! The `crate::` paths a source file spells, read from its text.
//!
//! Only that spelling is read: a path through `self::` or `super::`, one a
//! macro builds (`$crate::`), and anything inside a `//` comment stay
//! ungraded, as the binding's `ordinary` policy states. The text is read as
//! rustfmt leaves it, so `crate :: x` is no spelling it expects.

use std::iter::Peekable;
use std::str::CharIndices;

/// One `crate::` path: the 1-based line it starts on and its segments after
/// `crate`, none for a glob of the crate root. A use tree's group yields one
/// path per leaf.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct CratePath {
    pub(crate) line: usize,
    pub(crate) segments: Vec<String>,
}

#[derive(Debug, PartialEq, Eq)]
enum Token {
    Identifier(String),
    PathSeparator,
    Open,
    Close,
    Comma,
    Glob,
    Other,
}

/// Tokens of the text after one `crate::`, read only as far as the path needs.
struct Tokens<'t> {
    characters: Peekable<CharIndices<'t>>,
    text: &'t str,
}

impl Tokens<'_> {
    fn next_token(&mut self) -> Option<Token> {
        while self
            .characters
            .next_if(|(_, character)| character.is_whitespace())
            .is_some()
        {}
        let (start, character) = self.characters.next()?;
        Some(match character {
            ':' if self.characters.next_if(|(_, next)| *next == ':').is_some() => {
                Token::PathSeparator
            }
            '{' => Token::Open,
            '}' => Token::Close,
            ',' => Token::Comma,
            '*' => Token::Glob,
            _ if is_identifier_character(character) => {
                let mut end = start + character.len_utf8();
                while let Some((index, next)) = self
                    .characters
                    .next_if(|(_, next)| is_identifier_character(*next))
                {
                    end = index + next.len_utf8();
                }
                Token::Identifier(self.text[start..end].to_owned())
            }
            _ => Token::Other,
        })
    }

    fn peek_is(&mut self, wanted: char) -> bool {
        while self
            .characters
            .next_if(|(_, character)| character.is_whitespace())
            .is_some()
        {}
        self.characters
            .peek()
            .is_some_and(|(_, character)| *character == wanted)
    }
}

fn is_identifier_character(character: char) -> bool {
    character.is_alphanumeric() || character == '_'
}

/// The leaf paths of the use tree or path starting after `prefix::`.
fn tree(tokens: &mut Tokens<'_>, prefix: &[String]) -> Vec<Vec<String>> {
    match tokens.next_token() {
        Some(Token::Open) => group(tokens, prefix),
        Some(Token::Identifier(name)) if name == "self" => vec![prefix.to_vec()],
        Some(Token::Identifier(name)) => {
            let path: Vec<String> = prefix.iter().cloned().chain([name]).collect();
            if tokens.peek_is(':') && tokens.next_token() == Some(Token::PathSeparator) {
                tree(tokens, &path)
            } else {
                vec![path]
            }
        }
        _ => vec![prefix.to_vec()],
    }
}

fn group(tokens: &mut Tokens<'_>, prefix: &[String]) -> Vec<Vec<String>> {
    let mut leaves = Vec::new();
    loop {
        if tokens.peek_is('}') {
            tokens.next_token();
            return leaves;
        }
        leaves.extend(tree(tokens, prefix));
        // An alias such as `as name` runs to the end of its subtree.
        let end = std::iter::from_fn(|| tokens.next_token())
            .find(|token| matches!(token, Token::Comma | Token::Close));
        if end != Some(Token::Comma) {
            return leaves;
        }
    }
}

/// Where a line's `//` comment starts: the first `//` outside a string
/// literal on that line.
fn comment_start(line: &str) -> Option<usize> {
    line.match_indices("//")
        .map(|(index, _)| index)
        .find(|index| line[..*index].matches('"').count().is_multiple_of(2))
}

/// `text` with each `//` comment blanked, so offsets and lines still match.
fn without_line_comments(text: &str) -> String {
    text.split_inclusive('\n')
        .map(|line| match comment_start(line) {
            Some(comment) => {
                let blank: String = line[comment..]
                    .chars()
                    .map(|character| if character == '\n' { '\n' } else { ' ' })
                    .collect();
                format!("{}{blank}", &line[..comment])
            }
            None => line.to_owned(),
        })
        .collect()
}

/// Every `crate::` path `text` spells outside `//` comments.
pub(crate) fn crate_paths(text: &str) -> Vec<CratePath> {
    let code = without_line_comments(text);
    code.match_indices("crate::")
        .filter(|(start, _)| {
            code[..*start]
                .chars()
                .next_back()
                .is_none_or(|before| !is_identifier_character(before) && before != '$')
        })
        .flat_map(|(start, keyword)| {
            let line = code[..start].matches('\n').count() + 1;
            let rest = &code[start + keyword.len()..];
            let mut tokens = Tokens {
                characters: rest.char_indices().peekable(),
                text: rest,
            };
            tree(&mut tokens, &[])
                .into_iter()
                .map(move |segments| CratePath { line, segments })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::crate_paths;

    fn paths(text: &str) -> Vec<String> {
        crate_paths(text)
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
    fn leaves_relative_macro_built_and_commented_paths_ungraded() {
        assert_eq!(
            paths(
                "use self::sql;\nuse super::edit;\nlet p = $crate::sql::x;\n// crate::sql\n/// [crate::sql]\nlet q = mycrate::sql;"
            ),
            Vec::<String>::new()
        );
    }
}
