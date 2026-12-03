# Design: consolidate-pdf-and-html-parsers

## PDF Image Extraction on `lopdf 0.42`

To avoid known `lopdf` pitfalls:
- **Never call `lopdf::Stream::decompressed_content()`**: it allocates unbounded output (OOM on zlib bombs), ignores indirect or array `/DecodeParms`, misses TIFF Predictor 2 and abbreviated PDF filter names (`Fl`, `DCT`, `LZW`, `A85`, `AHx`, `RL`), and silently falls back on filter errors.
- **Bounded filter pipeline**: compute both input and expanded output byte budgets from image geometry (`width * height * sample_components` and `width * height * output_components`, hard-capped at 64 MiB), reject absurd dimensions (`width * height > 178_956_970`) before decoding, cap `/Filter` chains (`MAX_FILTER_CHAIN = 8`) and reject unresolved indirect `/Filter` or `/DecodeParms` references, short-circuit terminal `DCTDecode`/`DCT` to raw JPEG bytes, and enforce `.take(max_bytes + 1)` on `flate2` / byte-capped output buffers on `weezl` LZW, ASCII85, ASCIIHex, RunLength, TIFF Predictor 2, and PNG Predictor 10–15. (`JPXDecode` / JPEG2000 is intentionally unsupported after dropping `pdf`/`jpeg2k` and skips cleanly with a warning.)
- **Never call `Document::get_page_resources()`**: it skips inline inherited `/Resources` dictionaries on ancestor `/Pages` nodes. Instead, walk `/Parent` manually (cycle-guarded and depth-bounded), dereferencing indirect `/Resources` and `/XObject` dictionaries at each level, keep `visited_forms` and `visited_images` monotonic per page so Form XObject DAGs stay linear, and decode image candidates lazily after sorting by area.
- **Single-pass empty-password loading**: load PDFs via `Document::load_mem_with_options(bytes, LoadOptions::with_password(""))` so unencrypted PDFs parse without encryption overhead, owner-encrypted (empty user password) PDFs decrypt streams and unpack `ObjStm` in one pass, and user-password-protected PDFs fail cleanly with `InvalidPassword`.

## Single-Pass HTML Noise Pruning on `htmd 0.5.5` + `markup5ever_rcdom 0.38`

- `htmd 0.5.5` exposes `html_to_tree(&self, html) -> io::Result<Rc<Node>>` and `tree_to_markdown(&self, tree) -> String`, using `html5ever 0.38` + `markup5ever_rcdom 0.38`.
- `prune_noisy_dom(&tree)` identifies the document's first `Element` child (`<html>`) and refuses to detach it (`Rc::ptr_eq`), removes elements whose tag is `nav`/`header`/`footer` or whose `class`/`id` attribute contains case-sensitive substrings `cookie`/`sidebar`/`ad-`/`advert`, and always drops the `RefMut` from `children.borrow_mut().retain(...)` before recursing into surviving children to prevent `RefCell` borrow panics.
- Dropping `scraper 0.27` removes the duplicate `html5ever 0.39` + `selectors` + `cssparser` + `ego-tree` graph completely and eliminates double HTML parse/serialize overhead in `web_fetch`.
