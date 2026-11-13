# Inter subset

The three OTFs here are Inter (OFL 1.1, see `OFL.txt`) subset from the unmodified OTFs previously vendored. Each face keeps 409 glyphs: `U+0020-007E, U+00A0-017F, U+2000-206F, U+2190-2199, U+21A9, U+2212, U+2665, U+00B0, U+20AC`, with layout features dropped.

Command, per weight `<W>` of Regular, Medium, Bold: `uvx --from fonttools==4.68.0 pyftsubset Inter-<W>.otf --unicodes=<list above> --layout-features='' --output-file=Inter-<W>.sub.otf`, then renamed over `Inter-<W>.otf`.

Characters outside the list render as the `.notdef` glyph. Measurements and the bench that chose this are in `references/spikes/2026-11-12-font-bench/`.
