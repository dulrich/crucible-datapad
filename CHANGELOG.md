# Changelog

All notable changes to crucible-datapad. One version covers the whole workspace. Versions are semantic and tagged `vX.Y.Z` on the release commit; `## Unreleased` collects the next release's notes.

## Unreleased

## 0.22.0 — 2027-01-01

PDF books: a new `pdf-epub` command turns a prose PDF into an EPUB with a quality report. The rest is fixes to the away screen and the Bookshelf, and a dashboard that shows a refresh sooner.

- datapad-probe: the `overlap` subcommand and its launcher were removed.
- pdf-epub: new command that converts a PDF of a prose book to EPUB (`pdf-epub convert PDF --out DIR`), with chapters, quotes, emphasis, pictures and tappable notes. It compares the finished EPUB with the text of the PDF and writes a report that says `clean`, `check` or `refused`, and what to look at on which page. Scans are refused within seconds, also when they carry an invisible text layer. A line that repeats at the top or the bottom of some pages but also stands inside the text, such as the dates of a diary, is kept and not taken for a page header.
- Away screen: a vault comment (`%%`) after the quotes of a 3-2-1 note no longer shows up as part of a quote, and an idea whose numeral stands on the same line as its text is shown as its own idea instead of being glued to the one before.
- pdf-epub: a chapter keeps its foot notes when its title only contains a back-matter word inside another word ("Human Resources"), and a section titled "Index" that is kept because it does not look like an index is laid out as ordinary text.
- Bookshelf: a book file that lies directly in the `biblioteca` folder is now recognised as the Kindle book of the same file name and shares its row, and a book in a Calibre folder (`Author/Title (number)/`) is no longer taken for a Kindle book of the same file name in any collection.
- datapad: after a refresh the dashboard shows the new feeds at once, without waiting for the book lookups to finish.

## 0.21.1 — 2026-12-25

The first requests after Wi-Fi comes on no longer fail with `Network unreachable`.

- datapad: a Wi-Fi window waits up to 5 s for the network route before its first request. The Kindle reports the connection a moment before the route exists, so a whole refresh or a list request could fail at once with `Network unreachable`. The log says how long the route took.
- datapad: a log line is no longer lost when two threads log at the same moment.

## 0.21.0 — 2026-12-25

The whole ebook library is on the Bookshelf: browsed and searched online, with only the opened books kept on the Kindle.

- datapad-feed: the books dir is scanned recursively (without `originals/`) in the background every 5 minutes, and at once when a requested book has moved or changed; other routes keep answering meanwhile. `probe-books` also lists duplicate and failed files.
- datapad-feed: a book's rev now follows its content instead of its modification time, so cached books download once more; ids do not change when a file moves between collection folders.
- datapad-feed: books are browsed through `/books/collections.json`, `/books/list.json` (pages of at most 64, by author or title, with letter offsets and a search that ignores case and accents) and `/books/lookup.json` (by id). `/books/index.json` is gone (404); Kindle releases up to 0.20.0 then keep their cached books. All books routes answer 503 until the first scan has finished.
- datapad: the Bookshelf tab opens a Shelf (On this Kindle, All books, collections); the whole library is browsed online by author or title with letter jumps, and `Library` on the search keyboard searches it. Wi-Fi is held for up to 120 s of idle time while browsing.
- datapad: the local books index is built by looking up only the books on the Kindle; a failed lookup keeps the previous index.
- datapad-feed.service: `MemoryHigh` 400M → 704M and `MemoryMax` 672M → 1152M, measured with a library of 90,000 books.

## 0.20.0 — 2026-12-25

datapad reaches its feeds from any Wi-Fi that lets WireGuard's UDP through: the client is built into the binary, with no TUN device and no second process on the Kindle.

- datapad: an optional `tunnel` block in `config.json` (endpoint, server public key, own address, private-key and preshared-key files) sends every feed call through an embedded WireGuard client. Without the block nothing changes.
- datapad: the tunnel fails closed. With a `tunnel` key, a bad block, an unreadable key file, a failed handshake or a URL outside the tunnel subnet refuses the call and logs it; no feed call falls back to plain HTTP. The other settings in `config.json` still apply when the block is bad.
- datapad: each Wi-Fi window makes its own tunnel, and a network that blocks UDP costs one 15 s timeout per window. Leaving datapad ends a tunnelled call within 1 s.
- datapad-feed: a missing or unreadable books dir now answers 404 on `/books/index.json` instead of an empty index, so the Kindle keeps its cached index and cached books still open.

## 0.19.4 — 2026-12-11

