//! An XML document as expressions read it and as a rewrite writes it.
//!
//! Read, it is held to what the estate's one XML reader holds every document
//! to (`xmip-core-library-codec`) before the engine sees it: no document type
//! declaration, no entity XML does not predefine, no prefix bound to nothing,
//! no nesting past the reader's cap. Then the engine reads it into its own
//! model, which nothing changes.
//!
//! Written, the text stays as it arrived: each write is the bytes of one
//! element's content or one attribute's value, found by the reader, and
//! [`Editable::into_bytes`] puts them all in at once. Everything a write did
//! not name is what the sender wrote, byte for byte.

use std::collections::BTreeMap;
use std::fmt;
use std::ops::Range;
use std::sync::Arc;

use codec::xml::{model, tree};
use contract::ContractError;
use path::{Editable, Form};
use stream::BaseStream;
use xml_engine::{Axis, Node, NodeKind};

/// An XML document, read once, for expressions to read and write. Its own
/// prefixes bind nothing an expression reads.
pub struct Document {
    read: Arc<xml_engine::Document>,
    /// The text and what is written into it, where it is rewritten.
    rewrite: Option<Rewrite>,
}

impl Document {
    /// `text` read.
    ///
    /// # Errors
    /// The text is not a well-formed XML document the estate reads.
    pub fn parse(text: &str) -> Result<Self, ContractError> {
        Ok(Self {
            read: Arc::new(model::sent(text).map_err(|refused| not_well_formed(&refused))?),
            rewrite: None,
        })
    }

    /// The model of `stream`, whose text is `text`: the one a Contract held
    /// it by or a stylesheet reads, where one of them parsed it.
    fn model(stream: &BaseStream, text: &str) -> Result<Arc<xml_engine::Document>, ContractError> {
        stream
            .form(|_| model::sent(text))
            .map_err(|refused| not_well_formed(&refused))
    }

    /// `text` to be written into, its model `read`.
    fn rewritten(text: &str, read: Arc<xml_engine::Document>) -> Result<Self, ContractError> {
        let source = tree::Document::parse_owned(text.to_string(), &tree::Options::default())
            .map_err(|refused| not_well_formed(&refused))?;
        Ok(Self {
            read,
            rewrite: Some(Rewrite::of(source)),
        })
    }

    /// The document node, where an absolute expression starts.
    pub(crate) fn root(&self) -> Node {
        self.read.root()
    }

    /// The most steps an expression takes over this document: enough for
    /// every node of it to be looked at a thousand times, so an expression a
    /// document makes quadratic ends rather than holding its thread.
    pub(crate) fn steps(&self) -> u64 {
        let nodes = u64::try_from(self.read.as_xdm().node_count()).unwrap_or(u64::MAX);
        nodes.saturating_add(1_000).saturating_mul(1_000)
    }

    /// The element or attribute `node`, selected in this document by
    /// `expression`, written: `text` takes the place of all it holds.
    pub(crate) fn write(
        &mut self,
        node: &Node,
        text: &str,
        expression: &str,
    ) -> Result<(), ContractError> {
        let refused = |why: &str| ContractError::new(format!("{expression:?} {why}"));
        codec::xml::expressible(text)
            .map_err(|failed| refused(&format!("cannot be written: {failed}")))?;
        let rewrite = self
            .rewrite
            .as_mut()
            .ok_or_else(|| refused("is written into a document opened for reading"))?;
        let edit = match node.kind() {
            NodeKind::Element => rewrite.content(node, text),
            NodeKind::Attribute => rewrite.value(node, text),
            _ => return Err(refused("selects neither an element nor an attribute")),
        };
        let (at, text) = edit.ok_or_else(|| refused("selects a place the text does not have"))?;
        rewrite
            .put(at, text)
            .then_some(())
            .ok_or_else(|| refused("lies inside an element another write replaces"))
    }
}

fn not_well_formed(refused: &tree::Refused) -> ContractError {
    ContractError::new(format!("not well-formed XML: {refused}"))
}

impl fmt::Debug for Document {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Document").finish_non_exhaustive()
    }
}

/// A document's text and what is written into it.
struct Rewrite {
    source: tree::Document<'static>,
    /// Whether the document says it is in an encoding that is not UTF-8, so
    /// what is written past ASCII is written as character references.
    ascii: bool,
    /// Each write by the byte it starts at: the byte it ends at, and what
    /// takes the place between.
    edits: BTreeMap<usize, (usize, String)>,
}

impl Rewrite {
    fn of(source: tree::Document<'static>) -> Self {
        let ascii = names_another_encoding(source.source());
        Self {
            source,
            ascii,
            edits: BTreeMap::new(),
        }
    }

