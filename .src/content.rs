//! The content a compiled path reads: one Stream, parsed into each form a
//! language asks for once, however many paths read it. `message.dot("a")`
//! and `message.jsonpath("$.b")` over one Message share one JSON parse; an
//! `XPath` read beside them parses the XML once more, and no more than once.
//!
//! The forms are kept by the Stream itself, for as long as a `Content` or a
//! step before it holds them (`BaseStream::keep_forms`), so what a Contract
//! parsed is what a path reads. They are the technologies' own types; this
//! knows none of them.

use contract::ContractError;
use std::any::Any;
use std::cell::OnceCell;
use std::fmt;
use std::sync::Arc;
use stream::{BaseStream, KeptForms};

/// A form a Stream is parsed into — a JSON value, an XML document, the lines
/// of a text — defined by the technology that reads it.
pub trait Form: Any + Send + Sync + Sized {
    /// `stream`, parsed.
    ///
    /// # Errors
    /// The Stream is not in this form.
    fn parse(stream: &BaseStream) -> Result<Self, ContractError>;
}

/// `stream` as UTF-8 text, for a path or a [`Form`] that reads text: the one
/// refusal every text language gives.
///
/// # Errors
/// The Stream could not be read, or is not UTF-8; each says which.
pub fn text(stream: &BaseStream) -> Result<&str, ContractError> {
    contract::text(stream)?.map_err(|error| ContractError::new(format!("not UTF-8 text: {error}")))
}

/// `stream` as every form is parsed from it: in UTF-8, whatever encoding it
/// is in (`XmipStream::utf8`).
pub(crate) fn utf8(stream: &BaseStream) -> Result<&BaseStream, ContractError> {
    stream
        .utf8()
        .map_err(|refused| ContractError::new(refused.to_string()))
}

/// One Stream, and the forms it has been parsed into so far.
pub struct Content<'s> {
    stream: &'s BaseStream,
    kept: OnceCell<KeptForms>,
}

impl<'s> Content<'s> {
    /// `stream`, not parsed yet: a form is parsed when a path first asks.
    #[must_use]
    pub const fn of(stream: &'s BaseStream) -> Self {
        Self {
            stream,
            kept: OnceCell::new(),
        }
    }

    /// The Stream itself.
    #[must_use]
    pub const fn stream(&self) -> &'s BaseStream {
        self.stream
    }

    /// The Stream as UTF-8 text, decoded once by the Stream and borrowed
    /// from it, never copied.
    ///
    /// # Errors
    /// The Stream could not be read, or is not UTF-8; each says which.
    pub fn text(&self) -> Result<&'s str, ContractError> {
        text(self.stream)
    }

    /// The Stream as `T`, parsed on the first call and shared by every later
    /// one.
    ///
    /// # Errors
    /// The Stream is not in the form `T`; the same refusal every time. A
    /// Stream that could not be read is not kept as a refusal: the next call
    /// reads it again.
    pub fn form<T: Form>(&self) -> Result<Arc<T>, ContractError> {
        let stream = utf8(self.stream)?;
        self.kept.get_or_init(|| stream.keep_forms());
        stream
            .form(T::parse)
            .map_err(|refused| ContractError::new(refused.message.clone()))
    }
}

impl fmt::Debug for Content<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Content")
            .field("stream", self.stream)
            .finish_non_exhaustive()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use stream::XmipStream;
    use xcore::XmipStreamId;

    static PARSED: AtomicUsize = AtomicUsize::new(0);

    /// The Stream's length, counting how often it is parsed.
    struct Length(usize);

    impl Form for Length {
        fn parse(stream: &BaseStream) -> Result<Self, ContractError> {
            PARSED.fetch_add(1, Ordering::Relaxed);
            if stream.is_empty() {
                return Err(ContractError::new("empty"));
            }
            Ok(Self(stream.len()))
        }
    }

    #[test]
    fn a_form_is_parsed_once_however_often_it_is_asked_for_and_so_is_a_refusal() {
        let stream = XmipStream::new(XmipStreamId::new(1), b"abc".to_vec(), None);
        let content = Content::of(&stream);
        for _ in 0..100 {
            assert_eq!(
                content.form::<Length>().expect("the form should parse").0,
                3
            );
        }
        let empty = XmipStream::new(XmipStreamId::new(2), Vec::new(), None);
        let nothing = Content::of(&empty);
        for _ in 0..100 {
            assert_eq!(
                nothing.form::<Length>().err().map(|e| e.message).as_deref(),
                Some("empty")
            );
        }
        assert_eq!(PARSED.load(Ordering::Relaxed), 2);
        assert!(std::ptr::eq(content.stream(), stream.base()));
    }

    #[test]
    fn text_is_borrowed_from_the_stream_and_bytes_that_are_not_text_are_refused() {
        let stream = XmipStream::new(XmipStreamId::new(1), b"order".to_vec(), None);
        let text = Content::of(&stream)
            .text()
            .expect("the content should be text");
        assert!(std::ptr::eq(
            text,
            stream.text().expect("the Stream should be text")
        ));
        let bytes = XmipStream::new(XmipStreamId::new(1), vec![0xff, 0xfe], None);
        assert!(
            Content::of(&bytes)
                .text()
                .expect_err("bytes that are not UTF-8 should be refused")
                .message
                .starts_with("not UTF-8 text")
        );
    }

    /// Kept content that cannot be reached, counting how often it is asked.
    struct Gone(AtomicUsize);

    impl stream::Content for Gone {
        fn reader(&self) -> std::io::Result<Box<dyn std::io::Read + Send + '_>> {
            self.0.fetch_add(1, Ordering::Relaxed);
            Err(std::io::Error::other("no chunk"))
        }
    }

    /// The whole content, as a form.
    struct Whole;

    impl Form for Whole {
        fn parse(stream: &BaseStream) -> Result<Self, ContractError> {
            stream.load()?;
            Ok(Self)
        }
    }

    #[test]
    fn a_stream_that_cannot_be_read_says_so_and_is_read_again() {
        let gone = Arc::new(Gone(AtomicUsize::new(0)));
        let stream = XmipStream::kept(XmipStreamId::new(3), 4, None, Arc::<Gone>::clone(&gone));
        let content = Content::of(&stream);
        let refused = content.text().expect_err("a Stream gone should not read");
        assert!(refused.message.contains("no chunk"), "{refused}");
        assert!(content.form::<Whole>().is_err());
        assert!(content.form::<Whole>().is_err());
        assert_eq!(gone.0.load(Ordering::Relaxed), 3, "not kept as a refusal");
    }
}