- Dependencies: serde_json 1.0.154 → 1.0.157 (RUSTSEC-2026-0649, RUSTSEC-2026-0650, RUSTSEC-2026-0659); no behaviour change.

## 0.19.3 — 2026-12-06

- datapad-feed: the `annotate` default model is now `qwen4-35b-a3b-iq2xxs-kvq8`, because inference-engine is retiring `gemma-4-12b-qat` (plan `qwen4-serve-retire-gemma`); the request still turns thinking off.

## 0.19.2 — 2026-12-04

- datapad-feed: the `annotate` default model is now `gemma-4-12b-qat`, because inference-engine retired `gemma-4-26b-a4b` (plan `model-store-cleanup`).

## 0.19.1 — 2026-12-01

- datapad-feed: four 3-2-1 notes (2026-10-22 to 11-12) no longer lose their quotes: the `## 2 QUOTES FROM OTHERS` heading matches case-insensitively (like the ideas and questions headings), straight `"…"` quotes are read as well as curly ones, and an entry numeral (`II.`) after an invisible character or on the author line still starts a new entry (+2 quotes served).

## 0.19.0 — 2026-12-01

Settings splits into Reading, Away and System tabs, and the away quotes draw from selectable sets: 3-2-1 quotes, ideas and questions, plus fortune files served by the exporter.

