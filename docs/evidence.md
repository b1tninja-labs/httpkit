# Evidence for the `[ok]` rows

Written 2026-12-05, at the extraction of `pxekit-http` (`D:\code\pxekit`, `main`, crate `crates/pxekit-http`) into httpkit.
An `[ok]` row in `ROADMAP.md` names tests that exist and pass, and says which one-expression mutation of `src/` was shown to
make one of them fail.

## What was done

- The sans-I/O core (`request`, `response`, `range`, `sandbox`, `session`, `provider`) and its tests were copied from
  `pxekit-http` on `main` with the crate name changed. The only code change is the content-type hook: `Config::content_types`
  is a function pointer (`ContentTypeFn`, default `octet_stream`) instead of the UEFI-specific `ContentTypePolicy`.
  `bootfile`, `content_type` (the `Uefi` labels) and their tests stayed in `pxekit-http`; so did the test
  `boot_url_name_length_limit_is_inclusive`.
- One test was added: `hostile_smuggling.rs::content_length_decimal_point_unit_and_embedded_forms_are_refused`, so that row
  `smug.cl-forms` names every form it lists.
- The seeded loops read `HTTPKIT_FUZZ_ITERATIONS` (was `PXEKIT_FUZZ_ITERATIONS`).

## The mutation re-run

The 87-mutant table of `D:\code\pxekit\docs\sweeps\http.md` (ids R, S, G, P, B; O01 is `bootfile.rs`, not ported) was run again against
this crate, one mutant at a time in a copy outside both repositories, each with a full `cargo test`. Result: **83 run, 77
killed, 6 survived (R06, R07, R09, R17, R33, G03), 0 unlocated, 0 compile errors**, and the six survivors are exactly the six
the original table calls equivalent. Per-mutant outcome and first failing test: the notes folder of the extraction session
(`mutants-httpkit.md`). A baseline run without mutation passed before the first mutant. S01, S19 and S21 were located by hand,
because `session.rs` changed shape in the port; all three were killed.

One mutant was written for this extraction: **M1**, in `request.rs::check_framing`, `if !cl_values.is_empty() ||
version == Version::Http10 {` became `if version == Version::Http10 {`, so a `Transfer-Encoding` plus `Content-Length`
request on HTTP/1.1 is answered 501 instead of 400. `framing_ambiguity_is_refused_and_nothing_behind_it_is_answered` failed;
the file was restored.

## Rows closed

Thirty-six rows: `msg.preface-crlf`, `msg.crlf`, `msg.fields.syntax`, `msg.fields.ws-colon`, `msg.fields.obs-fold`,
`msg.fields.values`, `msg.host`, `hdr.line`, `hdr.count`, `hdr.total`, `body.te-cl`, `body.te-http10`, `smug.cl-dup`,
`smug.cl-forms`, `smug.cl-te`, `smug.lf-only`, `smug.nul-ctl`, `smug.ws-colon`, `smug.obs-fold`, `smug.host-absolute`,
`smug.after-error`, `smug.http10-te`, `resp.splitting`, `resp.allow`, `resp.head`, `conn.keepalive`, `conn.order`,
`target.split`, `target.decode`, `target.query`, `target.sandbox`, `res.provider`, `res.get-head`, `res.range.single`,
`res.range.unsatisfiable`, `res.range.ignored`. Two rows (`smug.cr-only`, `smug.nul-ctl`) were narrowed first (only `smug.nul-ctl` is closed): their text
named chunk framing, extensions and trailers, which no decoder here reads, so those parts now point at the chunked rows.

## Rows the code partly satisfies and that stay `[open]`

A row stays `[open]` when its text asks for something the extracted code does not do, even if most of it is built:

