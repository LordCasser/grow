# Verification: consolidate-pdf-and-html-parsers

## Automated Checks

- `cargo tree --locked -p cli -i pdf` → `did not match any packages` (eliminated `pdf`, `pdf_derive`, `datasize`, `jbig2dec`, `jpeg2k`)
- `cargo tree --locked -p cli -i scraper` → `did not match any packages`
- `cargo tree --locked -p cli -i selectors` → `did not match any packages`
- `cargo tree --locked -p cli -i cssparser` → `did not match any packages`
- `cargo tree --locked -p cli -i html5ever` → single version `html5ever v0.38.0` (`htmd v0.5.5` + `markup5ever_rcdom v0.38.0+unofficial`; zero `html5ever 0.39`)
- `cargo tree --locked -p cli -i lopdf` → single version `lopdf v0.42.0` shared by `pdf-inspector v1.17.0` and `tools`
- `cargo tree --locked -p cli -i anydoc` → `anydoc v0.2.5`
- `cargo test --locked -p tools --lib -- read_file::pdf` → **16 passed, 0 failed** (including LZW multi-chunk EarlyChange 1 & 0 + bomb cap, ASCII85/ASCIIHex/RunLength happy + cap, PNG predictors 0–4 + truncation, TIFF predictor 2 + indirect `/DecodeParms`, inherited inline `/Resources` + abbreviated `/DCT`, zlib decompression bomb cap, `DeviceCMYK` + `ICCBased` + `Indexed` compressed stream lookup + Indexed output-bytes cap, owner-encrypted empty-password decryption, user-password rejection, Form XObject DAG/cycle deduplication, dangling `/Filter` & `/DecodeParms` ref rejection + chain cap)
- `cargo test --locked -p tools --lib -- web_fetch::client` → **62 passed, 0 failed** (including root `<html>` protection, case-sensitive `class`/`id` matching, nested noisy DOM pruning, boilerplate stripping, oversized HTML markdown persistence)
- `cargo test --locked -p tools --lib --quiet` → **2093 passed, 0 failed, 7 ignored**
- `cargo check --locked -p cli --bin grow` → **0 warnings, 0 errors**

## Independent Code Review

- Reviewed by `software-architect` subagent (`f07a7b2c-920c-4ba0-941d-fe204b357eb7`).
- Initial review caught 1 Blocking (`decode_lzw_bounded` draining loop), 4 Important (Form XObject DAG/lazy decoding, Indexed expanded output cap, strict `/Filter` & `/DecodeParms` ref handling + chain cap, filter/predictor/colorspace test coverage), and 3 Minor items.
- All 8 items remediated and verified clean with final verdict **LGTM**.
