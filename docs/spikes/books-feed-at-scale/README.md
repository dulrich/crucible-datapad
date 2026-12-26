# Books feed at scale: ids, revs and saved positions without a second exporter host

Measured 2026-12-25 on the exporter host's live library and the dev laptop's vault clone. Indicative: single runs unless stated.

## Library state

`relocate --apply` (fleet-gates `media-sync-ebook-collections`) stopped partway on 2026-12-20, so the layout is mixed. `/srv/media/ebooks` holds 90,478 EPUBs, 90,355 without `originals/`.

| Where | EPUBs |
|---|---|
| Calibre-shaped (`<Author>/<Title (id)>/<file>.epub`), 28,660 in `biblioteca/`, the rest still at the top | 88,323 |
| loose at the top level | 1,649 |
| hand-made series dirs still at the top (10 dirs, e.g. `brooks/`, `tolkien/`) | 339 |
| `series/` | 27 |
| `kindle/` | 12 |
| `classics/` | 4 |
| `unsorted/` | 1 |

`standard-ebooks/` does not exist yet.

## Ids

Today's id is FNV of the file stem. Over the 90,355 files, 119 ids are shared by more than one file.

- None of the 119 is the id of a vault book (1,676 vault EPUBs, all present in the library by id), so no id in use today is contested. All 1,676 are outside the Calibre-shaped paths, and no Calibre-shaped file has one of their stems.
- With the last three path components as the key for Calibre-shaped files and the stem for all others, 32 shared ids remain. All 32 are pairs, and in each pair the two files are byte-identical (sha256): the same Terry Brooks books in `brooks/` and `Terry Brooks (English)/`.

## Revs

A zip's central directory holds the name, CRC32 and size of every member, so a hash of it is a content-based rev that needs no full read. Reading the end record and the central directory of 9,000 random EPUBs took 6.3 s on a first pass and 0.8 s on a second (perl, one thread), with no unreadable file. For the whole library that extrapolates to about 63 s cold and 8 s warm.

Reading the container and the OPF as well, as a scan must, took 11.7 s and 2.5 s for 9,000 other books: about 117 s cold and 25 s warm for the whole library. Building the sorted lists is not included.

## Saved positions

Source: the Kindle's `state.json`, copied 2026-12-25 before the 0.20.0 deploy. It has 13 book anchors.

- 12 of the 13 books have one content version in the vault's git history (`Hell Yeah or No` has two commits on 2026-11-17, the day before it was read) and are byte-identical (sha256) in the library.
- `00. New Spring` differs: vault 657,031 bytes, library 659,695 bytes. Parsed by `datapad-feed` 0.20.0, both have 1,747 text blocks with identical text, but 36 against 64 sections. The saved position (section 8, block 32, char 598) is section 13, block 30, char 598 in the library's file.
