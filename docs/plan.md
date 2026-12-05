# Portfolio position

This file has the shape `projecthub shells generate` gives generated projects, written by hand because `httpkit` is **not
yet registered** in `D:\code\PORTFOLIO.md`. When it is registered, regenerate this file from the portfolio plan and discard
this one. Two documents govern this project and they govern different things: the obligation table in
[../ROADMAP.md](../ROADMAP.md) governs protocol work - which rows exist, and what evidence closes one - and this file
governs sequencing, which is which wave this project sits in, what has to exist before it can ship behaviour, and what must
not be started while it is unfinished. `PORTFOLIO.md` at the workspace root is the authority on both.

## Position

**Tier: not assigned. Wave: not assigned.** Registration in `PORTFOLIO.md` has not happened and this work does not edit the
workspace root repository (owner decision D11 in `ROADMAP.md`). The practical position is that of a shared library for
`pxekit`: it exists so `pxekit-http` can stop being the only HTTP implementation in the workspace that is specific to one
use, and so any later HTTP server in the portfolio starts from a framing core that has been tested against hostile input.

## Depends on

- **No other project in the workspace.** `std` only, no `unsafe`, no third-party crate. This is the portfolio's rule for
  first-party Rust (`docs/sources.md`).
- **Nothing blocks M0 to M6.** The only external dependency of the plan is on sources: the IANA registries (`src.iana`) and
  the not-yet-read sections marked with a dagger in `ROADMAP.md`.
- **The pxekit stack passing end to end** blocks M7 only (`mig.gate`, `docs/migration.md`).

## Consumed by

- **pxekit** (`pxekit-http`): the first consumer, after M7. Until then `pxekit-http` is self-contained on its branch `http`
  and nothing here changes it.
- **Possible, not planned:** an RD Gateway or RPC-over-HTTP server in the `rdpkit` family (`docs/sources.md`, owner decision
  D15). No other consumer is named; none is invented here.
- **Sibling, not a dependency:** `tlskit` supplies TLS to a program that composes the two (`PLAN.md`, `conn.tls.seam`).

## Sequencing rules

- At most two projects in the portfolio carry real effort at once; check `PORTFOLIO.md` before starting M1.
- The first code is the stub file (`plan.stubs`); no module is written before every row has a named, failing test.
- M1 and M2 are the security-critical milestones and are not interleaved with M5: the smuggling and header-size rows close
  over the head parser and the body framer before any file is served.
- Do not start M7 before `mig.gate` passes: a migration over an unproven core replaces a working implementation with an
  unfinished one.
- No row is closed on a source marked with a dagger; read the section first (`src.read-daggers`).

Protocol facts come from `docs/rfc-map.md` and the RFC Editor record, never from memory. This file positions the work; it is
not a source for anything a row cites.
