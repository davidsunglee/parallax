//! What a Markdown file holds that rendering and checking look at.

use std::ops::Range;

use pulldown_cmark::{BrokenLink, CodeBlockKind, Event, LinkType, Options, Parser, Tag, TagEnd};

/// What one parse of `page` finds, each kind in order and by its offset.
pub(super) struct Contents<'p> {
    pub(super) page: &'p str,
    /// Where each piece of HTML starts.
    pub(super) html: Vec<usize>,
    pub(super) code_blocks: Vec<Code<'p>>,
    /// Where each link or image leads, or its label for a `[text][label]` or
    /// `[label][]` that nothing defines, which GitHub shows as it is written.
    /// A lone `[label]` without a definition is prose.
    pub(super) links: Vec<(usize, LinkType, String)>,
    /// The text of each heading.
    pub(super) headings: Vec<String>,
}

pub(super) struct Code<'p> {
    pub(super) kind: CodeBlockKind<'p>,
    pub(super) range: Range<usize>,
    /// Where the code ends, and the closing fence starts if there is one.
    pub(super) end: usize,
    pub(super) text: String,
}

impl<'p> Contents<'p> {
    /// Of what GitHub adds to `CommonMark`, only a footnote is one more place a
    /// code block, a link or a heading can stand.
    pub(super) fn of(page: &'p str) -> Self {
        let mut contents = Self {
            page,
            html: Vec::new(),
            code_blocks: Vec::new(),
            links: Vec::new(),
            headings: Vec::new(),
        };
        let undefined = |link: BrokenLink<'p>| {
            (link.link_type != LinkType::Shortcut).then(|| (link.reference, "".into()))
        };
        let events =
            Parser::new_with_broken_link_callback(page, Options::ENABLE_FOOTNOTES, Some(undefined));
        let mut heading: Option<String> = None;
        for (event, range) in events.into_offset_iter() {
            match event {
                Event::Start(Tag::HtmlBlock) | Event::InlineHtml(_) => {
                    contents.html.push(range.start);
                }
                Event::Start(Tag::CodeBlock(kind)) => {
                    let opening = page[range.clone()].split_inclusive('\n').next();
                    contents.code_blocks.push(Code {
                        kind,
                        end: range.start + opening.map_or(0, str::len),
                        range,
                        text: String::new(),
                    });
                }
                Event::Start(
                    Tag::Link {
                        link_type,
                        dest_url,
                        ..
                    }
                    | Tag::Image {
                        link_type,
                        dest_url,
                        ..
                    },
                ) => {
                    contents
                        .links
                        .push((range.start, link_type, dest_url.into_string()));
                }
                Event::Start(Tag::Heading { .. }) => heading = Some(String::new()),
                Event::End(TagEnd::Heading(_)) => contents.headings.extend(heading.take()),
                Event::Text(text) | Event::Code(text) => {
                    if let Some(heading) = &mut heading {
                        heading.push_str(&text);
                    } else if let Some(code) = contents.code_blocks.last_mut()
                        && range.end <= code.range.end
                    {
                        code.end = range.end;
                        code.text.push_str(&text);
                    }
                }
                Event::SoftBreak => {
                    if let Some(heading) = &mut heading {
                        heading.push(' ');
                    }
                }
                _ => {}
            }
        }
        contents
    }
}
