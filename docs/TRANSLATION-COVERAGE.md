# English translation coverage

The English catalog is [`crates/app/locales/en.json`](../crates/app/locales/en.json), a flat UTF-8 JSON object keyed by exact Ukrainian source strings. Keep Rust formatting placeholders and exception markers intact in translated values; format strings are looked up by their source template. The catalog includes the language chooser labels `Мова`, `Українська`, and `Мова інтерфейсу`.

## Audited source scope

Run `python3 crates/app/tools/check_translations.py` from any directory to check literal source-key presence. It recursively scans the Rust files under `crates/*/src` of every crate except `perf`, whose text is console output of the benchmarks, and except `crates/app/src/i18n.rs`. The scan masks comments and `#[cfg(test)]` modules (also `#[cfg(all(test, …))]`), and compares the runtime value of a literal, with `\n`, `\"` and line continuations resolved. Logger payloads, panic messages (`expect`, `unreachable!`, `panic!`), fake-device labels, and interpolation fragments are excluded because they are not standalone translated display strings.

The cloud control and cover validation templates are included as source keys, with format placeholders retained. Presence in the catalog does not itself translate an error: the headless crates return formatted `anyhow` errors in Ukrainian, and the app translates them where it shows them, with `i18n::tr_error` (each link of the chain) or `i18n::tr_rendered`. A rendered text is matched against a template only when the template is at least 24 characters long, so short templates such as `немає {}` stay in the source language, as do messages a `Display` implementation assembles from several fragments. Therefore this audit does not claim full runtime coverage for errors.

## Limits

This is a source-key presence check, not proof that every string shown by the application is localized. It does not inspect generated text, non-Rust assets, dynamically composed labels, or the `perf` crate. English source strings need no separate entry. Keep this document aligned with the checker scope when adding translation sources.

## Other languages

German, Spanish, French, Brazilian Portuguese and Simplified Chinese have their own catalogs with the same keys as `en.json`. `python3 -I tools/translate/translate.py status` prints how much of each is translated, for the interface and for setting names; `check` also verifies keys, their order and placeholders. A missing string is shown in English, see [LANGUAGES.md](LANGUAGES.md).
