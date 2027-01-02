# xmip-core-path-xpath

The `xpath` path technology, a technology of
[xmip-core-path](https://github.com/xmip-io/xmip-core-path). It carries
`XPathLanguage`, the `PathLanguage` for the language `xpath`: an expression is
compiled once, with configuration, and every thread evaluates that one; the
document is read once per Message, by the Contract, the paths and the stylesheet
together, and a rewrite reads once.

It is XPath 3.1: an expression that selects nodes
yields the first node's string value, one that computes its number, boolean
or string, and a write replaces an element's text or an attribute's value,
creating neither and changing no other byte. Several writes are placed
against the document as it arrived and put in at once, so their order says
nothing, and one inside an element another replaces is refused. Promote reads through it, demote writes through it to
produce a new Stream (ADR-0013), route and process read.

A prefix resolves through the Path's `namespaces` and never through the
document, so `/o:order` reads the URI (Uniform Resource Identifier) the
configuration gave `o` whatever prefix a document writes for it; a prefix
the table does not bind is refused as the expression compiles (ADR-0066,
amendment 2026-11-08).

The document is held well-formed by the estate's one XML (Extensible Markup
Language) reader, `xmip-core-library-codec`'s, and only then read into the
model of the estate's XML engine, which evaluates (ADR-0066, amendment
2026-12-29). An evaluation has as many steps as a document of its length has a
claim to, and is refused past them.

## Verification

Run `cargo test --locked -p xmip-core-path-xpath` from the Xmip workspace.
