//! Content being rewritten into a new Stream, as ADR-0013 asks of anything
//! that changes content: the Stream is opened once into the form a language
//! edits, every write lands in it, and it is written back once, at the end.
//! Two languages of one form — dot and `JSONPath`, regex and index — edit
//! the same open form; a write in another form closes the first into bytes
//! and opens those, so a later write sees an earlier one either way.

use codec::encoding::Encoding;
use contract::ContractError;
use std::any::Any;
use std::fmt;
use stream::{BaseStream, XmipStream};
use xcore::{Word, XmipStreamId};

use crate::content::utf8;

/// A form content is edited in, defined by the technology that edits it.
pub trait Editable: Sized + 'static {
    /// The media type a rewritten Stream carries when its source named none.
    const MEDIA_TYPE: &'static str;

    /// `bytes`, opened for editing.
    ///
    /// # Errors
    /// The bytes are not in this form.
    fn open(bytes: &[u8]) -> Result<Self, ContractError>;

    /// `stream`, opened for editing, by what it has been parsed into already
    /// where the form can start from that.
    ///
    /// # Errors
    /// As [`Editable::open`], and where the Stream could not be read.
    fn of(stream: &BaseStream) -> Result<Self, ContractError> {
        Self::open(stream.load()?)
    }

    /// The edited content as bytes.
    ///
    /// # Errors
    /// The form cannot be written.
    fn into_bytes(self) -> Result<Vec<u8>, ContractError>;
}

/// An open form, whichever it is.
trait Open: Any {
    fn close(self: Box<Self>) -> Result<Vec<u8>, ContractError>;
    fn media_type(&self) -> &'static str;
}

impl<T: Editable> Open for T {
    fn close(self: Box<Self>) -> Result<Vec<u8>, ContractError> {
        (*self).into_bytes()
    }

    fn media_type(&self) -> &'static str {
        T::MEDIA_TYPE
    }
}

/// A Stream being rewritten into a new one.
pub struct Rewriting {
    id: XmipStreamId,
    previous: XmipStreamId,
    source: BaseStream,
    open: Option<Box<dyn Open>>,
}

impl Rewriting {
    /// Start from `stream`; the Stream [`Rewriting::finish`] produces carries
    /// `id`. Nothing is parsed until a write asks for a form.
    #[must_use]
    pub fn of(stream: &XmipStream, id: XmipStreamId) -> Self {
        Self {
            id,
            previous: stream.id(),
            source: stream.base().clone(),
            open: None,
        }
    }

    /// The content open as `T`: opened on the first write in that form, and
    /// the same one for every write after it.
    ///
    /// # Errors
    /// The content is not in the form `T`, or the form open before it could
    /// not be written back.
    pub fn form_mut<T: Editable>(&mut self) -> Result<&mut T, ContractError> {
        let open_as_t = self
            .open
            .as_deref()
            .is_some_and(|open| (open as &dyn Any).is::<T>());
        if !open_as_t {
            if let Some(open) = self.open.take() {
                self.source = self.written(open)?;
            }
            self.open = Some(Box::new(T::of(utf8(&self.source)?)?));
        }
        self.open
            .as_deref_mut()
            .and_then(|open| (open as &mut dyn Any).downcast_mut::<T>())
            .ok_or_else(|| ContractError::new("the open form is kept under another type"))
    }

    /// The rewritten content as a Stream under the id it was given, naming the
    /// one it was made from and sharing its bytes where nothing was written, in the
    /// source's media type, or the form's when the source named none, and in
    /// UTF-8 where anything was written.
    ///
    /// # Errors
    /// The open form cannot be written back.
    pub fn finish(mut self) -> Result<XmipStream, ContractError> {
        let base = match self.open.take() {
            Some(open) => self.written(open),
            None => Ok(self.source),
        };
        Ok(XmipStream::of(self.id, Some(self.previous), base?))
    }

    fn written(&self, open: Box<dyn Open>) -> Result<BaseStream, ContractError> {
        let media_type = self
            .source
            .shared_media_type()
            .unwrap_or_else(|| Word::known(open.media_type()));
        Ok(BaseStream::new(open.close()?, Some(media_type))
            .written_in(Some(Encoding::UTF_8))
            .with_context_of(&self.source))
    }
}

impl fmt::Debug for Rewriting {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Rewriting")
            .field("id", &self.id)
            .field("previous", &self.previous)
            .field("source", &self.source)
            .field("open", &self.open.as_ref().map(|open| open.media_type()))
            .finish()
    }
}

/// UTF-8 text, edited in place: the form the text languages write in.
impl Editable for String {
    const MEDIA_TYPE: &'static str = codec::mime::PLAIN_TEXT;

    fn open(bytes: &[u8]) -> Result<Self, ContractError> {
        std::str::from_utf8(bytes)
            .map(str::to_string)
            .map_err(|error| ContractError::new(format!("not UTF-8 text: {error}")))
    }

    fn into_bytes(self) -> Result<Vec<u8>, ContractError> {
        Ok(Self::into_bytes(self))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;

    fn stream(text: &str, media_type: Option<&str>) -> XmipStream {
        XmipStream::new(
            XmipStreamId::new(1),
            text.as_bytes().to_vec(),
            media_type.map(Word::given),
        )
    }

    #[test]
    fn nothing_written_is_the_source_under_the_new_id() {
        let finished = Rewriting::of(&stream("a", Some(codec::mime::CSV)), XmipStreamId::new(2))
            .finish()
            .expect("the rewriting should finish");
        assert_eq!(finished.id(), XmipStreamId::new(2));
        assert_eq!(
            finished.load().expect("the new Stream should be held"),
            b"a"
        );
        assert_eq!(finished.media_type(), Some(codec::mime::CSV));
    }

    #[test]
    fn writes_in_one_form_share_it_and_another_form_sees_them() {
        let mut rewriting = Rewriting::of(&stream(r#"{"a":"x"}"#, None), XmipStreamId::new(3));
        rewriting
            .form_mut::<Value>()
            .expect("the content should open as JSON")["a"] = Value::from("y");
        rewriting
            .form_mut::<Value>()
            .expect("the content should open as JSON")["b"] = Value::from(1);
        let text = rewriting
            .form_mut::<String>()
            .expect("the content should open as text");
        assert_eq!(text, r#"{"a":"y","b":1}"#);
        text.push(' ');
        assert_eq!(
            rewriting
                .form_mut::<Value>()
                .expect("the text should open as JSON again")["a"],
            Value::from("y")
        );
        let finished = rewriting.finish().expect("the rewriting should finish");
        assert_eq!(
            finished.load().expect("the new Stream should be held"),
            br#"{"a":"y","b":1}"#
        );
        assert_eq!(finished.media_type(), Some(codec::mime::JSON));
    }

    #[test]
    fn content_not_in_the_form_is_refused() {
        let mut rewriting = Rewriting::of(&stream("{nope", None), XmipStreamId::new(1));
        assert!(rewriting.form_mut::<Value>().is_err());
        let bytes = XmipStream::new(XmipStreamId::new(1), vec![0xff], None);
        assert!(
            Rewriting::of(&bytes, XmipStreamId::new(1))
                .form_mut::<String>()
                .is_err()
        );
    }
}
