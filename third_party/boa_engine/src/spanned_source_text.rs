use std::rc::Rc;

use boa_ast::LinearSpan;
use boa_gc::{Finalize, Trace};

/// Rustium: the text is only kept for `Function.prototype.toString`, so it is stored as one byte
/// per character whenever possible. The original always used two.
enum Inner {
    Latin1(Box<[u8]>),
    Utf16(Box<[u16]>),
}
impl Inner {
    #[allow(clippy::cast_possible_truncation, clippy::needless_pass_by_value)]
    fn new(source_text: boa_ast::SourceText) -> Self {
        let units = source_text.code_units();
        if units.iter().all(|c| *c < 256) {
            Self::Latin1(units.iter().map(|c| *c as u8).collect())
        } else {
            Self::Utf16(units.into())
        }
    }
}

#[derive(Default, Trace, Finalize, Clone)]
pub(crate) struct SourceText {
    #[unsafe_ignore_trace]
    source_text: Option<Rc<Inner>>,
}

impl SourceText {
    #[must_use]
    pub(crate) fn new(source_text: boa_ast::SourceText) -> Self {
        Self {
            source_text: Some(Rc::new(Inner::new(source_text))),
        }
    }

    fn new_empty() -> Self {
        Self { source_text: None }
    }

    fn is_empty(&self) -> bool {
        self.source_text.is_none()
    }
}

/// Contains pointer to source code and span of the object.
#[derive(Default, Clone)]
pub struct SpannedSourceText {
    source_text: SourceText,
    span: Option<LinearSpan>,
}

impl SpannedSourceText {
    pub(crate) fn new(source_text: SourceText, span: Option<LinearSpan>) -> Self {
        Self { source_text, span }
    }

    pub(crate) fn new_source_only(source_text: SourceText) -> Self {
        Self {
            source_text,
            span: None,
        }
    }

    pub(crate) fn new_empty() -> Self {
        Self {
            source_text: SourceText::new_empty(),
            span: None,
        }
    }

    /// Creates new [`SpannedSourceText`] with the same [`SourceText`] but without its span.
    pub(crate) fn clone_only_source(&self) -> Self {
        Self {
            source_text: self.source_text.clone(),
            span: None,
        }
    }

    /// Returns the [`SourceText`].
    #[must_use]
    pub(crate) fn source_text(&self) -> SourceText {
        self.source_text.clone()
    }

    /// Test if the span is empty.
    #[inline]
    #[must_use]
    pub fn is_empty(&self) -> bool {
        let span_is_empty = if let Some(x) = self.span {
            x.is_empty()
        } else {
            true
        };
        span_is_empty || self.source_text.is_empty()
    }

    /// Gets the text inside the span.
    #[must_use]
    pub fn to_js_string(&self) -> Option<crate::JsString> {
        let (source, span) = (self.source_text.source_text.as_ref()?, self.span?);
        let range = span.start().pos()..span.end().pos();
        Some(match &**source {
            Inner::Latin1(t) => crate::JsString::from(boa_string::JsStr::latin1(&t[range])),
            Inner::Utf16(t) => crate::JsString::from(&t[range]),
        })
    }
}

impl std::fmt::Debug for SpannedSourceText {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SourceTextSpanned").finish()
    }
}
impl std::fmt::Debug for SourceText {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SourceTextInner").finish()
    }
}
