use std::sync::Arc;

/// The most of several statements' text that is kept, in bytes.
const LIMIT: usize = 4096;
const SEPARATOR: &str = "; ";
/// What follows text that is not all of it.
const CUT: &str = " ...";

/// The text of an invocation's statements: the one they share, or that of each
/// run of identical ones once, up to a limit.
pub(crate) struct QueryText {
    last: Arc<str>,
    /// Empty for as long as every statement is the same.
    joined: String,
    cut: bool,
}

impl QueryText {
    pub(crate) fn of(sql: &Arc<str>) -> Self {
        Self {
            last: Arc::clone(sql),
            joined: String::new(),
            cut: false,
        }
    }

    pub(crate) fn add(&mut self, sql: &Arc<str>) {
        if self.cut || self.last == *sql {
            return;
        }
        if self.joined.is_empty() {
            let first = std::mem::replace(&mut self.last, Arc::clone(sql));
            self.push(&first);
        }
        self.push(SEPARATOR);
        self.push(sql);
        self.last = Arc::clone(sql);
    }

    /// Adds as much of `text` as there is room for.
    fn push(&mut self, text: &str) {
        if self.cut {
            return;
        }
        let room = LIMIT - self.joined.len();
        self.joined
            .push_str(&text[..text.floor_char_boundary(room)]);
        if text.len() > room {
            self.cut = true;
            self.joined.push_str(CUT);
        }
    }

    pub(crate) fn as_str(&self) -> &str {
        if self.joined.is_empty() {
            &self.last
        } else {
            &self.joined
        }
    }
}

#[cfg(test)]
mod tests;
