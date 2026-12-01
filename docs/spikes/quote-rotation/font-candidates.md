# Away quote: font and padding candidates

Rendered 2026-12-01 by the quote-rotation spike (`docs/spikes/quote-rotation/spike-src/render/`: `main.rs` built once per row of `variants.tsv` against a copy of `crates/ui` with those constants patched). Each candidate is the shipped `ui` crate with only these constants changed in `crates/ui/src/away.rs` and nothing else: the quote size `QUOTE_PX`, its line height `QUOTE_LH`, the box padding `BOX_PAD`, the fade band `FADE`, and the plain-box line caps in `quote_limits` (portrait / landscape). Every frame is the real `ui::away_with` render at device size (1072x1448 or 1448x1072) of a live gallery image, scaled to 50 % in the composites; the who and source lines and the "Left at" chip are unchanged in every candidate. The fit counts come from each candidate's own `ui::quote_fits_in` over the full vault pool (738 quotes after dedupe) and the live gallery regions.

| Candidate | Quote px / line height | Padding / fade | Line caps P / L |
|---|---|---|---|
| A (shipped) | 54 / 70 | 40 / 48 | 10 / 7 |
| B | 50 / 65 | 32 / 40 | 10 / 7 |
| C | 46 / 60 | 24 / 32 | 10 / 7 |
| D | 46 / 60 | 24 / 32 | 13 / 10 |
| E | 42 / 54 | 24 / 32 | 14 / 11 |

## Fit counts

"Plain" is the quote alone with no image; "image" counts quotes that fit at least one image region; the last three columns are per-region counts of fitting quotes.

| Candidate | Portrait plain | Portrait image | Landscape plain | Landscape image | Region fit min | Region fit median (P / L) | Regions fitting < 25 quotes (P / L) |
|---|---|---|---|---|---|---|---|
| A | 489 | 489 | 439 | 356 | 0 / 0 | 320 / 239 | 5 / 2 |
| B | 508 | 508 | 458 | 425 | 2 / 3 | 385 / 311 | 1 / 2 |
| C | 531 | 531 | 480 | 444 | 27 / 40 | 440 / 349 | 0 / 0 |
| D | 566 | 566 | 552 | 471 | 27 / 40 | 440 / 398 | 0 / 0 |
| E | 606 | 606 | 594 | 522 | 39 / 56 | 503 / 448 | 0 / 0 |

Padding mostly helps the small regions (it is what lifts the region minimum off zero), the font size lifts everything, and the line caps only change the plain box and the largest regions (portrait image fits equal portrait plain because portrait has full-height regions as large as the plain box).

## Scenes

The same three image regions per orientation are used for every candidate: the largest, the median and the smallest region by area across the gallery. Each region gets a quote chosen to probe it: a near-miss quote (Arthur Ashe, 242 chars) in the largest region and in the plain box, a medium quote (Lorine Niedecker, about 120 chars) in the median region, and a short one (Marcus Aurelius, 41 chars) in the smallest region. A frame with no quote means the quote does not fit that candidate's box, so the device would not place it there.

### Portrait, largest region (near-miss quote)

All five fit; the block gets visibly lighter and narrower from A to E.

![portrait, largest region](fonts/cmp-portrait-large.png)

### Portrait, median region (medium quote)

![portrait, median region](fonts/cmp-portrait-mid.png)

### Portrait, smallest region (short quote)

A and B cannot place even the 41-character quote in this top band; C to E can.

![portrait, smallest region](fonts/cmp-portrait-small.png)

### Portrait, no image (near-miss quote)

![portrait, plain](fonts/cmp-portrait-plain.png)

### Landscape, largest region (near-miss quote)

A cannot place it (one line over); B to E can.

![landscape, largest region](fonts/cmp-landscape-large.png)

### Landscape, median region (medium quote)

![landscape, median region](fonts/cmp-landscape-mid.png)

### Landscape, smallest region (short quote)

A cannot place the short quote in this band; B to E can.

![landscape, smallest region](fonts/cmp-landscape-small.png)

### Landscape, no image (near-miss quote)

A leaves it out (8 lines against the 7-line cap); at 50 px and below it wraps short enough to show.

![landscape, plain](fonts/cmp-landscape-plain.png)
