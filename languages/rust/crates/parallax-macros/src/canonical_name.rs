/// A member's canonical name from its Rust name: each underscore is removed
/// and the character after it capitalized.
pub(crate) fn canonical_name(rust_name: &str) -> String {
    rust_name
        .split('_')
        .enumerate()
        .flat_map(|(position, part)| {
            let mut characters = part.chars();
            let first = characters.next().map(|first| {
                if position == 0 {
                    first
                } else {
                    first.to_ascii_uppercase()
                }
            });
            first.into_iter().chain(characters)
        })
        .collect()
}

/// The variant a snake-case word names: `read_only` is `ReadOnly`.
pub(crate) fn variant_name(word: &str) -> String {
    canonical_name(&format!("_{word}"))
}

#[cfg(test)]
mod tests;
