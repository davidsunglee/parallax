use std::collections::BTreeMap;
use std::fmt;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use tracing::field::{Field, Visit};
use tracing::span::{Attributes, Id, Record};
use tracing::subscriber::{DefaultGuard, set_default};
use tracing::{Event, Level, Subscriber};
use tracing_subscriber::filter::filter_fn;
use tracing_subscriber::layer::{Context, Layer, SubscriberExt};
use tracing_subscriber::registry::LookupSpan;

/// A subscriber that keeps every span and log record given to it. A clone
/// shares them.
#[derive(Debug, Clone, Default)]
pub struct TraceCapture(Arc<Mutex<Captured>>);

#[derive(Debug, Default)]
struct Captured {
    spans: Vec<CapturedSpan>,
    records: Vec<CapturedRecord>,
    open: usize,
    most_open: usize,
}

type Fields = BTreeMap<&'static str, String>;

/// A span as it last stood.
#[derive(Debug, Clone)]
pub struct CapturedSpan {
    pub name: &'static str,
    pub target: &'static str,
    /// Its parent's position among the spans captured.
    pub parent: Option<usize>,
    pub fields: Fields,
    pub closed: bool,
}

#[derive(Debug, Clone)]
pub struct CapturedRecord {
    pub level: Level,
    pub target: &'static str,
    /// The position among the spans captured of the one it stands under.
    pub span: Option<usize>,
    pub message: String,
    pub fields: Fields,
}

/// The values `held` has under `names`.
#[must_use]
pub fn fields<'f, const N: usize>(
    held: &'f BTreeMap<&'static str, String>,
    names: [&str; N],
) -> [Option<&'f str>; N] {
    names.map(|name| held.get(name).map(String::as_str))
}

impl TraceCapture {
    /// Makes this the current thread's subscriber until the guard is dropped.
    /// `tracing` remembers for the whole process which spans and records anything
    /// wants, so a test beside others that trace needs a process of its own, as
    /// nextest gives each.
    #[must_use]
    pub fn install(&self) -> DefaultGuard {
        set_default(tracing_subscriber::registry().with(self.clone()))
    }

    /// As [`Self::install`], refusing every span named `refused`.
    #[must_use]
    pub fn install_refusing(&self, refused: &'static str) -> DefaultGuard {
        let taken = filter_fn(move |metadata| metadata.name() != refused);
        set_default(
            tracing_subscriber::registry()
                .with(self.clone())
                .with(taken),
        )
    }

    fn captured(&self) -> MutexGuard<'_, Captured> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Each span, in the order opened.
    #[must_use]
    pub fn spans(&self) -> Vec<CapturedSpan> {
        self.captured().spans.clone()
    }

    /// Each log record, in the order written.
    #[must_use]
    pub fn records(&self) -> Vec<CapturedRecord> {
        self.captured().records.clone()
    }

    /// Each span named `name`, in the order opened.
    #[must_use]
    pub fn spans_named(&self, name: &str) -> Vec<CapturedSpan> {
        let mut spans = self.spans();
        spans.retain(|span| span.name == name);
        spans
    }

    /// The span named `name`.
    ///
    /// # Panics
    ///
    /// Unless one span alone has that name.
    #[must_use]
    pub fn span(&self, name: &str) -> CapturedSpan {
        let spans = self.spans_named(name);
        assert_eq!(spans.len(), 1, "{spans:?}");
        spans[0].clone()
    }

    /// Each span's name and the outcome it states, indented under its parent.
    ///
    /// # Panics
    ///
    /// When a span is still open.
    #[must_use]
    pub fn outline(&self) -> Vec<String> {
        let spans = self.spans();
        let depth = |span: &CapturedSpan| {
            let parent = |span: &CapturedSpan| span.parent.map(|parent| spans[parent].clone());
            std::iter::successors(parent(span), parent).count()
        };
        let line = |span: &CapturedSpan| {
            assert!(span.closed, "{span:?}");
            let outcome = span.fields.get("parallax.outcome").map_or("", |told| told);
            let name = format!("{}{} {outcome}", "  ".repeat(depth(span)), span.name);
            name.trim_end().to_owned()
        };
        spans.iter().map(line).collect()
    }

    /// Each record's level, the name of the span it stands under, or `none`, and
    /// its message.
    #[must_use]
    pub fn written(&self) -> Vec<(Level, &'static str, String)> {
        let spans = self.spans();
        let summary = |record: CapturedRecord| {
            let span = record.span.map_or("none", |span| spans[span].name);
            (record.level, span, record.message)
        };
        self.records().into_iter().map(summary).collect()
    }

    /// The most spans that were open at once.
    #[must_use]
    pub fn most_open(&self) -> usize {
        self.captured().most_open
    }
}

/// A span's position among those captured.
struct Position(usize);

fn position<S>(context: &Context<'_, S>, id: &Id) -> Option<usize>
where
    S: Subscriber + for<'a> LookupSpan<'a>,
{
    let span = context.span(id)?;
    let extensions = span.extensions();
    extensions.get::<Position>().map(|position| position.0)
}

impl<S> Layer<S> for TraceCapture
where
    S: Subscriber + for<'a> LookupSpan<'a>,
{
    fn on_new_span(&self, attributes: &Attributes<'_>, id: &Id, context: Context<'_, S>) {
        let Some(span) = context.span(id) else {
            return;
        };
        let parent = span.parent();
        let mut fields = Fields::new();
        attributes.record(&mut FieldText(&mut fields));
        let mut captured = self.captured();
        span.extensions_mut().insert(Position(captured.spans.len()));
        captured.spans.push(CapturedSpan {
            name: attributes.metadata().name(),
            target: attributes.metadata().target(),
            parent: parent.and_then(|parent| position(&context, &parent.id())),
            fields,
            closed: false,
        });
        captured.open += 1;
        captured.most_open = captured.most_open.max(captured.open);
    }

    fn on_record(&self, id: &Id, values: &Record<'_>, context: Context<'_, S>) {
        if let Some(position) = position(&context, id) {
            let mut captured = self.captured();
            values.record(&mut FieldText(&mut captured.spans[position].fields));
        }
    }

    fn on_event(&self, event: &Event<'_>, context: Context<'_, S>) {
        let span = context.event_span(event);
        let mut fields = Fields::new();
        event.record(&mut FieldText(&mut fields));
        self.captured().records.push(CapturedRecord {
            level: *event.metadata().level(),
            target: event.metadata().target(),
            span: span.and_then(|span| position(&context, &span.id())),
            message: fields.remove("message").unwrap_or_default(),
            fields,
        });
    }

    fn on_close(&self, id: Id, context: Context<'_, S>) {
        if let Some(position) = position(&context, &id) {
            let mut captured = self.captured();
            captured.spans[position].closed = true;
            captured.open -= 1;
        }
    }
}

struct FieldText<'f>(&'f mut Fields);

impl Visit for FieldText<'_> {
    fn record_str(&mut self, field: &Field, value: &str) {
        self.0.insert(field.name(), value.to_owned());
    }

    fn record_debug(&mut self, field: &Field, value: &dyn fmt::Debug) {
        self.0.insert(field.name(), format!("{value:?}"));
    }
}