- datapad: the Settings Away tab gains Quote sets toggles (up to 6, from the exporter's `sets`, saved as `quote_sets` in `state.json`); the away quote walk only uses enabled sets (default 3-2-1 quotes), the last effective set cannot be turned off, and the selection log line names the set count.

- datapad: Settings is split into Reading, Away and System tabs under the title; opening it from a note or book page lands on Reading, otherwise on the tab last shown this session (System at first), kept in memory only. The Away tab reserves room for the coming quote-dataset toggles, and Quote size is now an ordinary Away row.

- datapad-feed: `/away/index.json` serves named quote sets. Each quote carries `set` and the index lists `sets` (id, label, served count): the 3-2-1 quotes (unchanged), the 3-2-1 ideas and the 3-2-1 questions (headings matched case-insensitively), plus one `fortune-<name>` set per file in `--fortunes DIR` (default `~/.config/datapad-feed/fortunes`; `%`-separated entries, `-- Name` attribution, column-art and verse entries skipped). `--quote-window` applies per set; a vault outage keeps the previous 3-2-1 sets while fortunes still rebuild; fortune sets are dropped last-first if the index would exceed 4 MiB. Older devices and exporters interoperate (`set` defaults to `321-quotes`).

## 0.18.0 — 2026-12-01

Away quotes get height-derived line limits and a quote size picked in Settings, for an on-device A / B / C trial.

- datapad: away quote line limits come from the geometry each box is drawn in (the plain screen and the implicit block over an image have their own envelopes; a region keeps its usable-rect height) instead of a fixed 10 / 7 lines, so quotes that fit are no longer refused; Settings gains a **Quote size** row (A default, B, C) that applies from the next away frame.

## 0.17.0 — 2026-12-01

Away quotes rotate without repeats: the device walks the whole quote pool in a persisted order and places each quote only where it fits.

- datapad: the away screen picks the quote first and walks a persisted order (by quote text hash), so no quote shows twice within a lap through all quotes; a quote is shown only where it fits. In gallery+quote a quote never shows without an image: when none can be placed, the frame shows the bare image or none (it used to fall back to the quote alone). In Mixed, a quote that fits no image shows alone, and quotes that fit an image also show alone while that share is under 20 %.
- datapad-feed: serves the whole quote pool by default (`--quote-window` defaults to 0 = all; `--quote-window N` still caps it).

## 0.16.0 — 2026-11-29

Faster lists, feeds and note opens: text wraps in one pass, cached feeds decode once, notes with images read only the drawn page's images, and mark-reads reach crucible-vault again.

- datapad-feed: speaks crucible-vault socket protocol 2 (the daemon refuses version 1 since its protocol-2 release), so bundle rebuilds and mark-read writes work again; the reading list had stopped updating and every mark-read returned 502.
- Faster text wrapping: long lists and note pages.
- Faster feed parsing.
- Notes with images open without reading every image.

## 0.15.0 — 2026-11-28

Faster drawing and taps: hardware floating point on the device, much faster gauges, feeds parsed once per refresh, remembered list wraps, and a quick second tab tap opens its list.

- datapad: the device build uses hardware floating point (VFP): startup font loading and all text layout and glyph drawing are several times faster.
- datapad: long reading lists (Backlog) page much faster after their first open in a session: title wrapping is remembered.
- datapad: gauges draw about ten times faster, so the dashboard (Light, Home, tab select, refresh, wake) redraws much sooner.
- datapad: cached feeds are read and parsed once per refresh instead of on every tap and redraw, and opening an item parses it once.
- datapad: a quick second tap on a dashboard queue tab opens its list, even when it lands before the tab's selection has finished drawing.

## 0.14.0 — 2026-11-28

Snappier input: typing keeps up, queued taps never act on a frame they were not made on, and no seam at button edges.

- datapad: a tap touched down before the frame it would hit was sent (any whole-frame draw, page turns and the wake included; for search results, the last search redraw) is dropped and logged (`tap: dropped (touched before its frame)`) instead of acting on the new frame; search keys still type ahead, and each contact keeps its touch-down instant across queued-input drains and away.
- datapad: search key taps queued behind a slow redraw now fold into one search redraw (keys apply in order; any other tap, swipe or power press stops the fold), and the tap log adds `last` (the last folded release) and counts folded keys in `coalesced`.
- datapad: book recency (`lru.json`) updates from the reader and the network worker no longer overwrite each other; a lost update could make eviction drop a recently read book first.
- datapad: a button tap no longer leaves a seam at the button edge: every display update now waits for any still-running update it overlaps before drawing.
- datapad: `config.json` `display.wait` (`"all"`, the default, or `"critical"`): under `critical` only the first paint, the away screen, full refreshes, the reader overlay and page turns wait for the panel; other updates return at once. Every exit drains pending updates first, suspend waits until the away screen is complete, and the tap log adds `at`, `dispatch`, `fence` and `coalesced`.
- datapad: a short tap on the top-left `home` square no longer exits Datapad when input is queued behind slow redraws (the exit hold timed a queued tap against the wall clock).

## 0.13.0 — 2026-11-28

Adjustable front-light presets.

- datapad: Settings has a "Light level" row under Light: `−` and `+` change the selected preset's front-light level (Moon, Contrast or Sun) one step at a time, applied at once. The presets stay in order, Moon below Contrast below Sun, and never above the device maximum, so a step that would break that is not offered. The levels are saved in `state.json` and win over `config.json` `light_levels`.

## 0.12.2 — 2026-11-23

Clean quote text on the away screen, and internal restructuring from a code review.

- datapad-feed: away quotes are served as plain text. Emphasis marks, links and invisible characters are removed from the quote, the name and the source; line breaks between a quote's paragraphs are kept.
- datapad-feed: the day's quotes no longer change when a note is added during the day. The selection is held in memory, so a restart of the exporter may pick again.
- datapad-feed: quote notes are found by one walker. A directory under `daily/day` whose name is not a date is ignored, and so is a link that leads outside the vault.
- datapad-feed: `serve` polls the Fleet endpoint only when `--fleet-url` is given. There is no default URL; without the flag `/fleet.json` answers 503.
- datapad: `state.json` no longer reads or writes the old `pages` key. Reading positions are unchanged.
- all binaries: `--build` and `--version` end in `-dirty` after a rebuild when any tracked file is modified, not only when the change is staged.
- No other change in behaviour: the event loop, tap handling, list and strip drawing and the test goldens were restructured.

## 0.12.1 — 2026-11-23

Search fixes from the 0.12.0 device check.

- datapad: landscape search always shows three results per page. A title there is one line, cut with an ellipsis when it is longer (portrait keeps two-line titles).
- datapad: the first letters of a search are faster. With many matches a key took about 1.5 s, because every matching title was word-wrapped on each key; now only the page shown is.
- datapad: a search key or results page redraws with one panel update instead of two, about 0.5 s less per key.

## 0.12.0 — 2026-11-23

Responsive taps and title search.

- datapad: a light tap redraws at once. The light is set on a worker thread and the latest level wins, so taps no longer queue behind a slow `lipc` call (one took about 4 s right after a plug). Battery reads use the same thread. The log has `light: flIntensity N in M ms` for every call.
- datapad: the Bookshelf tab and list open at once with the rows already in memory. The `cc.db` read runs on its own thread and the list redraws only if the rows changed.
- datapad: search. A magnifier in the top strip of the dashboard and of every list opens it, and so does a tap on a list's `page n / N` label. A drawn keyboard (a–z, 0–9, space, del, clear) filters the titles of reading-queue items and Bookshelf books on the device, with no Wi-Fi: every word typed must appear in the title, publication or author. A result opens as its list row does, and `list` in that note or book returns to the results. The query is kept while datapad runs.
- datapad: in portrait the dashboard date shows the day and month only ("17 Nov"); the weekday no longer fits beside the magnifier.
- datapad: the tap log line has `handled=` (tap handler start to end of render), and the state, outbox, `lru.json` and image-eviction writes log `in M ms`. These writes stay on the main loop.

## 0.11.1 — 2026-11-23

- datapad: a cable plugged in within 2 minutes of the last refresh no longer starts another one (a replug used to refresh twice). The 2-minute rule is the same one Home uses, and it also covers a plug made while away.

## 0.11.0 — 2026-11-23

Power-aware session.

- datapad: on battery, the away screen comes on by itself after 10 minutes with no touch and no power press, just as a power press would (suspend then follows the usual rules). Settings has a new "Auto away (on battery)" row: Off, 5, 10 or 15 min; `config.json` `away.auto_minutes` sets the default (`0` = off). It only runs when the power key can be read, so the way back always works.
- datapad: on USB power (any cable with power: PC or wall charger) the dashboard refreshes every 5 minutes, once when the cable goes in, and on Home when the last refresh is more than 2 minutes old. A plug while away waits until you wake the device. On battery the Settings refresh interval applies as before.
- datapad: charger plugs and unplugs and USB link changes are written to `datapad.log` (`power: charger present|absent`, `usb: udc online|offline`).

## 0.10.3 — 2026-11-22

- datapad: the gap between the top strip's buttons and the line under them is 12 px instead of 16, so it matches how the other gaps look on the device. The strip is 4 px shorter.

## 0.10.2 — 2026-11-22

Fixes from the second device check.

- datapad: the top strip has the same 16 px of space above, beside and below its buttons, so the top gap is no longer hidden by the bezel. The strip is 19 px taller.
- datapad: in landscape the rotate icon shows a landscape device.
- datapad: on the dashboard, the line under the last queue row no longer runs into the `open list ›` button. The footer sits lower and the rows always stop clear of it.
- datapad: progress reads 100% on the last page of a note and on the last page of a book's last section. Before, it showed the share of text before the page, so it never reached 100%.

## 0.10.1 — 2026-11-22

Fixes from the first device check of 0.10.0.

- datapad: the rotate button has its own icon (a device with a turn arrow), so it no longer looks like Refresh.
- datapad: Refresh moved from its own row at the bottom of the dashboard into the top strip, left of the light buttons; the USB button, when shown, sits beside it. The queue list uses the freed space. To make room in portrait, the date is shortened (`Sun 22 Nov`) and the status line reads like `87% · Wi-Fi off · 14:02`.
- datapad: the weather credit line sits in the weather block.
- datapad: the dashboard date keeps its clean rendering. Since 0.10.0 it was redrawn every minute with the fast clock update, which left it with heavy horizontal and faint vertical strokes; only the clock digits are redrawn that way now.
- datapad: the home and list buttons on a reading page share one border line instead of a doubled one.
- datapad: the Bookshelf list opened from the dashboard returns to the page number it was last on, until datapad is restarted.
- datapad: dictionaries are recognised by the Kindle library's own type marker instead of by file name, so a book with "dictionary" in its file name is listed.

## 0.10.0 — 2026-11-22

- datapad: reading is full-page. A note or a book opens with no header and no bottom bar, only the text and a slim line at the bottom (title, page n / N, percent read). Tap the top margin or that bottom line to show the controls; tap the text or swipe to hide them again. While the controls are shown, a tap or swipe only hides them and never turns the page. While they are hidden, the left and right thirds of the page and swipes turn pages as before.
- datapad: the shown controls are a top strip and a bottom panel drawn over the page (the text does not move). The panel has the full title, the source (a note's publication and date, a book's author, when known), the position (queue and item n of N, or section n of N, with page and percent), a progress bar, and one row of buttons: Prev item, Mark read, Next item for a note; previous section, Contents, next section for a book. A new Settings choice decides whether the controls stay shown or hide after previous/next (default: stay shown).
- datapad: one top strip in every main view (dashboard, queue lists, Bookshelf, note and book pages), with light, rotate and Settings in the same place at the top right. Light and rotate now work while reading, and the page keeps its place after a rotate. On the left the dashboard shows the date and time, a list shows a home icon, its title and page n / N, and a note or book shows home and list icons. List opens the item's queue (or the Bookshelf) on the page that holds it, also when the item was opened from the dashboard. Light, rotate and Settings left the dashboard's bottom row.
- datapad: the long-press exit moved from the top right corner to the top left (hold 1.5 s; it works in every view and on the away screen). Settings has an `Exit Datapad` button and shows the version.
- datapad: a queue list (Today, Works, Backlog) opened from the dashboard returns to the page it was last on, until datapad is restarted.
- datapad: dictionaries are no longer listed on the Bookshelf.
- datapad: a reading position saved by 0.7.x as a page number only is dropped the first time its item is opened (it starts at page 1), because pages now hold more text. Positions saved by 0.8.0 or later are kept.

- datapad-feed: a newly clipped note reaches Today, Works and Backlog again once Backlog holds over 1000 unread notes. Backlog was cut to 1000 before it was sorted newest-first (so the newest clip was the one dropped), and the merged list was then cut with Backlog first, crowding out Today- and Works-only notes. The cap now applies once, after sorting, and always keeps every Today and Works item.
- datapad: Back from a note opened from a queue list no longer freezes the device after the note is marked read (about a minute in a 1000-item Backlog). The list page to return to is now worked out from the row layout instead of drawing every page while looking for a row that is no longer listed.
- datapad: the dashboard queue rows and tab counts hide locally marked-read notes straight away, as the queue lists already did, instead of waiting for the next Wi-Fi refresh.

## 0.9.0 — 2026-11-18

- datapad: the four feed URLs in `config.json` (`weather_url`, `rate_limits_url`, `daily_url`, `astro_url`) now default to empty, and a feed with no URL is not fetched. Set the ones you use; `device/config.example.json` shows the shape (documentation addresses).
- datapad: the token-burn rows are ordered Claude, Fable, then the other sources by name.
- datapad-feed: the books directory defaults to `$XDG_DATA_HOME/datapad-feed/books` (else `$HOME/.local/share/datapad-feed/books`) and honours `DATAPAD_FEED_BOOKS`; `--books DIR` still wins.
- `datapad-feed.service` reads an optional `EnvironmentFile` (`~/.config/datapad-feed/env`).

## 0.8.2 — 2026-11-18

- datapad-feed: the away quotes also come from `<vault>/quotes/<collection>/<yyyy-mm-dd>.md` (the 3-2-1 archive; no `daily/day` needed), merged newest-first with the daily notes and deduplicated ignoring markup, zero-width characters and quote glyphs. A rotating window of `--quote-window N` quotes (default 120; `0` = all) is served and advances each local day. Quotes over 4096 bytes (or a name/source over 512) are dropped.

## 0.8.1 — 2026-11-18

- Internal: the second code review is remediated, with no intended change in behaviour. Queue membership, exit intent and Settings targets are typed; notes and books share one reading context; the waiters, guarded `/mnt/us` writes and lipc calls each have one runner; and every Rust file over 1000 lines is split into a module directory.
- `datapad-probe sleep` and `datapad-probe usb` removed (sources frozen as reference material); captured device logs moved out of the probe tree.

## 0.8.0 — 2026-11-17

- datapad: converted books open in datapad itself. The Bookshelf joins the exporter's books list to the Kindle's library by file name; a converted book opens in datapad, and anything else (dictionaries, books not yet converted) still hands off to the stock reader. A book's first open downloads its text in one Wi-Fi window and keeps it in `/mnt/us/datapad/books/` (at most 256 MiB, least recently read books removed first); its pictures are fetched a section at a time as you read.
- datapad: in a book, page turns cross from one section into the next, the bar has ‹ Section, Contents, Settings and Section ›, the contents page jumps to any chapter, and a footnote mark opens its note on its own page, with Back to the same page. Italics are drawn in Inter Italic.
- datapad: books and notes reopen at the same text after a change of orientation or text size, not only on the same page as before. Progress shows as a percentage in the reader, on the queue and list rows, and on the Bookshelf. `state.json` gains `books`, `notes` and `last_read`; page positions saved by 0.7.x are kept until each item is next opened.
- datapad-feed: serves an EPUB library (`--books DIR`; the 0.8.0 default was a fixed directory on the author's host, replaced in the next release) at `/books/index.json`, `/books/<id>/<rev>/book.json`, `/books/<id>/<rev>/<n>.json` and `/books/<id>/<rev>/img/<n>.pgm`, under the existing token. Books are split into sections of at most 40,000 characters and 24 images, footnotes are collected into the manifest, and 1-px rule images are dropped. A missing or unreadable library serves an empty list and never stops the notes. New `probe-books` prints per-book counts and parse errors. The markdown exporter now keeps `*italic*` spans.
- scripts: a host helper copies DRM-free originals from a mounted Kindle's `dedrm/` and `documents/` (or a directory) into a local library and converts each new one to EPUB with Calibre and KFX Input. It never commits.

## 0.7.0 — 2026-11-17

- datapad: the dashboard is laid out around reading. A tab bar holds Today, Works, Backlog and Bookshelf, each with its count, over one paged list (title, publication, minutes). Tapping a tab selects it; tapping the selected tab, or "open list", opens that queue.
- datapad: a sun/moon section replaces the Fleet card and the hourly temperature line. It shows a sun arc (sunrise, solar noon, now, sunset, dawn and dusk, day length) and a drawn moon disc with % lit, waxing or waning, moonrise and moonset, and the next phase. Its data comes from Weather Tracker's full forecast: new `config.json` key `astro_url` (default was a fixed LAN address, since removed). The device no longer fetches `status_url` or the exporter's `/fleet.json`; an old `status_url` is still accepted and ignored.
- datapad: token burn has one row per source, in the order Claude, Fable, then the two Codex profiles. Each row shows the label, the weekly gauge with its %, the 5h gauge with its % in a lighter fill (Codex rows), then the reset time in local time (from `config.json` `tz`). Settings picks the gauge style: Arc (default), Ring or Bars.
- datapad: the reader has a control bar (Back, mark read, previous/next item in the same queue, Settings). Back from an item returns to where it was opened: the dashboard, or the list page holding it. An item reopens on the page where it was left, also after a relaunch, if the orientation and reader text size are unchanged (`state.json` keeps the 64 most recent).
- datapad: a Settings view, opened from the dashboard or the reader, holds away mode, light, orientation, reader text size, dashboard density, refresh interval, suspend, USB mode and the token-burn style. Choices are saved in `state.json` and beat `config.json`; a USB-mode change applies at the next launch.
- datapad: tapping a row on the dashboard opens its item, in every queue, or its book on the Bookshelf tab.
- datapad: the Bookshelf lists the books on the Kindle (from the stock library database, most recently opened first). Tapping one hands the Kindle back and opens the book in the stock reader, usually within 1–3 s. Leaving the book with `← Home` or Back to the Library starts datapad again, also after a detour into the stock Settings from the reader; another book, another app or a USB plug leaves the stock UI. The Bookshelf still lists books when the stock UI briefly holds its database after a reader close. New internal subcommand `datapad book-wait` (log `/tmp/datapad-book.log`).
- datapad-feed: Today is today's daily note only (the exporter's local date), not the past month of daily notes. Each `/reading/index.json` item carries `queues`, every list it is in (`today`, `works`, `backlog`), and `queue`, the first of those; the device counts and lists a queue by membership, so an item can show in Today and Works. `--source` takes a `|queue=NAME` part, and `probe-views` prints membership counts per queue. An older device reads `queue` only.

## 0.6.2 — 2026-11-17

- datapad: the Kindle no longer goes to sleep while Wi-Fi is still shutting down after a refresh. It now waits until the Wi-Fi driver has unloaded, plus 1 s (about 3 s after a refresh in all), before it sleeps. Sleeping mid-teardown could leave the Wi-Fi chip powered and wedged, so every later refresh failed until a reboot. The log shows `suspend: waiting for wi-fi driver teardown` and then `suspend: wi-fi driver gone after N ms`.
- datapad: after three refreshes in a row fail the way a wedged Wi-Fi does (it never connects), the status line reads `Wi-Fi stuck - restart Kindle` instead of `refused`. A successful refresh clears it.
- datapad: a power-key press made while the screen redraws after a refresh is no longer dropped. Only presses queued behind the redraw a power press itself caused (entering or leaving away) are ignored.

## 0.6.1 — 2026-11-16

- datapad-feed: note images are encoded when the Kindle asks for them, behind a 96 MiB cache, instead of all being held in memory. The exporter settles at about 265 MiB instead of 2.0–2.2 GiB. A full rebuild takes about 0.5 s instead of about 72 s, so the hourly re-render no longer burns a minute of CPU. The images of the top 10 index items, and of any item fetched, are encoded ahead of the request. A first fetch of an image takes about 40–80 ms.
- datapad-feed: the user unit sets `MemoryHigh=400M` and `MemoryMax=672M`, from the measured plateau. To pick them up, reinstall the unit (`cp deploy/datapad-feed.service ~/.config/systemd/user/`, then `systemctl --user daemon-reload` and restart it).
- datapad-feed: item revision values change, so after the upgrade the Kindle fetches its cached reading items again once. The device binary is unchanged.

## 0.6.0 — 2026-11-16

- datapad: plugging into a computer no longer ends the session. The dashboard stays up and shows a USB button; tap it, then unplug and plug the cable back in: the stock UI appears and the drive mounts on the computer on the replug (a tap does not mount the drive by itself; if you tap within a few seconds of plugging in and the drive mounts at once, just eject, without replugging). After you eject, or unplug, datapad starts again by itself within about 15 s. If the cable is already in when datapad starts, the dashboard says "replug for USB" until the cable is plugged in again. A wall charger never shows the button.
- datapad: the storage service (`volumd`) is frozen again during a session, so a plugged-in computer sees an empty disk until the button is tapped and the cable replugged. Leaving with the exit corner while a computer is attached hands the drive over too, without the relaunch.
- datapad: `usb.mode` in `config.json`: `"button"` (default) or `"handback"`, which keeps the 0.5.x behaviour (one plug hands over and exits; relaunch by hand).
- datapad: new internal subcommand `datapad relaunch-wait` (the waiter behind the button; logs to `/tmp/datapad-usb.log`).

## 0.5.2 — 2026-11-15

- datapad: a quote annotated near the bottom of a wallpaper is now drawn inside its region; the "Left at" chip moves to the top edge for it (the side that costs the region less height). Before, such a quote was lifted up to 180 px out of its region, and a region near the top was pushed down about 18 px. The fit check uses the same area, so a quote that does not fit the region is skipped rather than drawn outside it; a short region may now fit fewer quotes (a landscape band in the bottom quarter fits only a quote without a source line).
- datapad-feed: the annotator shades the two bands the chip can take and marks, per region, which edge its chip goes to.

## 0.5.1 — 2026-11-15

- datapad: plugging into a computer while a feed refresh is still connecting to Wi-Fi no longer leaves Wi-Fi switched on: the connect wait stops at once and the radio goes back to how it was. When datapad has to force Wi-Fi off, it checks that it went off, retries once, and logs each reading to `/tmp/datapad-usb.log`. (0.5.0 could leave Wi-Fi on, and a Kindle left that way never suspended while away.)

## 0.5.0 — 2026-11-15

- datapad: away now suspends the Kindle: about 5 s after the away screen is drawn, with no Wi-Fi window open and the radio off, the session suspends to RAM and the away frame stays on the e-ink; the power key wakes it straight back to the dashboard. A wake without a press suspends again after 3 s. Battery level and time asleep are logged (`suspend:` lines) so a night's drain can be read back. `away.suspend: false` in `config.json` turns it off.
- datapad: plugging the Kindle into a computer hands it to the stock USB drive mode within seconds, with no replug: datapad stops writing to its storage immediately, then restores the stock UI and exits. Relaunch `datapad.sh` after ejecting. A wall charger changes nothing.
- datapad: the storage service (`volumd`) is no longer frozen during a session.
- datapad-feed: the annotator accepts requests addressed to whatever loopback address it is bound to (e.g. `127.0.0.2`), not only `127.0.0.1`.

## 0.4.1 — 2026-11-14

- datapad: quotiness is per orientation, so an image can be good under a quote in portrait and poor in landscape (or the reverse).
- datapad-feed: a landscape image can be served as its portrait frame rotated 90° either way (`landscape.rotate: 90|270` in `gallery.json`) instead of a crop, for images no crop suits; the annotator gains a fit control (crop / rotate ↻ / rotate ↺).
- datapad-feed: only annotated orientations are served: an orientation with no quote regions and not marked no-quote is left out of that orientation (an image annotated in neither is left out entirely; a crop or rotate alone does not count). A missing `gallery.json` therefore serves no gallery images.
- datapad-feed: `gallery.json` writes quotiness under `portrait` / `landscape`; a 0.4.0 top-level `quotiness` still loads as the value for both and is moved there on the next save.

## 0.4.0 — 2026-11-14

- datapad: a five-segment away-mode control (Off / Image / Quote / Both / Mix) in the dashboard header; the pick is saved in `state.json`, survives a restart and overrides `config.json` `away.mode`.
- datapad: new away mode `mixed`: each away entry shows image + quote about half the time, the image alone 30 % and the quote alone 20 %, reproducibly per rotation step.
- datapad: a quote over a gallery image is fitted to and centred in one of the image's annotated quote regions (up to three, weighted), so it no longer covers the subject; when no quote fits any region the image shows alone. Unannotated images keep the centred box.
- datapad: images rated good for quotes (`quotiness` high) come up more often under a quote and less often alone; an image marked no-quote shows only in gallery mode; a quote is never laid over a cached image older than the index's regions.
- datapad-feed: `gallery.json` v2 carries per-orientation quote regions, quotiness, and landscape suitability and crop; a v1 manifest still loads (its `top` / `bottom` anchors become bands).
- datapad-feed: `datapad-feed annotate` serves a loopback-only page to draw quote regions, set quotiness and the landscape crop, pre-label with a local vision model, and save `gallery.json` atomically (a v1 file is backed up once).

## 0.3.2 — 2026-11-14

- datapad: power-key presses made while the screen is redrawing are dropped instead of replaying afterwards as a burst of away toggles (touches already worked this way).
- datapad: the away screen's "Left at" chip fades out at its edges like the quote box, scaled to the chip; a bottom-anchored quote stays clear of the fade.

## 0.3.1 — 2026-11-14

- datapad-feed: the away gallery serves up to 48 images (was 24, sorted by file name), so a larger gallery folder is no longer cut off. Each image takes about 3 MB of the Kindle away cache across both orientations.

## 0.3.0 — 2026-11-14

- datapad: the away screen skips quotes too long to fit the current orientation (portrait 10 lines, landscape 7) and logs how many it skipped, instead of overflowing the box.
- datapad: each gallery image can place its quote at the top, centre or bottom of the screen, or show no quote (`off`); the bottom anchor sits just above the "Left at" chip.
- datapad-feed: per-image quote anchors come from an optional `<gallery>/gallery.json` manifest (`{"<file name>": {"quote": "top|centre|bottom|off"}}`); bad entries are logged once and ignored. 0.2.0 devices ignore the new field.
- datapad-feed: the away builder logs only when something changes, keeps the last good quote list when the vault is unavailable, and drops editorial (prose) quote sources.
- datapad-feed: `/fleet.json` is served from a background producer thread, so requests stay prompt when Command Center is slow or down.
- deploy.sh builds the device binaries before copying, prints the deployed build id, and warns on a dirty build.

## 0.2.0 — 2026-11-13

- datapad: the away screen gains modes set in `config.json` `away.mode`: `gallery` (full-screen images from the exporter with a "Left at" chip), `quote` (a 3-2-1 quote with attribution), and `gallery+quote` (the quote in a faded box over the image). The default stays `none`, so the away screen is unchanged until you opt in.
- datapad: the fleet card shows a Command Center fleet summary (running/total, unhealthy containers, upstream lag, vulnerabilities) served by the exporter. When the summary goes stale, the card title says so.
- datapad-feed: new bearer routes `GET /fleet.json` (fetched from the host-local Command Center and cached 30 s; 503 when it is down), `GET /away/index.json` and `GET /away/<id>/<portrait|landscape>.pgm`. Gallery images come from `--gallery DIR` (default `~/Pictures/datapad-gallery`) and quotes from the vault's 3-2-1 notes.
- datapad-feed: images are now encoded for e-ink with Atkinson dithering, a gamma 1.2 / contrast 1.15 tone curve and light sharpening, chosen on the panel against the old encoding. Every image-bearing reading item gets a new revision once and the device re-fetches it.
- datapad-feed: new `image-trial SRC... --out DIR` writes panel-sized sheets comparing six encoder variants side by side.
- datapad-probe: new `sleep` and `usb` measurement subcommands (findings recorded in the project notes).

## 0.1.1 — 2026-11-13

- datapad: internal restructure from the initial code review (session split into handlers, one redraw policy, typed config, shared evdev crate, shared reading wire contract); redraw waveforms and modes are unchanged.
- datapad: reader page turns render faster: the open item is laid out once per orientation instead of on every turn (median render 58 ms -> 10 ms on the device).
- datapad: the session refuses to start unless the panel reports 1072x1448, instead of running with touch mapped for the wrong panel size.
- datapad: config, state, outbox and light-snapshot writes now fsync the parent directory after the atomic rename, as the feed cache already did.
- datapad, datapad-feed: item ids longer than 51 characters are now rejected up front by both the exporter and the device, instead of failing later at cache I/O; real ids are 32 characters.

## 0.1.0 — 2026-11-13

- datapad: a desk-side live dashboard for a jailbroken Kindle Paperwhite 3, with a screen layer (8-bpp surface, EPDC updates) and a probe kit used to measure the device.
- datapad: a device session that freezes the stock UI and restores it on every exit path, with a watchdog that restores it if the session hangs or dies.
- datapad: a cards dashboard and a reader (callouts, nested lists, images, bold, index dates), with software rotation and landscape layouts, a power key that opens an away screen, and three backlight levels.
- datapad: refresh button, reader mark-read through an on-device outbox, and a network worker that owns Wi-Fi for refresh, flush and prefetch.
- datapad: swipe and side-margin page turns, Back returning to the index page a note was opened from, dropped taps during a redraw, and partial REAGL redraws with a periodic full refresh; glyphs the font cannot draw are stripped.
- datapad-feed: a host exporter serving the Reading List views as bearer-authenticated LAN JSON, rebuilding in the background on vault change notifications and accepting mark-read with per-item revisions.