| Row | Built | Not built |
|---|---|---|
| `msg.reqline`, `msg.method`, `msg.version`, `msg.target.forms` | the behaviour in the README | `src.iana` is not done (known-method set provisional); `Strictness` does not exist |
| `hdr.reqline` | 414 for a long line, 8192 default | the 501 for a long method; the long-method case is not pinned |
| `hdr.status` | 414 and 431 as `pxekit-http` sends them | owner decision D2 is open |
| `hdr.buffer`, `hdr.numerals` | input cap `max_head + 1`, saturating numerals | the body window, a stated width for every numeral |
| `body.cl`, `body.te.*`, `body.chunked.*`, `body.stream`, `smug.chunk-*`, `smug.te-obfuscation` | refusal of any positive `Content-Length` (400) and of any `Transfer-Encoding` (501, or 400 with `Content-Length`) | request bodies are not read; `chunked` is not decoded; `te.reject` and `te-obfuscation` expect other statuses |
| `smug.cr-only`, `smug.line-start-ws`, `smug.reqline-ws`, `smug.host-dup`, `smug.version-forms`, `smug.method-forms`, `smug.head-get-body`, `smug.leftover` | most shapes are in the corpus | no one-expression mutation that only this row's shape can reach, or a shape the row lists is not in the corpus |
| `conn.upgrade`, `conn.tls.refused`, `conn.close`, `conn.timeouts` | `Upgrade` ignored; a ClientHello is 400 and close | no event, staged close, or deadline API; no mutation of "ignored" |
| `res.range.multi`, `res.range.dos`, `res.content-type`, `res.methods` | whole file with 200; a function hook | owner decision D5; `Limits::max_ranges`; the hook is a function pointer |
| `hostile.truncate`, `hostile.alloc`, `hostile.fuzz`, `hostile.differential`, `hostile.amplify` | prefix, splitting, mutation and size tests exist | the rows name parsers and fixtures that are not built (chunked decoder, every `smug.*` fixture) |
| `resp.*` (others), `target.dots`, `target.alias`, `target.profile` | the 400/404/405/414/416/431/500/501/505 set | the rest of the row text |

## Later additions (same day)

Four further pieces of work were done by subagents in separate worktrees and merged, each with its own mutation sweep and
evidence file: the chunked request-body decoder (`docs/evidence-chunked.md`: 85 mutants, 83 killed, 2 equivalent), the
HTTP-date formatter and chunked response encoder (`docs/evidence-response.md`: 84 mutants, 84 killed), the corpus for the
remaining smuggling and request-line rows with one code fix (`docs/evidence-rows.md`: 46 mutants, 43 killed, 1 killed by a
hang, 2 equivalent), and the `httpkit-cli` crate (`serve`, `check`; 47 tests; its containment check and head timeout were each
broken once). `Session::set_time` makes the `Date` row closable (mutant: `status.code() >= 200` to `>= 400`, killed by
`date_is_sent_only_when_the_caller_supplies_a_time`).

The decoder is **not yet wired into `Session`**: request bodies are still refused, so `body.cl`, `body.te.*`, `body.stream`,
`body.refused` and `smug.cl-te` style framing of bodies remain as described above. `resp.chunked` is partly satisfied (the
encoder exists; no response uses it).

Rows closed after the first table: `body.chunked.ext`, `body.chunked.trailer`, `smug.chunk-size`, `smug.chunk-framing`,
`hdr.chunk-ext-size`, `hdr.trailer-size`, `hdr.chunk-count`, `smug.cr-only`, `smug.line-start-ws`, `smug.reqline-ws`,
`smug.no-autocorrect`, `smug.host-dup`, `smug.version-forms`, `smug.method-forms`, `smug.leftover`, `msg.reqline`,
`msg.version`, `msg.target.forms` (its `res.options` alternative is not built), `hdr.reqline` (its text was narrowed to what
the code does: 501 only when the method alone exceeds the limit), `resp.date`. `msg.method` stays open: its known-method set
comes from `src.iana`.

## The 0.2.0 round (2026-12-13)

Three subagents: request bodies (`docs/evidence-bodies.md`, 78 mutants, 74 killed), the precondition evaluator
(`docs/evidence-cond.md`, 131 mutants, 129 killed) and hostile-input tests (`docs/evidence-hostile.md`). Wiring the
evaluator into `Session` and two fixes were done after the merge, and broken once each: M3, M4 (the final-coding checks in
`request.rs::check_framing`), M5 (`If-Range` ignored), M6 (no `Last-Modified` clamp), M7 (206 keeps its representation
fields), M8 (a 412 sent as another status). All were caught. `B06` of the bodies sweep was re-run after a sibling's log
overwrite and is still killed.
