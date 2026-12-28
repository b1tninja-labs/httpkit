# Publishing to crates.io

Both crates are on crates.io at 0.2.0. A release is a `v<version>` tag on a pushed commit, which runs
`.github/workflows/release.yml`; the first-publish steps below are done and are kept for the record. The procedure is the owner's runbook
(`D:\temp\claude\PUBLISHING-RUNBOOK.md`); this page records what is specific to httpkit.

## What publishes

| Member | Published? | Why |
|---|---|---|
| `httpkit` (`crates/httpkit`) | yes, first | the library: std only, no dependencies, no `unsafe`, sans-I/O |
| `httpkit-cli` (`crates/httpkit-cli`) | yes, second | the tool (binary `httpkit`): `serve`, `check`; depends on `httpkit` by `version` and `path` |

## What ships

Each manifest carries an `include` allow-list: `src/**`, `tests/**`, `README.md`, `CHANGELOG.md`, `LICENSE` (the CLI:
`src/**`, `tests/**`, `README.md`). Not shipped: `AGENTS.md`, `.github/`, `docs/`, `PLAN.md`, `ROADMAP.md`, any capture or
fetched specification text (none exists in the repository). `cargo package --list -p httpkit` is the check.

## Before the first publish

1. `README.md` and `CHANGELOG.md` and `LICENSE` exist in `crates/httpkit/` (they are copies of the root files; edit both).
2. The crate name is free on crates.io (`curl -H "User-Agent: crate-check" https://crates.io/api/v1/crates/httpkit`).
3. The tree is clean and pushed; `repository` in both manifests points at the real repository.
4. Remove `publish = false` (and its comment) in a commit, only at publish time.
5. Trusted publisher entry on crates.io for both crates: repository `httpkit`, workflow `release.yml`, environment `release`.
