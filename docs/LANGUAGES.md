# Interface languages

Editor settings (Ctrl+,) → General → Language. The interface switches immediately and the choice is saved in
`preferences.json`. Switching refreshes preset controls without replacing the editable preset or discarding
overrides.

| Language | Code | First start with a system locale |
|---|---|---|
| Українська | `uk` | `uk-*` |
| English | `en` | every other locale |
| Deutsch | `de` | `de-*` |
| Español | `es` | `es-*` |
| Français | `fr` | `fr-*` |
| Português (Brasil) | `pt-BR` | `pt-*` |
| 简体中文 | `zh-CN` | `zh`, `zh-CN`, `zh-SG`, `zh-Hans-*`; Traditional Chinese (`zh-TW`, `zh-HK`, `zh-MO`, `zh-Hant`) starts in English |

## Application text

`crates/app/locales/<code>.json`: exact Ukrainian source keys, in the order of `en.json`, plus `_language_name`.
The chain is selected language → English → Ukrainian source, so a partial catalog is safe. The catalogs are
embedded in the binary, but only the selected one is parsed.

`i18n::tr` is for static UI text; `tr_format!` retains Rust formatting and named/positional placeholders for
dynamic UI templates. Do not translate imported model names, profile IDs, filesystem paths or G-code. Raw
engine/SDK diagnostics can remain in their original language.

Numbers follow the language, too — `i18n::decimal`, `i18n::percent`, `i18n::plural`, and `{:.1}` fields of
`tr_format!`:

| | uk | de, es, fr | pt-BR | en, zh-CN |
|---|---|---|---|---|
| Decimal | `3,7` | `3,7` | `3,7` | `3.7` |
| Percent | `12,5 %` | `12,5 %` | `12,5%` | `12.5%` |

Plural forms: Ukrainian has three; German, Spanish and English use the singular for 1 only; French and
Portuguese also for 0; Chinese always uses the `many` template. Dates are ISO (`2026-12-30 18:18`) in every
language. Input fields, the clipboard, G-code and MCP answers always use a point.

## Setting names and help

`settings::Locale` has all seven languages. Ukrainian lives in the schema itself; the others are read by
`settings::Words` when first shown, strongest source first:

1. the `.mo` catalog of the installed engine (`resources/i18n/{de,es,fr,pt_BR,zh_CN}`, or
   `/usr/share/{OrcaSlicer,BambuStudio}/i18n`);
2. `crates/settings/schema/engine-i18n/<code>.json.gz` — the strings of both schemas picked from the OrcaSlicer and
   Bambu Studio translations (AGPL-3.0), about 94 % of them. It covers engines without a catalog next to the
   binary (AppImage) and strings newer than the installed engine. Regenerate:
   `python3 -I crates/settings/tools/engine_i18n.py <OrcaSlicer-src> <BambuStudio-src>`;
3. `crates/settings/schema/locales/<code>.json` — Slicenv's own texts: `options` has the format of
   `uk-slicenv.json`, `plain` the format of `plain.json` (`label`, `effect`), `titles` maps an English page or group
   title to its translation;
4. English.

## Translating in batches

```sh
python3 -I tools/translate/translate.py status
python3 -I tools/translate/translate.py export de --out /tmp/de                 # interface, ~150 strings per file
python3 -I tools/translate/translate.py export de --out /tmp/de --what settings # setting names and help
python3 -I tools/translate/translate.py import de /tmp/de/de-app-*.json
python3 -I tools/translate/translate.py check
```

A batch lists `key` (Ukrainian), `en`, `files` where the text is used, and an empty `text` to fill in; empty ones
are skipped. Import takes all given files or changes nothing. It rejects unknown keys, changed placeholders,
Cyrillic in a translation, and different line breaks or edge spaces, and it writes keys in the order of `en.json`.

- Keep placeholders with their modifiers (`{n}`, `{:.2}`). Unnamed ones may be reordered by number: `{1}` … `{0}`.
  Put some text between two placeholders.
- Terms: [`crates/app/locales/glossary.json`](../crates/app/locales/glossary.json); a batch carries the terms it needs.
  They follow the OrcaSlicer translations; `differs` marks deliberate exceptions.
- Style: neutral full sentences; formal address (Sie, usted, vous, você, 您).
- Percent sign and spacing inside a template are the translator's: `{} %` in German, `{}%` in Portuguese.
- `few` templates (`{} об’єкти`) are used only in Ukrainian; translate them like the plural.

Layout check with 35 % longer text:

```sh
python3 -I tools/translate/translate.py pseudo /tmp/loc/xx.json
echo '{"language": "xx", "wizard_done": true}' > /tmp/prefs.json
GUI_LOCALES=/tmp/loc GUI_PREFS=/tmp/prefs.json bash tools/gui-shot.sh /tmp/home.png
```

## Chinese font

IBM Plex has no Chinese glyphs, and Slicenv does not embed a font that does. The text comes from a system font:

- Windows ships Microsoft YaHei and macOS ships PingFang;
- Linux: any installed font with the glyphs, Noto Sans CJK SC first. A minimal installation may have none;
- Flatpak: the GNOME runtime has no CJK font, so the host fonts are used.

If no such font is found, Slicenv shows the interface in English, keeps the choice, lists the language as
“Chinese (Simplified)” and explains which font to install. Plate names on the 3D bed use the same system fonts.

## Add a language pack

Create `$XDG_CONFIG_HOME/slicenv/locales/it.json` (normally `~/.config/slicenv/locales/it.json`):

```json
{
  "_language_name": "Italiano",
  "Головна": "Home",
  "Підготовка": "Prepara"
}
```

Open preferences again: the pack appears after the embedded languages. Missing translations fall back to English.
A pack named after an embedded language (`de.json`) overrides it key by key. Other languages use English engine
metadata, a decimal point and the three Ukrainian plural forms. Invalid/non-string JSON packs are omitted; file
names accept only letters, digits, `_` and `-`. Pack names and values are plain text.

Do not change placeholders (`{n}`, `{:.2}`, `{}`) or their formatting modifiers.
Adjacent placeholders without a literal separator are left in the source
rendering rather than guessing how to split user values. Templates with repeated
fields rendered with different precision likewise fall back to their intact
rendering. Icons and language-neutral diagrams are shared by all languages.

## Checks

```sh
python3 -I crates/app/tools/check_translations.py   # every Ukrainian literal has a key in en.json
python3 -I tools/translate/translate.py check       # the other catalogs
```

Neither proves that every runtime display site is wired or that external errors are translated. Imported names stay
in their original language, and raw engine/SDK/control diagnostics can keep theirs.
