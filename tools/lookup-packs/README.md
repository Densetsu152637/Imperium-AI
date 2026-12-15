# lookup-packs

Offline builders for the reference lookup packs, and the check of `packs/lookup.lock`. A pack is
one SQLite file in the format of the `imperium-lookup` crate. Builders run in CI and in release
jobs. They never run inside the app, never at query time, and never download anything themselves.

| Pack          | Kind       | Built from                                                          | Licence             |
| ------------- | ---------- | ------------------------------------------------------------------- | ------------------- |
| `wordnet`     | dictionary | WordNet 3.1 database files (`wn3.1.dict.tar.gz`)                     | WordNet licence     |
| `rust-std`    | api        | rustdoc JSON of `alloc`, `core` and `std` (`rust-docs-json` tarball) | MIT OR Apache-2.0   |
| `python-docs` | api        | the plain-text Python documentation (`python-<version>-docs-text.zip`) | Python-2.0          |

Builders for two share-alike packs (`wiktionary-en`, `mdn`) exist but their packs are not in the
lock file, so nothing builds, fetches or ships them: the lock check refuses a share-alike entry
that is not marked `licence_cleared`, and `build` refuses such a pack unless its entry is both
`share_alike` and `licence_cleared`. They are listed here when that clearance is recorded. The `mdn` entry is already pinned and
measured, held as a comment at the end of `packs/lookup.lock` (see [MDN pack](#mdn-pack-held));
`wiktionary-en` has no entry until its source is pinned (an owner decision).

## Commands

```text
lookup-packs pin <file>...                 print the SHA-256 and size of each file
lookup-packs check-lock [<lock>]           validate packs/lookup.lock
lookup-packs list <lock> [--pack <name>]   print each upstream artifact: pack, file, URL, size
lookup-packs build <pack> --lock <lock> --input-dir <dir> --out <dir> --builder-commit <sha>
lookup-packs probe <pack.db> <query>       print the passage ids a query returns
lookup-packs changes <pack>                print what a share-alike pack changes from its upstream
```

`build` reads the upstream artifacts named in the lock from `--input-dir`, checks each against its
pinned size and SHA-256 (an unpinned artifact is refused, and so is a size or hash mismatch; the
size is checked first, so an oversized file is never hashed), and writes
`<out>/<pack>/<version>/pack.db`, `manifest.json` and the licence file (`LICENSE`). It prints one
JSON line with the pack's SHA-256, size and row count and the licence file's path and SHA-256.
Nothing is written when an artifact is refused.

Each pack ships its licence text next to `pack.db`, read from the upstream archive at build time
and never written from memory: WordNet's copyright notice and disclaimer (the header of its data
and index files), the Python documentation's copyright page and PSF licence (`copyright.txt` and
`license.txt`), and the Apache-2.0 and MIT texts of the Rust distribution (with its COPYRIGHT third-party notices when the archive has them). The share-alike builders
follow the same rule: `mdn` ships the content repository's `LICENSE.md` from its archive, and
`wiktionary-en`, whose extraction holds no licence, ships the one licence `.txt` file (the
licence's plain-text legal code) that its lock entry pins as a second upstream artifact. An
archive or entry that does not hold the text stops the build before anything is written. An archive is read member by
member into memory, never extracted; links, directories and members whose names leave the archive
(`../x`, `/x`) are skipped, and the size of one member and of all members is capped.

The same input and the same `--builder-commit` give the same bytes: entries are written in a
fixed order, and the manifest carries `built_at` from the lock rather than the clock.

## The lock file

`packs/lookup.lock` pins, per pack, its upstream artifacts (URL, SHA-256, size), the attribution
and licence the manifest carries, and the published pack (`release`). A release in state
`pending` has not been built and published, and is not installable. To change a pin, download the
new artifact, run `lookup-packs pin`, update the lock (and `built_at`), and run
`scripts/ci/lookup-packs-verify.sh --real` for the pack.

## Sources and limits

- **WordNet**: one entry per lemma and part of speech, senses in WordNet's order with synonyms,
  broader terms and examples. Irregular forms come from the `*.exc` files; regular noun and verb
  endings are generated, so `ran` and `banked` find `run` and `bank`.
- **Rust standard library**: stable, public, documented API: modules, types, traits, functions,
  macros, the methods of inherent `impl` blocks (`Vec::push`, `str::split`), enum variants and
  trait methods. rustdoc JSON is published for nightly toolchains only, so the pin is a dated
  nightly (`rust-docs-json-preview`); only stable items are listed. The builder reads
  `format_version` 61 and refuses another. rustdoc's JSON omits the inherent methods that `alloc`
  adds to slices and `str` (such as `[T]::sort` and `str::replace`), so they are not in the pack.
  A `const fn` whose `const_stability` is unstable is shown without `const`. The entry URLs point
  at the stable docs (`doc.rust-lang.org/std/`) while the content is a pinned nightly's, so an
  item added after the last stable release can have a signature or page that the stable site does
  not show yet, and a page that moved can be missing there; the nightly's `stable` flag already
  keeps unstable items out.
- **Python**: every signature in the `library/` and `builtins/` pages, with the first paragraphs of
  its body; module pages give a module entry.
- **Share-alike builders** (inactive until their lock entries exist): `wiktionary-en` reads the
  wiktextract JSON lines of the English Wiktionary (plain or `.gz`) as a stream and keeps English
  headwords only: senses (up to 8), up to 3 examples, up to 6 synonyms, inflected forms as
  aliases, a short etymology and one pronunciation. `mdn` reads the content repository archive
  at a pinned commit: the English `javascript`, `css`, `html`, `api` and `http` reference pages,
  with macros and links reduced to text and the examples, specifications, compatibility and
  see-also sections dropped. `lookup-packs changes <pack>` prints the statement of what each
  one changes, for the release notice.

## Verifying

`scripts/ci/lookup-packs-verify.sh` validates the lock and runs the tests (fixtures in the real
upstream formats, built twice and compared). With `--real` it also downloads the pinned upstream
artifacts, builds each real pack twice, compares the two, prints the sizes and checks a few
lookups.

## MDN pack (held)

Node 69/L3, measured 2026-12-14. Builder commit: `8c90dfc332423e4170fcb2f91a6df3c921378655`, the full 40-character string. The pack
hash depends on the builder commit string (the manifest records it exactly as given), so the pack
must be rebuilt and re-pinned at the publishing builder commit, and a short form of the SHA gives
a different hash.

Source: the GitHub archive of `mdn/content` at commit
`7e96a92b2cc0e21df7df4e8b76d2fcffed9f98bf` (59,977,240 bytes). The builder ran twice with the
same bytes.

| Measure                    | Value                                                            |
| -------------------------- | ---------------------------------------------------------------- |
| `pack.db` size             | 43,106,304 bytes (41.1 MiB), 11,365 entries                      |
| `pack.db` SHA-256          | `3c2ab01f...d6a3a99` (full value in the lock comment)            |
| Build time                 | about 1.5 s                                                      |

Spot check of 100 headwords (`scripts/spot_check_mdn.py <unpacked archive> <pack.db>`): the script
draws 100 entries with a fixed seed, finds each page's `index.md` in the pinned archive and checks
that every word of the pack text is in the upstream page and that the words appear in the same
order, allowing for the dropped sections and the macros reduced to text. Result: 100 of 100 pass;
the most words not found in one entry was 2 of 181. Headwords are the pages' own front-matter
titles (some CSS titles keep their backticks, as upstream writes them).

Disk budget (Q2, 1.5 GB for all installed packs): 41.1 MiB is about 2.7% of 1,536 MiB, so MDN
fits with room for the other packs.

**L3 acceptance is partial while the hold stands.** Done: the reproducible build, the size, the
Q2 comparison, the spot check and the NOTICE. Not runnable until clearance uncomments the lock
entry: `scripts/ci/lookup-packs-verify.sh --pack mdn` (the lock lists no such pack), the attribution
test on the real pack, and the `wiktionary-en` half of the node.

The pack stays out of the lock until LIC-69 closes: `licence_cleared` is `false` and the release
state is `pending`, so nothing installs or ships it.
