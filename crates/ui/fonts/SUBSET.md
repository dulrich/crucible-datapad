# Inter subset

The three OTFs here are Inter (OFL 1.1, see `OFL.txt`) subset from the unmodified OTFs previously vendored. Each face keeps 409 glyphs: `U+0020-007E, U+00A0-017F, U+2000-206F, U+2190-2199, U+21A9, U+2212, U+2665, U+00B0, U+20AC`, with layout features dropped.

Command, per weight `<W>` of Regular, Medium, Bold: `uvx --from fonttools==4.68.0 pyftsubset Inter-<W>.otf --unicodes=<list above> --layout-features='' --output-file=Inter-<W>.sub.otf`, then renamed over `Inter-<W>.otf`.

Characters outside the list render as the `.notdef` glyph. Measurements and the bench that chose this are in `references/spikes/2026-11-12-font-bench/`.

`Inter-Italic.otf` is the unmodified upstream `extras/otf/Inter-Italic.otf` of rsms/inter v4.1 (release asset `Inter-4.1.zip`, sha256 `9883fdd4a49d4fb66bd8177ba6625ef9a64aa45899767dde3d36aa425756b11e`; the OTF itself is sha256 `3bdf49f72ad2f2959a2619ceef700784504f6d17f502e2e2bc6edce5d43ca631`), subset with the same unicode list and command as above.
