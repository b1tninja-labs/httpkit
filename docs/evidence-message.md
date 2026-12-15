# Evidence for the source rows, `msg.octets`, `msg.method`, `msg.fields.combine` and `resp.errors`

Written 2026-12-14. Read through the primarysource tools that day: RFC 9110 4.2.4, 5.2, 5.3, 5.5, 5.6.1.2, 5.6.7, 6.2,
7.4, 7.8, 8.3, 9.1, 9.3.1, 9.3.7, 10.1.4, 13.1, 13.2, 14.1.2, 14.3, 15.3.7, 15.5.5, 15.5.12, 15.5.14, 15.6.6; RFC 9112
2.2, 3.1, 3.2, 4, 8, C.2.2; RFC 3986 2.1, 2.4, 3, 5.2.4, 7.2; RFC 9931 6, 8; RFC 10008 2; RFC 10036 1, 3; the IANA method
and status registries (same file hashes as in `registries.md`); `w3c:url` 1.3, 4.1, 4.4 and `w3c:fetch` 2.2.1, 2.2.2.

## What changed in the code

- `parse_head` (and so both body policies) refuses `Content-Type` lines with differing values with
  `ParseError::BadFieldLine`, `400` and close. Before, the request was served.
- `Request::combined_header` is new.
- `msg.octets`, `msg.method` and `resp.errors` needed no change to the code.

## Mutants

One change per mutant, made in the worktree, `cargo test --test rows_sources --test rows_message --no-fail-fast`, file
restored. Every mutant was killed; tests are in `crates/httpkit/tests/`.

| Id | Mutation | Failing tests |
|---|---|---|
| V1 | `QUERY` added to the known, unserved methods | `src_iana_every_registered_method_is_in_its_frozen_class` |
| V2 | the `414` reason phrase changed | `src_iana_status_reasons_are_the_registry_descriptions`, `resp_errors_..` |
| V3 | the `Content-Type` check removed (also F2) | `src_iana_the_frozen_singleton_fields`, `msg_fields_combine_differing_singletons_..` |
| V4 | as V1 | `src_new_rfcs_query_is_501_..` |
| V5 | a request with `Incremental` refused | `src_new_rfcs_incremental_changes_nothing` |
| V6 | `[` and `]` allowed in a path | `src_client_view_targets_a_browser_sends` |
| V7 | `Range` ignored when `Accept-Encoding` is present | `src_client_view_fields_and_methods_a_browser_sends` |
| V8 | a dagger put back on a row | `src_read_daggers_no_row_cites_an_unread_section` |
| O1 | octets above 0x7F let through, an undecodable line tolerated | `msg_octets_every_high_octet_..` |
| O2 | an LF after a lead octet not treated as an LF | `msg_octets_a_line_feed_behind_a_lead_octet_..` |
| O3 | the request-line limit counted in characters | `msg_octets_limits_count_octets_not_characters` |
| O3b | the head limit counted in characters | the same |
| T1 | `PATCH` dropped from the known methods | `msg_method_..`, `src_iana_every_registered_method_..` |
| T2 | `405` sent without `Allow` | `msg_method_..` |
| F1 | lines combined with `,` and no SP | `msg_fields_combine_list_lines_are_joined_..` |
| F3 | `Content-Type` values compared without case | `msg_fields_combine_differing_singletons_..` |
| F4 | a conflict refused before the section is complete | `msg_fields_combine_is_judged_only_once_..` |
| E1 | `416` closes the connection | `resp_errors_..` |
| E2 | the `408` reason phrase changed | `resp_errors_..` |
| E3 | the code dropped from the error body | `resp_errors_..` |
