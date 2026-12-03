# Change: consolidate-pdf-and-html-parsers

## Why

Grow currently links duplicate parser stacks for both PDF and HTML inside `crates/codegen/tools`:
1. **Duplicate PDF stack**: `pdf-inspector` (and `anydoc`) already link `lopdf 0.42`, while `read_file/pdf.rs` pulls a separate `pdf = "0.10.0"` parser (`pdf` + `pdf_derive` + `datasize` + `jbig2dec` + `jpeg2k` + `simd-adler32`, etc.) solely to walk page `/XObject` image streams.
2. **Duplicate HTML stack**: `web_fetch/client.rs` uses `htmd` (`html5ever 0.38` + `markup5ever_rcdom 0.38`) for HTML-to-Markdown conversion, yet pulls `scraper = "0.27"` (`html5ever 0.39` + `selectors` + `cssparser` + `ego-tree`) solely for an 11-selector noise-pruning pre-pass (`clean_html`) that parses, detaches nodes, re-serializes HTML, and forces `htmd` to parse the document a second time.
3. **Outdated `anydoc` patch version**: `anydoc 0.2.4` precedes `0.2.5` bug fixes while keeping the same public API and dependency graph.

This change is an internal parser consolidation preserving existing `read_file` PDF and `web_fetch` HTML-to-Markdown behavior and external contracts; `.openspec.yaml` sets `skip_specs: true`.

## What Changes

- Remove `pdf = "0.10.0"` from workspace and `tools`; rewrite `crates/codegen/tools/src/implementations/read_file/pdf.rs` image extraction directly on the already-linked `lopdf 0.42` with output-bounded decompression (`flate2` + `weezl` + pure-Rust ASCII85/ASCIIHex/RunLength), single-pass empty-password decryption (`LoadOptions::with_password("")`), manual `/Parent` `/Resources` inheritance walk (inline and indirect), monotonic DAG/cycle-safe Form XObject traversal with lazy top-N image decoding, strict indirect/array `/Filter` & `/DecodeParms` resolution, TIFF Predictor 2 and PNG predictors, abbreviated filter names (`Fl`/`DCT`/`LZW`/`A85`/`AHx`/`RL`), and `ICCBased`/`Indexed` stream color spaces.
- Remove `scraper = "0.27"` from workspace and `tools`; bump `htmd` to `"0.5.5"` and add direct `markup5ever_rcdom = "0.38"` in `tools`; rewrite `web_fetch/client.rs` noise stripping as a single-pass in-place DOM prune on `htmd::HtmlToMarkdown::html_to_tree` → `prune_noisy_dom` → `tree_to_markdown`, preserving root `<html>` protection and exact case-sensitive substring matching on `class`/`id`.
- Bump `anydoc` from `"0.2.4"` to `"0.2.5"` in `crates/codegen/tools/Cargo.toml`.
- Add adversarial unit tests covering PDF decompression bombs, owner-encrypted empty-password PDFs, inherited inline `/Resources`, indirect `/DecodeParms`, TIFF Predictor 2, abbreviated filters, `<html class="advert">`, case sensitivity, and nested noisy DOM elements.

## Impact

- Affected specs: None (`skip_specs: true`).
- Affected code: `Cargo.toml`, `Cargo.lock`, `crates/codegen/tools/Cargo.toml`, `crates/codegen/tools/src/implementations/read_file/pdf.rs`, `crates/codegen/tools/src/implementations/grow_build/web_fetch/client.rs`.
