# Third-party notices

This repository combines project code with material owned by others. Each item
below keeps its owner and terms; the project's code license does not relicense
any of it.

| What | Where | Owner / terms |
| --- | --- | --- |
| Project code | everything not listed below | `AGPL-3.0-only` (see `LICENSE`) |
| Code and rules derived from WFSim | engine modules listed in [WFSim](#wfsim) | WFSim by magenie33, `AGPL-3.0-or-later`; distributed here under AGPL-3.0 |
| Data imported from WFSim | `data/mechanics/combat-reference.json`, `sniper-mechanics.json`, `battery-profiles.json`, parts of `data/weapon_mechanics_overrides.json` | game facts, credited to WFSim |
| Native MOD family index | `rust/wfcore-server/compat/mod_families.json` | Warframe game data, sourced from [warframe-weapon-loadout-build](https://github.com/superexboom/warframe-weapon-loadout-build/blob/86be5a0831df1b683d9fadd7bc85d549b5651c79/data/mechanics/mod-families.json) |
| WFSim benchmark outputs | `tests/fixtures/*_board_20260926.json` | WFSim, `CC BY-NC-SA 4.0` |
| WARFRAME Wiki module copy | `data/sources/wiki/stance_data_2026-08-23.lua` | WARFRAME Wiki contributors, `CC BY-NC-SA 3.0` |
| Game data, text and artwork | `data/export/`, data sidecars, `frontend/assets/`, `tools/archon_frame_source/` | © Digital Extremes Ltd. — no license granted |
| WFHelper assets | Riven card shell, polarity and element icons | WFHelper, MIT (artwork remains Digital Extremes') |
| warframe-items data and images | generation inputs; Warframe portraits, Warframe-mod, Arcane, ability and shard icons; one MOD illustration | WFCD, MIT (artwork remains Digital Extremes') |
| Three.js and OrbitControls | `frontend/arena/vendor/three.module.js`, `three.core.js`, `OrbitControls.js` | Three.js Authors, MIT; complete notice in `frontend/arena/vendor/LICENSE-three.txt` |
| Overframe ability statistics | `data/overframe_abilitystats.json` | game facts, credited to Overframe |

## License scope

Project-authored source code that does not carry a separate notice, including
the bundled `vendor/wfarsenal` calculation engine, the `native/wfcore` Rust core
and this project's modifications to derived code, is distributed under
`AGPL-3.0-only` as stated in `LICENSE`.

The AGPL does not cover Warframe names, artwork, icons, card text, extracted game
data, or the Creative Commons material listed above. Files under a Creative
Commons license keep that license, including its NonCommercial and ShareAlike
terms, when redistributed with this project.

## WFSim

**WFSim** — <https://github.com/magenie33/wfsim>, by **magenie33** (maintainer and
copyright holder) and the WFSim contributors. Code license: `AGPL-3.0-or-later`.
Data terms: WFSim's `LICENSE-DATA.md`. Name: WFSim's `TRADEMARK.md`.

This project is **based in part on WFSim**. It is a separate project with its own
name: it is not WFSim, is not maintained by the WFSim project, and is not
endorsed by it. The WFSim name is used here only to state where material comes
from, and the WFSim logo is not used.

### Derived code and rules

The following parts of this project's engine are ports of WFSim code, or
transcriptions of mechanics documented in WFSim's `docs/MECHANICS.md`,
`docs/OPTIMIZER.md`, `docs/BUFFS.md` and `docs/UI.md`. Source comments in the
code name the WFSim file, section or commit each rule comes from (pinned commits
include `b98b3d4`, `69e6a139`, `7399c9e`, `5809c383`, `c993d6ffc`,
`ef4fa11f7284` and `d12163712546`).

- `vendor/wfarsenal/damage.py` — windowed status-stack ramp and InstantRespawn
  semantics; DoT tick groups with the +1 accumulator; the single-target Gas
  cloud; per-hit damage-type quantization; base crit-damage quantization;
  per-proc DoT seeds by crit tier; per-trigger ammo cost; emergent trigger
  stacking (`StackPolicy::Emergent`); the kill score as a rate; weak-point,
  shotgun status-chance and faction-bracket conventions.
- `vendor/wfarsenal/combat_replay.py`, `manual_combat.py` — the event-replay
  model (pause and reload handling after `fight/after.rs`, pellet status
  payloads after `fight/pellet.rs`, syndicate and debuff behaviour from WFSim
  data), shield-gate leak, pile detonation and magazine-less weapons.
- `vendor/wfarsenal/beam_ramp.py` — held-beam ramp and idle decay, ported from
  WFSim `beam.rs`.
- `vendor/wfarsenal/optimizer.py` — the search-scope model and the full 1-swap
  neighbourhood hill-climb (`optimizer/search.rs`), and profile budgeting.
- `vendor/wfarsenal/sniper.py`, `event_profiles.py`, `status_arcanes.py`,
  `arcane_runtime.py`, `deferred_spread.py` — sniper combo, battery and spin-up
  semantics, the Encumber pool, Arcane stacking and spread sampling.
- `vendor/wfarsenal/proc_probability.py`, `combat_replay.py`, `damage.py` —
  Electricity/Gas shared clocks, latest successful proc landing (M100), and
  ordinary Electricity on Magnetic shield/Overguard break (M08), based on
  WFSim `fight/dot.rs`, `debuffs.rs`, `ticks.rs` and `stacks.rs` at
  `ad5849ddce87c2934efdb2c65edfb0c0340483c8`. Portable supplies its own conditional
  expected-moment implementation and documents its approximation boundaries.
- `native/wfcore/src/` — the Rust ports of the rules above.
- `app.py`, `frontend/app.js` — Archgun-on-ground Arcane slots and the KPM
  replay view follow WFSim's conventions.
- `tools/` — importers that read WFSim's data files (`import_combat_reference.py`,
  `import_sniper_mechanics.py`, `import_battery_profiles.py` and related
  `import_*` / `refresh_*` scripts) and comparison tools that run WFSim's
  published runtime locally (`fetch_wfsim_runtime.py`, `run_reference_wasm.mjs`,
  `wfsim_sweep.py`, `compare_*`). No WFSim executable, WebAssembly module or
  website asset is redistributed.

WFSim's code is `AGPL-3.0-or-later`; the derived parts are distributed here
under AGPL-3.0, keeping this attribution.

### Data, measurements and benchmark outputs

- **Game data.** `data/mechanics/combat-reference.json` records WFSim source
  commit `b98b3d456393131857e1c0e247b19aac6ecc08f4`: its weak-point charged
  Incarnon profiles, syndicate families, enemy-affinity reference and audited
  base-attack records were imported from WFSim's YAML data, each with its source
  path and SHA-256. Internal identities were matched independently against local
  game-package fields. `sniper-mechanics.json`, `battery-profiles.json` and
  entries of `data/weapon_mechanics_overrides.json` were cross-checked against
  WFSim's weapon data. These are facts about the game, credited to WFSim.
- **Measurements.** Code comments cite WFSim's in-game measurement entries
  (`M27`, `M57`, `M58`, `M61`, `M80`, `M89`, `M100`, `M102`, `M108`, `M114`, …).
  This project implements the observed rules; it does not reproduce the
  write-ups. WFSim publishes its measurement corpus under `CC BY-NC-SA 4.0`,
  credited to WFSim and to the contributor each entry names.
- **Benchmark outputs.** `tests/fixtures/archgun_board_20260926.json`,
  `nonmelee_board_20260926.json` and `status_arcane_board_20260926.json` contain
  sample board rows from wfsim.app and reference figures from running WFSim's
  engine, used as regression fixtures. They are WFSim output, licensed
  `CC BY-NC-SA 4.0` with attribution to WFSim, and are not covered by this
  project's AGPL license.

## WARFRAME Wiki

Weapon statistics in `data/wiki_weapon_overrides.json` were read from the
[WARFRAME Wiki](https://wiki.warframe.com/) (`Module:Weapons/data/*` through the
MediaWiki API) and stored as facts in this project's own schema.

`data/sources/wiki/stance_data_2026-08-23.lua` is a copy of the wiki page
[`Module:Stances/data`](https://wiki.warframe.com/w/Module:Stances/data) as of
2026-08-23, by the WARFRAME Wiki contributors. The wiki declares its content
under [CC BY-NC-SA 3.0](https://creativecommons.org/licenses/by-nc-sa/3.0/); that
license applies to this file, which is kept unmodified. `data/stances.json` is
generated from it together with game data.

`data/mechanics/warframe-forms.json` also cross-checks Sevagoth Shadow ability
rank vectors against the official ability articles (Embrace, Consume, Death's
Harvest, Reunite and Exalted Shadow). The four corresponding ability icons are
served from the same official Wiki and bundled locally; they remain Digital
Extremes artwork rather than project-licensed assets.

## Digital Extremes

*Warframe* is a trademark of Digital Extremes Ltd. This is an unofficial
community tool, not affiliated with or endorsed by Digital Extremes. No Warframe
or Digital Extremes logo is used as this project's branding.

The following are the copyright of Digital Extremes Ltd. They are not licensed by
this project, are not covered by the AGPL, and no grant is made here:

- **Game data and text** — `data/export/` and the data sidecars under `data/`,
  generated from the game client's packages, `Languages.bin` localization,
  Digital Extremes' Public Export, and analysis of the game client; MOD, Arcane,
  ability and evolution card text and localized names.
- **Artwork** — everything under `frontend/assets/` except the
  project-written manifests (`ASSETS.md`, `index.json`, `data-assets.json`):
  MOD illustrations and card frames (from the official 2D
  asset export and the Warframe Companion 5.3.5.0 app package), weapon icons,
  enemy icons (game interface textures), Warframe portraits, ability, Arcane and
  Archon Shard icons, stance art, polarity and element glyphs, Riven art and the
  Riven app icon (`riven/riven-icon.png` / `.ico`).
- **Source textures** — `tools/archon_frame_source/` (in-game card renders
  published on the WARFRAME Wiki and client textures used to rebuild Archon MOD
  frames).

They are included so that the item a user is configuring can be recognized and
its in-game wording compared with the calculation. Anyone redistributing this
repository should reach their own conclusion about this material. Anything
Digital Extremes asks to have removed will be removed; open an issue on this
repository.

## WFHelper assets

`frontend/assets/riven/riven-template.webp`, polarity icons, and element icons were copied from WFHelper at commit `b310f18aaa9351cae14b74a4409fbfced6d6b90e`. The MIT license below covers WFHelper's own work; the artwork itself remains Digital Extremes'.

MIT License

Copyright (c) 2026 WFHelper

Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
SOFTWARE.

## warframe-items

`WFCD/warframe-items` (<https://github.com/WFCD/warframe-items>, commit `6c90d27600ad98a47a4d4e99bb7550bddfea2217`) supplied generation inputs (`Mods.json` and `i18n.json`) and its image set for Warframe portraits, Warframe-mod, Arcane, ability and Archon Shard icons, and `frontend/assets/mods/art/WarframeItems/NightwaveLasGooPistolAugmentMod.jpg`. The MIT license below covers that repository's own work; the images are Digital Extremes artwork.

MIT License

Copyright (c) 2017 Kaptard

Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
SOFTWARE.

## Overframe

`data/overframe_abilitystats.json` holds Warframe ability statistics (labels,
values and scaling modifiers per ability) read from
[Overframe](https://overframe.gg/); the game generator uses it to label and fill
ability panels. The ordinary Shadow's rank-30 panel and independent loadout
entry were cross-checked against its public Overframe page. Overframe is
credited as the source; this project is not affiliated with Overframe.

## Design references

The interaction model was studied against the MIT-licensed open-source RivenMirror project (`pa001024/riven-mirror`, commit `8dd93e4`) and the open-source Sub2API interface. No RivenMirror application code or branding is included.

## Standalone Rust server

The following crates are in the locked standalone dependency graph. For packages offering MIT as an alternative we select MIT. The MIT permission and warranty terms reproduced above apply with the upstream notices in the table.

### Runtime dependencies

| Locked crate | Upstream | License expression | Copyright or upstream attribution |
| --- | --- | --- | --- |
| `ascii 1.1.0` | https://github.com/tomprogrammer/rust-ascii | `Apache-2.0 OR MIT` | 2017 Thomas Bahn and contributors and 2014 The Rust Project Developers |
| `chunked_transfer 1.5.0` | https://github.com/frewsxcv/rust-chunked-transfer | `MIT OR Apache-2.0` | 2015 The tiny-http Contributors and The rust-chunked-transfer Contributors |
| `equivalent 1.0.2` | https://github.com/indexmap-rs/equivalent | `Apache-2.0 OR MIT` | Copyright (c) 2016--2023 |
| `foldhash 0.2.0` | https://github.com/orlp/foldhash | `Zlib` | 2024 Orson Peters |
| `hashbrown 0.17.1` | https://github.com/rust-lang/hashbrown | `MIT OR Apache-2.0` | 2016 Amanieu d’Antras |
| `httpdate 1.0.3` | https://github.com/pyfisch/httpdate | `MIT OR Apache-2.0` | 2016 Pyfisch |
| `indexmap 2.14.2` | https://github.com/indexmap-rs/indexmap | `Apache-2.0 OR MIT` | Copyright (c) 2016--2017 |
| `itoa 1.0.19` | https://github.com/dtolnay/itoa | `MIT OR Apache-2.0` | David Tolnay |
| `log 0.4.35` | https://github.com/rust-lang/log | `MIT OR Apache-2.0` | 2014 The Rust Project Developers |
| `memchr 2.8.3` | https://github.com/BurntSushi/memchr | `Unlicense OR MIT` | 2015 Andrew Gallant (manifest also credits bluss) |
| `serde 1.0.229` | https://github.com/serde-rs/serde | `MIT OR Apache-2.0` | Erick Tryzelaar and David Tolnay |
| `serde_core 1.0.229` | https://github.com/serde-rs/serde | `MIT OR Apache-2.0` | Erick Tryzelaar and David Tolnay |
| `serde_json 1.0.154` | https://github.com/serde-rs/json | `MIT OR Apache-2.0` | Serde JSON contributors |
| `tiny_http 0.12.0` | https://github.com/tiny-http/tiny-http | `MIT OR Apache-2.0` | 2014–2019 The tiny-http contributors |
| `zmij 1.0.23` | https://github.com/dtolnay/zmij | `MIT` | David Tolnay |

### Procedural macro build dependencies

| Locked crate | Upstream | License expression | Copyright or upstream attribution |
| --- | --- | --- | --- |
| `serde_derive 1.0.229` | https://github.com/serde-rs/serde | `MIT OR Apache-2.0` | Erick Tryzelaar and David Tolnay |
| `proc-macro2 1.0.107` | https://github.com/dtolnay/proc-macro2 | `MIT OR Apache-2.0` | David Tolnay and Alex Crichton |
| `quote 1.0.47` | https://github.com/dtolnay/quote | `MIT OR Apache-2.0` | David Tolnay |
| `syn 3.0.10` | https://github.com/dtolnay/syn | `MIT OR Apache-2.0` | David Tolnay |
| `unicode-ident 1.0.27` | https://github.com/dtolnay/unicode-ident | `(MIT OR Apache-2.0) AND Unicode-3.0` | David Tolnay and Unicode, Inc. |

### foldhash and the Zlib license

The preserve_order feature of serde_json enables its foldhash dependency. In the shipped std configuration, serde_json uses RandomState. Its foldhash map hasher is selected in the no_std branch. Inclusion in the dependency inventory does not establish that foldhash machine code survived release LTO.

```text
Copyright (c) 2024 Orson Peters

This software is provided 'as-is', without any express or implied warranty. In
no event will the authors be held liable for any damages arising from the use of
this software.

Permission is granted to anyone to use this software for any purpose, including
commercial applications, and to alter it and redistribute it freely, subject to
the following restrictions:

1. The origin of this software must not be misrepresented; you must not claim
    that you wrote the original software. If you use this software in a product,
    an acknowledgment in the product documentation would be appreciated but is
    not required.

2. Altered source versions must be plainly marked as such, and must not be
    misrepresented as being the original software.

3. This notice may not be removed or altered from any source distribution.
```

### unicode-ident data license

Unicode-3.0 applies in addition to the selected MIT terms.

```text
UNICODE LICENSE V3

COPYRIGHT AND PERMISSION NOTICE

Copyright © 1991-2023 Unicode, Inc.

NOTICE TO USER: Carefully read the following legal agreement. BY
DOWNLOADING, INSTALLING, COPYING OR OTHERWISE USING DATA FILES, AND/OR
SOFTWARE, YOU UNEQUIVOCALLY ACCEPT, AND AGREE TO BE BOUND BY, ALL OF THE
TERMS AND CONDITIONS OF THIS AGREEMENT. IF YOU DO NOT AGREE, DO NOT
DOWNLOAD, INSTALL, COPY, DISTRIBUTE OR USE THE DATA FILES OR SOFTWARE.

Permission is hereby granted, free of charge, to any person obtaining a
copy of data files and any associated documentation (the "Data Files") or
software and any associated documentation (the "Software") to deal in the
Data Files or Software without restriction, including without limitation
the rights to use, copy, modify, merge, publish, distribute, and/or sell
copies of the Data Files or Software, and to permit persons to whom the
Data Files or Software are furnished to do so, provided that either (a)
this copyright and permission notice appear with all copies of the Data
Files or Software, or (b) this copyright and permission notice appear in
associated Documentation.

THE DATA FILES AND SOFTWARE ARE PROVIDED "AS IS", WITHOUT WARRANTY OF ANY
KIND, EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF
MERCHANTABILITY, FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT OF
THIRD PARTY RIGHTS.

IN NO EVENT SHALL THE COPYRIGHT HOLDER OR HOLDERS INCLUDED IN THIS NOTICE
BE LIABLE FOR ANY CLAIM, OR ANY SPECIAL INDIRECT OR CONSEQUENTIAL DAMAGES,
OR ANY DAMAGES WHATSOEVER RESULTING FROM LOSS OF USE, DATA OR PROFITS,
WHETHER IN AN ACTION OF CONTRACT, NEGLIGENCE OR OTHER TORTIOUS ACTION,
ARISING OUT OF OR IN CONNECTION WITH THE USE OR PERFORMANCE OF THE DATA
FILES OR SOFTWARE.

Except as contained in this notice, the name of a copyright holder shall
not be used in advertising or otherwise to promote the sale, use or other
dealings in these Data Files or Software without prior written
authorization of the copyright holder.
```

### Local changes to tiny_http 0.12.0

The Portable engine maintainers modified the [tiny_http upstream baseline](https://github.com/tiny-http/tiny-http/tree/212b1c45852fef2093dc1374875a9393c55eb4b9), commit `212b1c45852fef2093dc1374875a9393c55eb4b9`. The upstream crate SHA-256 is `389915df6413a2e74fb181895f933386023c71110878cd0825588928e64cdc82`. The vendored source retains LICENSE-MIT and LICENSE-APACHE.

- The manifest trims development and TLS dependencies. The server and test constructors support a configurable body limit and reject ambiguous or oversized framing before body I/O.
- The accept loop limits live sockets, the parser pool and the dispatch queue. Each connection serves one request, with bounded request lines and headers, idle timeouts and absolute network phase deadlines.
- The request, response and stream adapters close rejected connections without draining bodies or sending an implicit 500. The fork removes pipelined sequential readers and writers and their internal re-exports.

### System runtimes in the four distributions

All four executables use the Rust standard library (Rust Project Developers, MIT OR Apache-2.0). The native system components depend on the target.

| Target | System runtime |
| --- | --- |
| linux-x86_64 | Statically linked musl libc, MIT, © 2005–2020 Rich Felker, et al. |
| linux-arm64 | Statically linked musl libc with AArch64 routines, same upstream notice below. |
| windows-x86_64 | Microsoft MSVC static CRT linked with crt-static. System DLL imports are supplied by Windows. The Microsoft toolchain redistribution terms cover its CRT. |
| darwin-arm64 | Links dynamically to the system-provided Apple libSystem.B.dylib. |

#### musl libc

The following upstream notice includes component-specific attributions. The release manifest does not record the exact musl archive selected by the linker. [Upstream COPYRIGHT, v1.2.5](https://github.com/ifduyue/musl/blob/v1.2.5/COPYRIGHT).

```text
musl as a whole is licensed under the following standard MIT license:

----------------------------------------------------------------------
Copyright © 2005-2020 Rich Felker, et al.

Permission is hereby granted, free of charge, to any person obtaining
a copy of this software and associated documentation files (the
"Software"), to deal in the Software without restriction, including
without limitation the rights to use, copy, modify, merge, publish,
distribute, sublicense, and/or sell copies of the Software, and to
permit persons to whom the Software is furnished to do so, subject to
the following conditions:

The above copyright notice and this permission notice shall be
included in all copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND,
EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF
MERCHANTABILITY, FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT.
IN NO EVENT SHALL THE AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY
CLAIM, DAMAGES OR OTHER LIABILITY, WHETHER IN AN ACTION OF CONTRACT,
TORT OR OTHERWISE, ARISING FROM, OUT OF OR IN CONNECTION WITH THE
SOFTWARE OR THE USE OR OTHER DEALINGS IN THE SOFTWARE.
----------------------------------------------------------------------

Authors/contributors include:

A. Wilcox
Ada Worcester
Alex Dowad
Alex Suykov
Alexander Monakov
Andre McCurdy
Andrew Kelley
Anthony G. Basile
Aric Belsito
Arvid Picciani
Bartosz Brachaczek
Benjamin Peterson
Bobby Bingham
Boris Brezillon
Brent Cook
Chris Spiegel
Clément Vasseur
Daniel Micay
Daniel Sabogal
Daurnimator
David Carlier
David Edelsohn
Denys Vlasenko
Dmitry Ivanov
Dmitry V. Levin
Drew DeVault
Emil Renner Berthing
Fangrui Song
Felix Fietkau
Felix Janda
Gianluca Anzolin
Hauke Mehrtens
He X
Hiltjo Posthuma
Isaac Dunham
Jaydeep Patil
Jens Gustedt
Jeremy Huntwork
Jo-Philipp Wich
Joakim Sindholt
John Spencer
Julien Ramseier
Justin Cormack
Kaarle Ritvanen
Khem Raj
Kylie McClain
Leah Neukirchen
Luca Barbato
Luka Perkov
M Farkas-Dyck (Strake)
Mahesh Bodapati
Markus Wichmann
Masanori Ogino
Michael Clark
Michael Forney
Mikhail Kremnyov
Natanael Copa
Nicholas J. Kain
orc
Pascal Cuoq
Patrick Oppenlander
Petr Hosek
Petr Skocik
Pierre Carrier
Reini Urban
Rich Felker
Richard Pennington
Ryan Fairfax
Samuel Holland
Segev Finer
Shiz
sin
Solar Designer
Stefan Kristiansson
Stefan O'Rear
Szabolcs Nagy
Timo Teräs
Trutz Behn
Valentin Ochs
Will Dietz
William Haddon
William Pitcock

Portions of this software are derived from third-party works licensed
under terms compatible with the above MIT license:

The TRE regular expression implementation (src/regex/reg* and
src/regex/tre*) is Copyright © 2001-2008 Ville Laurikari and licensed
under a 2-clause BSD license (license text in the source files). The
included version has been heavily modified by Rich Felker in 2012, in
the interests of size, simplicity, and namespace cleanliness.

Much of the math library code (src/math/* and src/complex/*) is
Copyright © 1993,2004 Sun Microsystems or
Copyright © 2003-2011 David Schultz or
Copyright © 2003-2009 Steven G. Kargl or
Copyright © 2003-2009 Bruce D. Evans or
Copyright © 2008 Stephen L. Moshier or
Copyright © 2017-2018 Arm Limited
and labelled as such in comments in the individual source files. All
have been licensed under extremely permissive terms.

The ARM memcpy code (src/string/arm/memcpy.S) is Copyright © 2008
The Android Open Source Project and is licensed under a two-clause BSD
license. It was taken from Bionic libc, used on Android.

The AArch64 memcpy and memset code (src/string/aarch64/*) are
Copyright © 1999-2019, Arm Limited.

The implementation of DES for crypt (src/crypt/crypt_des.c) is
Copyright © 1994 David Burren. It is licensed under a BSD license.

The implementation of blowfish crypt (src/crypt/crypt_blowfish.c) was
originally written by Solar Designer and placed into the public
domain. The code also comes with a fallback permissive license for use
in jurisdictions that may not recognize the public domain.

The smoothsort implementation (src/stdlib/qsort.c) is Copyright © 2011
Valentin Ochs and is licensed under an MIT-style license.

The x86_64 port was written by Nicholas J. Kain and is licensed under
the standard MIT terms.

The mips and microblaze ports were originally written by Richard
Pennington for use in the ellcc project. The original code was adapted
by Rich Felker for build system and code conventions during upstream
integration. It is licensed under the standard MIT terms.

The mips64 port was contributed by Imagination Technologies and is
licensed under the standard MIT terms.

The powerpc port was also originally written by Richard Pennington,
and later supplemented and integrated by John Spencer. It is licensed
under the standard MIT terms.

All other files which have no copyright comments are original works
produced specifically for use as part of this library, written either
by Rich Felker, the main author of the library, or by one or more
contibutors listed above. Details on authorship of individual files
can be found in the git version control history of the project. The
omission of copyright and license comments in each file is in the
interest of source tree size.

In addition, permission is hereby granted for all public header files
(include/* and arch/*/bits/*) and crt files intended to be linked into
applications (crt/*, ldso/dlstart.c, and arch/*/crt_arch.h) to omit
the copyright notice and permission notice otherwise required by the
license, and to use these files without any requirement of
attribution. These files include substantial contributions from:

Bobby Bingham
John Spencer
Nicholas J. Kain
Rich Felker
Richard Pennington
Stefan Kristiansson
Szabolcs Nagy

all of whom have explicitly granted such permission.

This file previously contained text expressing a belief that most of
the files covered by the above exception were sufficiently trivial not
to be subject to copyright, resulting in confusion over whether it
negated the permissions granted in the license. In the spirit of
permissive licensing, and of not having licensing issues being an
obstacle to adoption, that text has been removed.
```
