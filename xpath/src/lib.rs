#![forbid(unsafe_code)]
#![cfg_attr(
    not(test),
    warn(
        clippy::arithmetic_side_effects,
        clippy::indexing_slicing,
        reason = "reads the content a Party sent: a length or offset that does not fit is \
                  refused, never a panic; a test indexes what it checked, and its panic is \
                  its failure"
    )
)]

//! The `XPath` path technology — a technology of `xmip-core-path`.
//!
//! [`XPathLanguage`] is the [`PathLanguage`] `xpath`: it compiles an
//! expression once, and the compiled expression reads one value from an XML
//! Stream and writes one into a rewrite of it (ADR-0013). Promote reads
//! through it; demote writes through it; route and process read.
//!
//! `XPath` is 3.1, by the estate's XML engine. An expression yields its first
//! item: a node its string value, a number, a boolean or a text itself, and
//! any other value, a date say, as it is written. A prefix binds through the
//! Path's `namespaces` and never through the document (ADR-0066, amendment
//! 2026-11-08): `/o:order` reads the element `order` in the URI the
//! configuration gave `o`, whatever prefix a document writes for that URI and
//! wherever in it the declaration is, and a prefix the table does not bind is
//! refused as the expression compiles. A write replaces an element's content
//! or an attribute's value; it does not create either, because demote names a
//! place rather than inventing structure.
//!
//! **Once, and where.** An expression compiles once and every thread uses
//! it. A document is read once per Message ([`Document`]), and every
//! expression reading that Message evaluates over it. A rewrite reads once
//! and writes once: each write finds its place in the document as it
//! arrived, so the order of two writes says nothing, and all are put into
//! the text together, the rest of which stays as the sender wrote it.

mod document;
mod expression;

use contract::ContractError;
use path::{CompiledExpression, Content, PathLanguage, Rewriting};
use xcore::ScalarValue;
use xml_engine::{AtomicValue, Item};

pub use document::Document;
pub use expression::Expression;
pub use path::Namespaces;

/// The language `xpath`.
#[derive(Debug)]
pub struct XPathLanguage;

impl PathLanguage for XPathLanguage {
    fn language(&self) -> &'static str {
        "xpath"
    }

    /// Compiled now, so a configuration naming an expression that does not
    /// compile, or a prefix its namespaces do not bind, is refused as it is
    /// read.
    fn compile(
        &self,
        expression: &str,
        namespaces: &Namespaces,
    ) -> Result<Box<dyn CompiledExpression>, ContractError> {
        Ok(Box::new(Expression::compile(expression, namespaces)?))
    }
}

impl CompiledExpression for Expression {
    fn read(&self, content: &Content<'_>) -> Result<Option<ScalarValue>, ContractError> {
        let document = content.form::<Document>()?;
        let found = self.evaluate(&document)?;
        found.first().map(|item| self.scalar(item)).transpose()
    }

    /// Replace the content of the first element the expression selects, or
    /// the value of the first attribute; a Null writes empty text. Anything
    /// else selected, or nothing, is refused.
    fn write(&self, rewriting: &mut Rewriting, value: ScalarValue) -> Result<(), ContractError> {
        let path = self.text();
        let text = match &value {
            ScalarValue::Null => String::new(),
            other => other
                .text()
                .ok_or_else(|| ContractError::new("binary has no XML text form here"))?
                .into_owned(),
        };
        let document = rewriting.form_mut::<Document>()?;
        let found = self.evaluate(document)?;
        match found.first() {
            Some(Item::Node(node)) => document.write(node, &text, path),
            Some(_) => Err(ContractError::new(format!(
                "{path:?} computes a value, it does not select a place"
            ))),
            None => Err(ContractError::new(format!(
                "{path:?} selects nothing to write"
            ))),
        }
    }
}

