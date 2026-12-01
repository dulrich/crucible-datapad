# Away quote rotation: measurements (2026-12-01)

Host replays, *indicative*. Inputs: the live `/away/index.json` gallery (41 entries; 50 valid portrait regions over 37 quotable images, 21 landscape regions over 18) and the full vault pool from `datapad_feed::away::vault_quotes` (738 quotes after dedupe). Simulation: 700 days, 12 away entries per day, the exporter's daily window `quote_window(pool, 120, day)` unless stated. Sources in `spike-src/` (`main.rs` replays the shipped pick; `levers.rs` quote-first and fit sweep; `cursor.rs` hash cursor and fit cost; the parametric fit model in `levers.rs` matched `ui::quote_fits_in` on every (quote, box) pair, 0 mismatches).

## Shipped pick (`crates/datapad/src/away.rs` `load_content`, 0.16.0)

`fit[next % fit.len()]` over the quotes that fit the chosen image's region. Gallery+quote, portrait: 8400 shows, 473 of 738 quotes ever shown; the most frequent short quotes show 1 in 76 (uniform would be 1 in 738); "Until death, all defeat is psychological." shows 1 in 187 (landscape 1 in 102, rank 2). Cause: a small region fits few quotes (3 to 27 of the pool), so the few short quotes that fit repeat on every pass of that image.

## Quote-first

Picking the quote first, then an image with a region that fits it, makes per-quote shows even over the quotes that fit somewhere: full pool, portrait 17 to 18 each (landscape 19 to 20). Over the 120-quote daily window with a plain `slot % n` counter: 7 to 30.

## Hash cursor vs the daily window

Next quote = the served quote with the smallest FNV-1a text hash above a persisted cursor that fits some image region (wrapping); gallery+quote mode.

| Served set | Orientation | Eligible | Shows min / max | Never shown | Days between repeats (min / median) |
|---|---|---|---|---|---|
| daily 120 window | portrait | 489 | 0 / 109 | 302 | 6 / 6 |
| full pool | portrait | 489 | 17 / 18 | 0 | 40 / 41 |
| daily 120 window | landscape | 356 | 0 / 74 | 12 | 6 / 19 |
| full pool | landscape | 356 | 23 / 24 | 0 | 29 / 30 |

The window aliases with any device-side cycle; over the full pool the cursor is a fair no-repeat cycle that survives pool changes (a new quote joins the cycle at its hash position).

## Fit cost (host, release, fresh `Fonts`)

Fitting 120 quotes against every region: 19 ms portrait (50 regions), 13 ms landscape (21). Walking the cursor to the first quote that fits some region (memo warm): 7 to 18 µs. A full-pool all-regions pass per away entry would be about 6x the 120-quote figure on the host, before the ARM factor, so the device walks the cursor rather than scoring the pool.

## Quotes that fit nowhere (shipped layout)

Portrait 249 of 738, landscape 299 (no plain box either); per-orientation overflow histograms and the font/padding lever sweep are in `font-candidates.md`; the editorial list is `long-quotes.md`.
