# Upgrading to a new upstream version

How the settings catalog and the engine support move to a new Bambu Studio or OrcaSlicer version. Slicenv slices with
both engines and keeps several versions side by side ([ENGINE-PACKAGES.md](ENGINE-PACKAGES.md)); the versions a feature
was checked with are listed in [TESTING.md](TESTING.md) and the document of that feature. The provenance and counts of
the generated catalogs are in [`crates/settings/README.md`](../crates/settings/README.md).

## Repeatable upstream upgrade workflow

1. Record the exact upstream repository, release/tag, commit SHA, release channel, and date. For Orca, inspect the release page and tag; for Bambu, record both the source snapshot and installed CLI/preset version. Do not use a floating `master` as provenance.
2. Fetch/check out the candidate in a separate source directory. Keep generated output separate from committed Bambu output. Preserve the existing system preset directory as read-only.
3. Generate source metadata with the current standard-library generator and review diagnostics/counts. Reject generation if expressions/layout calls are unparsed; do not treat a higher option count as completion.
4. Compare option keys, wire types, defaults, bounds, enum values, scopes, page/group placement, and localized strings against the current catalog. Classify each difference as add/change/remove/rename/obsolete; preserve legacy keys with provenance instead of silently dropping preset values.

For a readable deterministic metadata diff, run `python3 -I crates/settings/tools/compare_catalogs.py crates/settings/schema /tmp/settings-orca` after generating the candidate catalog; omit `--output FILE` to print Markdown to stdout, or pass it to save a report. The tool compares options, ordered layout locations, and extraction provenance. It is a metadata comparison only and does not establish support in the active slicer engine.

5. For each accepted setting, verify its engine owner. Record whether the CLI of that engine recognizes and applies it: each engine has its own catalog, and an Orca-only setting does not belong in the Bambu one.
6. Review behavior separately: port or intentionally omit option enable/visibility rules, printer capability checks, cross-option corrections, and widget filtering. Generated schema metadata does not implement these frontend behaviors.
7. Run the generator's own fixture tests and settings tests when integrating a change. Then check preset coverage and load/save round trips using copied fixtures. Never refresh committed fixtures from the user's installed config implicitly.
8. For engine or profile changes, slice the same representative A1 projects with a pinned baseline and candidate binary; compare success/failure, G-code/config payloads, time/weight, and relevant geometry. Document nondeterminism and known headless-thumbnail limitations; do not claim GUI or physical-print validation from CLI-only results.
9. Update `crates/settings/README.md`, extraction provenance, and this document with the adopted source and limitations. Keep a short upgrade diff/report so the next release review starts from explicit evidence.

## Installed printer catalogs

Which profiles an engine gets, and in which order they are searched, is described in [PROFILE-LIBRARY.md](PROFILE-LIBRARY.md). A catalog is loaded as one coherent tree: same-named base templates from Bambu and Orca are never merged, because a child profile could otherwise inherit the wrong start G-code. Inspect the coverage without slicing or changing configuration:

```sh
cargo run -p slicer --example profiles
cargo run -p slicer --example slice -- /absolute/path/project.3mf 1 'Bambu Lab A1 mini 0.4 nozzle'
```