impl Expression {
    /// `item`, what this expression yields, as the one value a path reads.
    fn scalar(&self, item: &Item) -> Result<ScalarValue, ContractError> {
        let text = || {
            item.string_value()
                .map(|text| ScalarValue::Text(text.into()))
                .map_err(|failed| ContractError::new(format!("XPath {:?}: {failed}", self.text())))
        };
        let Item::Atomic(value) = item else {
            return text();
        };
        Ok(match value.plain() {
            AtomicValue::Boolean(flag) => ScalarValue::Bool(*flag),
            // One past 64 bits is its digits, never one near it.
            AtomicValue::Integer(whole, _) => match whole.to_i64() {
                Some(whole) => ScalarValue::Integer(whole),
                None => return text(),
            },
            number if number.is_numeric() => match number.to_f64() {
                // Whole and within i64: the guard makes the cast exact.
                #[expect(
                    clippy::cast_possible_truncation,
                    reason = "whole and within i64: the guard makes the cast exact"
                )]
                Some(number) if number.fract() == 0.0 && number.abs() < 9.0e15 => {
                    ScalarValue::Integer(number as i64)
                }
                Some(number) => ScalarValue::Decimal(number),
                None => return text(),
            },
            _ => return text(),
        })
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use contract::fixture::stream;
    use xcore::XmipStreamId;

    const ORDER: &str = r#"<o:order xmlns:o="urn:example:order" currency="SEK">
  <o:id>A1</o:id><o:line><o:sku>X</o:sku><o:qty>2</o:qty></o:line>
  <o:line><o:sku>Y</o:sku><o:qty>3</o:qty></o:line></o:order>"#;

    fn order_namespaces() -> Namespaces {
        Namespaces::new().bind("o", "urn:example:order")
    }

    fn compiled(expression: &str) -> Result<Box<dyn CompiledExpression>, ContractError> {
        XPathLanguage.compile(expression, &order_namespaces())
    }

    fn id_in(document: &str) -> Option<ScalarValue> {
        let order = stream(document);
        compiled("/o:order/o:id")
            .expect("the expression should compile")
            .read(&Content::of(&order))
            .expect("the expression should read")
    }

    #[test]
    fn a_prefix_means_the_uri_the_configuration_binds_it_to_never_the_documents() {
        // Another prefix for the right URI matches.
        let other_prefix = ORDER
            .replace("o:", "ord:")
            .replace("xmlns:o=", "xmlns:ord=");
        assert_eq!(id_in(&other_prefix), Some(ScalarValue::Text("A1".into())));
        // The default namespace for the right URI matches.
        let default = r#"<order xmlns="urn:example:order"><id>A1</id></order>"#;
        assert_eq!(id_in(default), Some(ScalarValue::Text("A1".into())));
        // The same prefix bound to another URI does not.
        let other_uri = ORDER.replace("urn:example:order", "urn:example:invoice");
        assert_eq!(id_in(&other_uri), None);
        // And no namespace at all does not either.
        assert_eq!(id_in("<order><id>A1</id></order>"), None);
    }

    #[test]
    fn a_namespace_declared_below_the_root_is_found() {
        let below = r#"<envelope><body>
  <o:order xmlns:o="urn:example:order"><o:id>A1</o:id></o:order></body></envelope>"#;
        let order = stream(below);
        assert_eq!(
            compiled("/envelope/body/o:order/o:id")
                .expect("the expression should compile")
                .read(&Content::of(&order))
                .expect("the expression should read"),
            Some(ScalarValue::Text("A1".into()))
        );
    }

    #[test]
    fn a_prefix_the_namespaces_do_not_bind_is_refused_as_it_compiles() {
        let refused = compiled("/o:order/p:id[@q:x = 'r:s']")
            .map(drop)
            .expect_err("a prefix not bound should be refused");
        assert_eq!(
            refused.message,
            "XPath \"/o:order/p:id[@q:x = 'r:s']\": [XPST0081] namespace prefix 'p' is \
             not declared (line 1, column 10)"
        );
        let refused = XPathLanguage
            .compile("/o:order", &Namespaces::new())
            .map(drop)
            .expect_err("a prefix not bound should be refused");
        assert!(
            refused.message.contains("prefix 'o' is not declared"),
            "{}",
            refused.message
        );
        assert!(XPathLanguage.compile("/order", &Namespaces::new()).is_ok());
    }

    #[test]
    fn one_expression_under_two_bindings_reads_by_its_own() {
        let order = stream(ORDER);
        let content = Content::of(&order);
        let invoice = Namespaces::new().bind("o", "urn:example:invoice");
        let as_order = compiled("/o:order/o:id").expect("the expression should compile");
        let as_invoice = XPathLanguage
            .compile("/o:order/o:id", &invoice)
            .expect("the expression should compile");
        assert_eq!(
            as_order.read(&content).expect("the expression should read"),
            Some(ScalarValue::Text("A1".into()))
        );
        assert_eq!(
            as_invoice
                .read(&content)
                .expect("the expression should read"),
            None
        );
    }

    #[test]
    fn reads_the_first_node_or_the_computed_value() {
        let order = stream(ORDER);
        let content = Content::of(&order);
        let read = |p: &str| compiled(p)?.read(&content);
        assert_eq!(
            read("/o:order/o:id").expect("the expression should read"),
            Some(ScalarValue::Text("A1".into()))
        );
        assert_eq!(
            read("/o:order/@currency").expect("the expression should read"),
            Some(ScalarValue::Text("SEK".into()))
        );
        assert_eq!(
            read("count(//o:line)").expect("the expression should read"),
            Some(ScalarValue::Integer(2))
        );
        assert_eq!(
            read("sum(//o:qty) div 4").expect("the expression should read"),
            Some(ScalarValue::Decimal(1.25))
        );
        assert_eq!(
            read("//o:qty > 1").expect("the expression should read"),
            Some(ScalarValue::Bool(true))
        );
        assert_eq!(
            read("//o:nowhere").expect("the expression should read"),
            None
        );
        assert!(read("count(").is_err());
    }

    #[test]
    fn rewrites_element_text_and_attribute_values_into_a_new_stream() {
        let mut rewriting = Rewriting::of(&stream(ORDER), XmipStreamId::new(2));
        let mut write =
            |p: &str, v: ScalarValue| compiled(p).and_then(|c| c.write(&mut rewriting, v));
        write("//o:line[2]/o:qty", ScalarValue::Integer(9)).expect("the expression should write");
        write("/o:order/@currency", ScalarValue::Text("EUR".into()))
            .expect("the expression should write");
        assert!(write("//o:nowhere", ScalarValue::Null).is_err());
        assert!(write("count(//o:line)", ScalarValue::Null).is_err());
        assert!(write("/o:order/o:id", ScalarValue::Binary(vec![1])).is_err());
        let out = rewriting.finish().expect("the rewriting should finish");
        assert_eq!(out.id(), XmipStreamId::new(2));
        assert_eq!(out.media_type(), Some(codec::mime::XML));
        let back = Content::of(&out);
        let read = |p: &str| compiled(p)?.read(&back);
        assert_eq!(
            read("//o:line[2]/o:qty").expect("the expression should read"),
            Some(ScalarValue::Text("9".into()))
        );
        assert_eq!(
            read("/o:order/@currency").expect("the expression should read"),
            Some(ScalarValue::Text("EUR".into()))
        );
        assert_eq!(
            read("/o:order/o:id").expect("the expression should read"),
            Some(ScalarValue::Text("A1".into()))
        );
    }

    #[test]
    fn a_stream_that_is_not_xml_and_an_expression_that_does_not_compile_are_refused() {
        let broken = stream("<a><b></a>");
        let id = compiled("/a").expect("the expression should compile");
        assert!(id.read(&Content::of(&broken)).is_err());
        assert!(
            id.write(
                &mut Rewriting::of(&broken, XmipStreamId::new(1)),
                ScalarValue::Null
            )
            .is_err()
        );
        assert!(compiled("count(").is_err());
        assert!(compiled("").is_err());
        let doctype = stream("<!DOCTYPE a [<!ENTITY x \"y\">]><a>&x;</a>");
        assert!(id.read(&Content::of(&doctype)).is_err());
    }

    #[test]
    fn a_document_written_back_keeps_its_prefixes_namespaces_comments_and_instructions() {
        use codec::xml::tree::Node;
        let text = "<?xml version=\"1.0\"?><!-- head --><o:order xmlns:o=\"urn:example:order\" \
                    xmlns=\"urn:d\" xmlns:x=\"urn:x\" x:flag=\"1\"><line>t&amp;u</line>\
                    <?keep me?></o:order>";
        let bytes = <Document as path::Editable>::open(text.as_bytes())
            .and_then(path::Editable::into_bytes)
            .expect("the expression should write");
        let back = String::from_utf8(bytes).expect("the written XML should be UTF-8");
        let read = codec::xml::tree::Document::parse(&back).expect("the written XML should read");
        let root = read.root_element();
        assert_eq!(
            (root.name(), root.namespace()),
            ("o:order", Some("urn:example:order"))
        );
        assert_eq!(root.attribute_in("urn:x", "flag"), Some("1"), "{back}");
        let line = root
            .elements()
            .next()
            .expect("the order should hold a line");
        assert_eq!(
            (line.namespace(), line.text()),
            (Some("urn:d"), Some("t&u"))
        );
        assert!(read.root().children().any(Node::is_comment), "{back}");
        assert!(root.children().any(|node| node.name() == "keep"), "{back}");
    }

    #[test]
    fn an_expression_of_xpath_3_1_reads_what_1_0_could_not() {
        let order = stream(ORDER);
        let content = Content::of(&order);
        let read = |p: &str| compiled(p)?.read(&content);
        for (expression, value) in [
            ("string-join(//o:sku, '+')", "X+Y"),
            ("upper-case(/o:order/@currency) ! lower-case(.)", "sek"),
            ("(//o:line[o:qty > 2]/o:sku, 'none')[1]", "Y"),
            (
                "xs:date('2026-12-29') + xs:dayTimeDuration('P3D')",
                "2027-01-01",
            ),
            ("99999999999999999999", "99999999999999999999"),
        ] {
            let found = read(expression).expect("the expression should read");
            assert_eq!(found, Some(ScalarValue::Text(value.into())), "{expression}");
        }
        for beside in [
            "doc('file:///etc/hosts')",
            "unparsed-text('file:///etc/hosts')",
        ] {
            assert!(
                read(beside).is_err(),
                "{beside} reads nothing beside the Message"
            );
        }
    }

    #[test]
    fn an_expression_a_document_makes_cubic_ends() {
        let deep = format!("{}{}", "<a>".repeat(60), "</a>".repeat(60)).repeat(40);
        let deep = stream(&format!("<r>{deep}</r>"));
        let hostile = compiled("count(for $x in //a, $y in //a, $z in //a return $x)")
            .expect("the expression should compile");
        let refused = hostile
            .read(&Content::of(&deep))
            .expect_err("it should end");
        assert!(refused.message.contains("XPDY0130"), "{}", refused.message);
    }

    /// `text` with each of `writes` put into it.
    fn rewritten(text: &str, writes: &[(&str, &str)]) -> Result<String, ContractError> {
        let mut rewriting = Rewriting::of(&stream(text), XmipStreamId::new(2));
        for (expression, value) in writes {
            XPathLanguage
                .compile(expression, &Namespaces::new())?
                .write(&mut rewriting, ScalarValue::Text(xcore::Word::given(value)))?;
        }
        let out = rewriting.finish()?;
        Ok(String::from_utf8_lossy(out.load()?).into_owned())
    }

    #[test]
    fn a_write_changes_its_own_bytes_and_no_other() {
        let text = "<?xml version='1.0'?>\n<!-- head --><a  x = 'l'\ty=\"2\" ><b/>\n\
                    <c>old<d/></c><![CDATA[<k>]]><e >1</e ></a>\n<?keep me?>";
        let written = rewritten(
            text,
            &[
                ("/a/@x", "it's \"5\"\n"),
                ("/a/b", "<new>"),
                ("/a/c", "t&u"),
                ("/a/e", ""),
            ],
        );
        let written = written.expect("the writes should be put in");
        assert_eq!(
            written,
            "<?xml version='1.0'?>\n<!-- head --><a  x = 'it&apos;s &quot;5&quot;&#10;'\
             \ty=\"2\" ><b>&lt;new&gt;</b>\n<c>t&amp;u</c><![CDATA[<k>]]><e ></e ></a>\n<?keep me?>"
        );
    }

    #[test]
    fn the_order_of_two_writes_says_nothing_and_one_inside_another_is_refused() {
        let text = "<a><b k='1'>x</b><b k='2'>y</b></a>";
        let first = [("/a/b[@k = '1']/@k", "2"), ("/a/b[@k = '2']", "z")];
        let second = [first[1], first[0]];
        let expected = "<a><b k='2'>x</b><b k='2'>z</b></a>";
        for writes in [first, second] {
            assert_eq!(
                rewritten(text, &writes).expect("the writes should be put in"),
                expected
            );
        }
        let last = rewritten(text, &[("/a/b[1]", "q"), ("/a/b[1]", "r"), ("/a", "s")]);
        assert_eq!(last.expect("the writes should be put in"), "<a>s</a>");
        let refused = rewritten(text, &[("/a", "s"), ("/a/b[1]", "q")])
            .expect_err("what it names is replaced");
        assert!(
            refused.message.contains("inside an element another write"),
            "{}",
            refused.message
        );
        assert!(rewritten(text, &[("/a/b/text()", "q")]).is_err());
        assert!(
            rewritten(text, &[("/a", "\u{0}")]).is_err(),
            "no XML has it"
        );
    }

    #[test]
    fn what_a_named_encoding_may_not_hold_is_written_by_its_number() {
        let latin = "<?xml version='1.0' encoding='ISO-8859-1'?><a/>";
        assert_eq!(
            rewritten(latin, &[("/a", "å")]).expect("the write should be put in"),
            "<?xml version='1.0' encoding='ISO-8859-1'?><a>&#229;</a>"
        );
        let unicode = latin.replace("ISO-8859-1", "UTF-8");
        assert!(
            rewritten(&unicode, &[("/a", "å")])
                .expect("the write should be put in")
                .ends_with("<a>å</a>")
        );
    }
}