    /// The content of the element `node`, as `text`.
    fn content(&self, node: &Node, text: &str) -> Option<(Range<usize>, String)> {
        let element = self.element(node)?;
        let text = self.escaped(text, false);
        if !element.closed_itself() {
            return Some((element.open_end()..element.close_start(), text));
        }
        // `<a/>`: its `/>` becomes the end of a start tag, the text and an
        // end tag, or stays where there is no text.
        let end = element.range().end;
        let mark = end.checked_sub("/>".len())?;
        let closed = if text.is_empty() {
            "/>".to_string()
        } else {
            format!(">{text}</{}>", element.name())
        };
        Some((mark..end, closed))
    }

    /// The value of the attribute `node`, as `text`.
    fn value(&self, node: &Node, text: &str) -> Option<(Range<usize>, String)> {
        let owner = self.element(&node.parent()?)?;
        let name = node.name()?;
        let written = owner.attributes().find(|attribute| {
            attribute.local() == name.local_name() && attribute.namespace() == name.namespace()
        })?;
        Some((written.range(), self.escaped(text, true)))
    }

    /// The element of the text that `node` is: each of its ancestors, and
    /// itself, by its position among the elements beside it.
    fn element(&self, node: &Node) -> Option<tree::Node<'_>> {
        let is_element = |node: &Node| node.kind() == NodeKind::Element;
        let mut positions = Vec::new();
        let mut here = Some(node.clone());
        while let Some(element) = here.filter(is_element) {
            positions.push(
                element
                    .axis(Axis::PrecedingSibling)
                    .filter(is_element)
                    .count(),
            );
            here = element.parent();
        }
        positions
            .into_iter()
            .rev()
            .try_fold(self.source.root(), |within, position| {
                within.elements().nth(position)
            })
    }

    /// `text` as the document may hold it, `quoted` where it is an
    /// attribute's value: what reading would make a space or a line end of is
    /// a character reference, and so is what the encoding named has no
    /// certain byte for.
    fn escaped(&self, text: &str, quoted: bool) -> String {
        let mut written = String::with_capacity(text.len());
        for one in text.chars() {
            match one {
                '&' => written.push_str("&amp;"),
                '<' => written.push_str("&lt;"),
                '>' => written.push_str("&gt;"),
                '"' if quoted => written.push_str("&quot;"),
                '\'' if quoted => written.push_str("&apos;"),
                '\r' => written.push_str("&#13;"),
                '\t' if quoted => written.push_str("&#9;"),
                '\n' if quoted => written.push_str("&#10;"),
                one if self.ascii && !one.is_ascii() => {
                    written.extend(["&#", &u32::from(one).to_string(), ";"]);
                }
                one => written.push(one),
            }
        }
        written
    }

    /// `text` put `at` its place. A second write there takes the first's
    /// place, and one around others takes theirs; one inside another's is
    /// refused, since what it names is no longer there.
    fn put(&mut self, at: Range<usize>, text: String) -> bool {
        let around = self
            .edits
            .range(..=at.start)
            .next_back()
            .is_some_and(|(&start, &(end, _))| at.end <= end && (start, end) != (at.start, at.end));
        if around {
            return false;
        }
        self.edits
            .retain(|&start, &mut (end, _)| start < at.start || end > at.end);
        self.edits.insert(at.start, (at.end, text));
        true
    }

    /// The text with every write in its place.
    fn finish(self) -> Option<Vec<u8>> {
        let source = self.source.source();
        let mut written = Vec::with_capacity(source.len());
        let mut from = 0;
        for (start, (end, text)) in self.edits {
            written.extend_from_slice(source.get(from..start)?.as_bytes());
            written.extend_from_slice(text.as_bytes());
            from = end;
        }
        written.extend_from_slice(source.get(from..)?.as_bytes());
        Some(written)
    }
}

/// Whether `text`'s XML declaration names an encoding other than UTF-8.
fn names_another_encoding(text: &str) -> bool {
    text.strip_prefix("<?xml")
        .and_then(|rest| rest.split_once("?>"))
        .and_then(|(declaration, _)| declaration.split_once("encoding"))
        .and_then(|(_, named)| named.split(['"', '\'']).nth(1))
        .is_some_and(|encoding| !encoding.eq_ignore_ascii_case("utf-8"))
}

impl Form for Document {
    fn parse(stream: &BaseStream) -> Result<Self, ContractError> {
        Ok(Self {
            read: Self::model(stream, path::text(stream)?)?,
            rewrite: None,
        })
    }
}

impl Editable for Document {
    const MEDIA_TYPE: &'static str = codec::mime::XML;

    fn open(bytes: &[u8]) -> Result<Self, ContractError> {
        let text = std::str::from_utf8(bytes)
            .map_err(|error| ContractError::new(format!("not UTF-8 text: {error}")))?;
        let Self { read, .. } = Self::parse(text)?;
        Self::rewritten(text, read)
    }

    fn of(stream: &BaseStream) -> Result<Self, ContractError> {
        let text = path::text(stream)?;
        Self::rewritten(text, Self::model(stream, text)?)
    }

    fn into_bytes(self) -> Result<Vec<u8>, ContractError> {
        self.rewrite
            .and_then(Rewrite::finish)
            .ok_or_else(|| ContractError::new("the document was not opened to be written"))
    }
}
