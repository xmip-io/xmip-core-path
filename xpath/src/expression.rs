//! An `XPath` 3.1 expression: compiled once, where configuration gives it,
//! and used by every thread that evaluates it.
//!
//! A prefix binds through the namespaces it was compiled with and never
//! through the document (ADR-0066, amendment 2026-11-08), and one the
//! namespaces do not bind is refused as it compiles.

use contract::ContractError;
use path::Namespaces;
use xml_engine::{EvaluationLimits, Sequence, XPath};

use crate::document::Document;

/// An expression compiled, with the namespaces its prefixes bind through.
#[derive(Debug)]
pub struct Expression {
    compiled: xml_engine::Expression,
}

impl Expression {
    /// `text` compiled, its prefixes bound by `namespaces`.
    ///
    /// # Errors
    /// It does not compile, or uses a prefix `namespaces` does not bind.
    pub fn compile(text: &str, namespaces: &Namespaces) -> Result<Self, ContractError> {
        let refused =
            |refused: xml_engine::Error| ContractError::new(format!("XPath {text:?}: {refused}"));
        let mut builder = XPath::builder();
        for (prefix, uri) in namespaces.iter() {
            builder = builder.namespace(prefix, uri).map_err(refused)?;
        }
        let compiled = builder.compile(text).map_err(refused)?;
        Ok(Self { compiled })
    }

    /// The expression as written.
    #[must_use]
    pub fn text(&self) -> &str {
        self.compiled.source()
    }

    /// Its value over `document`. It reads nothing beside the document: no
    /// file, no address and no environment variable.
    pub(crate) fn evaluate(&self, document: &Document) -> Result<Sequence, ContractError> {
        let mut limits = EvaluationLimits::default();
        limits.max_steps = document.steps();
        self.compiled
            .context()
            .item(document.root())
            .limits(limits)
            .evaluate()
            .map_err(|failed| ContractError::new(format!("XPath {:?}: {failed}", self.text())))
    }
}
