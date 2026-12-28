//! What a Markdown file holds that rendering and checking look at.

use std::ops::Range;

use pulldown_cmark::{
    BrokenLink, CodeBlockKind, Event, HeadingLevel, LinkType, Options, Parser, Tag, TagEnd,
};

/// What one parse of `page` finds, each kind in order and by its offset.
pub(crate) struct Contents<'p> {
    pub(crate) page: &'p str,
    /// Where each piece of HTML starts.
    pub(crate) html: Vec<usize>,
    pub(crate) code_blocks: Vec<Code<'p>>,
    /// Where each link or image leads, or its label for a `[text][label]` or
    /// `[label][]` that nothing defines, which GitHub shows as it is written.
    /// A lone `[label]` without a definition is prose.
    pub(crate) links: Vec<(usize, LinkType, String)>,
    pub(crate) headings: Vec<Heading>,
}

pub(crate) struct Heading {
    pub(crate) level: HeadingLevel,
    pub(crate) range: Range<usize>,
    pub(crate) text: String,
    /// Whether a quote, a list or a footnote holds it.
    pub(crate) nested: bool,
}

pub(crate) struct Code<'p> {
    pub(crate) kind: CodeBlockKind<'p>,
    pub(crate) range: Range<usize>,
    /// Where the code ends, and the closing fence starts if there is one.
    pub(crate) end: usize,
    pub(crate) text: String,
}

impl<'p> Contents<'p> {
    /// Of what GitHub adds to `CommonMark`, only a footnote is one more place a
    /// code block, a link or a heading can stand.
    pub(crate) fn of(page: &'p str) -> Self {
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
        let mut heading: Option<Heading> = None;
        let mut enclosing = 0;
        for (event, range) in events.into_offset_iter() {
            let nested = enclosing > 0;
            match event {
                Event::Start(_) => enclosing += 1,
                Event::End(_) => enclosing -= 1,
                _ => {}
            }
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
                Event::Start(Tag::Heading { level, .. }) => {
                    heading = Some(Heading {
                        level,
                        range,
                        text: String::new(),
                        nested,
                    });
                }
                Event::End(TagEnd::Heading(_)) => contents.headings.extend(heading.take()),
                Event::Text(text) | Event::Code(text) => {
                    if let Some(heading) = &mut heading {
                        heading.text.push_str(&text);
                    } else if let Some(code) = contents.code_blocks.last_mut()
                        && range.end <= code.range.end
                    {
                        code.end = range.end;
                        code.text.push_str(&text);
                    }
                }
                Event::SoftBreak => {
                    if let Some(heading) = &mut heading {
                        heading.text.push(' ');
                    }
                }
                _ => {}
            }
        }
        contents
    }
}
