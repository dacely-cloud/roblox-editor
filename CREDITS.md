# Credits: original files used

roblox-editor is the person's own editor for their Roblox places. Nothing from
Roblox Studio is copied into this repository or compiled into the program. The
files below are downloaded from Roblox's own CDN into
`~/.local/share/roblox-editor/studio` on first launch and read at run time only,
through `~/.local/share/roblox-editor/content` (`ROBLOX_EDITOR_CONTENT_DIR` points it
elsewhere).

| File in the game's folder | Used for |
|---|---|
| `content/fonts/*.mesh` (e.g. `content/fonts/torso.mesh`, `leftarm.mesh`, `rightarm.mesh`, `sword.mesh`, `rocketlauncher.mesh`) | `rbxasset://fonts/…` meshes that places reference (SpecialMesh / MeshPart) |
| `content/textures/*` (e.g. `content/textures/face.png`, `SwordTexture.png`, `rocketlaunchertex.png`, `water/normal_21.dds`) | `rbxasset://textures/…` images on parts, decals and meshes |
| `content/sounds/*` | `rbxasset://sounds/…` sounds played by Sound instances |
| `content/fonts/families/*.json` | named by `Font` / `FontFace` values (`rbxasset://fonts/families/…`): which face file holds each weight and style |
| `content/fonts/*.ttf`, `content/fonts/*.otf` (e.g. `Oswald-Regular.ttf`, `Sarpanch-Regular.ttf`, `BuilderExtended-Bold.otf`, `Montserrat-Bold.ttf`) | the text of TextLabels, TextButtons and TextBoxes in GUIs, drawn with the same font files Studio uses |
| `content/fonts/BuilderSans-Regular.otf`, `SourceSansPro-Regular.ttf`, `NotoSans*UI-Regular.ttf`, `NotoNaskhArabicUI-Regular.ttf` | fallback glyphs for GUI text whose font lacks a character (e.g. "▶" in Sarpanch), after the text's own font |

System fonts, read at run time when installed (not part of Studio or
roblox-editor): `NotoSansSymbols2-Regular.ttf`, `NotoSansSymbols-Regular.ttf`
(Noto, SIL OFL) and `DejaVuSans.ttf` (DejaVu, Bitstream Vera licence) under
`/usr/share/fonts`, as the last fallbacks for symbols in GUI text and the
editor's own text.

Read straight from the Studio install at run time (read only, never
copied; found as `ROBLOX_EDITOR_STUDIO_DIR`, else the folder the content link
points into, else the copy roblox-editor downloads on first run from Roblox's
deployment CDN into `~/.local/share/roblox-editor/studio` (`crates/roblox-editor-core/src/studio_content.rs`),
else `~/.local/share/roblox-editor/studio`):

| File in the game's folder | Used for |
|---|---|
| `ExtraContent/scripts/PlayerScripts/StarterPlayerScripts/PlayerScriptsLoader.lua`, `PlayerModule.module.lua` and the `PlayerModule.module/` folder (CameraModule, ControlModule, CommonUtils) | Roblox's default player controller, put into StarterPlayerScripts at Play as Studio does |
| `ExtraContent/scripts/PlayerScripts/StarterPlayerScriptsCommon/RbxCharacterSounds.lua` (+ `RbxCharacterSounds/AtomicBinding.lua`) | the default character sounds script |
| `content/avatar/scripts/humanoidHealthRegenScript.rbxmx`, `humanoidAnimateR15_DEPRECATED_20260813.rbxm`, `humanoidAnimatePlayEmote.rbxm` | the Health and Animate scripts each character gets |
| `PlatformContent/pc/textures/studs.dds` | legacy surfaces (Studs, Inlet, Weld, Glue, Universal) on parts |
| `PlatformContent/pc/terrain/materials.json` | default terrain colours (`base_color`) |
| `content/avatar/characterR15DynamicHeadV2.rbxm`, `content/avatar/defaultDynamicHead.rbxm` | Roblox's default R15 body for characters in Play (body-part MeshParts, WrapTarget cages, attachments, Motor6Ds) and its head |
| `content/avatar/character.rbxm`, `content/avatar/heads/head.mesh` | Roblox's default R6 body, and the mesh drawn for SpecialMesh MeshType Head |
| `ReflectionMetadata.xml` | the Insert Object popup's categories (ClassCategory) and the Explorer's sibling order (ExplorerOrder) |
| `content/fonts/BuilderSans-Regular.otf`, `BuilderSans-Bold.otf` (through the content link) | the editor's own text, as Studio's panels and ribbon use |

Studio's rules and default values (camera speed settings, the fly speed-up
rule, wheel zoom, snap increments) are written into roblox-editor's own code; no
Studio code is copied. The settings in `crates/roblox-editor-core/src/mech.rs` use values measured from Studio (listed in
`docs/MECHANICS.md` and `mechanics.json`): camera speed, wheel step, field of view, snap increments, part defaults, theme colours, Studio's settings in an offline Studio's `appdata/Roblox/GlobalSettings_13.xml`, and Output messages seen while playing og.rbxl and Place A in an offline Studio. The fidelity captures in `../checks/compare/*/studio/` (screenshots, Output, structural dumps, physics facts) are Studio's own, taken offline in an offline Studio by `tools/fidelity/fidelity.py`; the R15 hip height, part sizes, resting height, jump apex, fall time and walk speed used in code come from them.

Downloaded at run time from Roblox's public asset delivery (no login; `docs/MATERIALS.md`) and cached in `~/.cache/roblox-editor/assets`: the material texture packs Studio uses and their images, the default animations Roblox's Animate scripts ask for, the body part meshes and cages the body files above point at, and any other public asset a place uses. The material tables (pack ids, colours), the HACD collision settings and the
material texture repeat are matched to Studio; the values are written into
roblox-editor's own code.

With the person's own Roblox session (`docs/AUTH.md`; signed in only), the same endpoint also gives assets Roblox serves to signed-in accounts: the current dynamic head of the R15 body file (mesh, cage, face), the person's avatar items (clothing, accessories, layered clothing), models a place loads with InsertService, and the person's own places. Those meshes are often Draco-compressed; they are decoded with the `draco-core` crate (Apache-2.0, a Rust reading of Google's Draco format). The self-test's "catalog-assets" step puts on Roblox's catalog item "Hooded Jacket - Gray" (8516620262). The place-upload route `/ide/publish/UploadExistingAsset` is the one Studio uses for publishing (`docs/AUTH.md`).

Other files read at run time, outside the game's folder: an optional local asset
store (`ROBLOX_EDITOR_LOCAL_ASSETS=<folder>` of `<id>[.ext]` files, off by default) and the person's rbxasset
upload ledger `~/.local/share/rbxasset/ledger.json` with the files it points
at (FBX model uploads among them, imported in memory). All read only:
roblox-editor writes nothing into either.

GUI measurements (top bar inset, text widths) were taken from Studio in
an offline Studio; Place A' own notes on its uploads (Shared/GunMeshes, GrenadeArt)
confirmed how Roblox places imported FBX meshes.

## r-engine, r-object and r-interface

roblox-editor's parity work uses the Anime-Vanguards projects
[r-engine](https://github.com/Anime-Vanguards/r-engine),
[r-object](https://github.com/Anime-Vanguards/r-object) and
[r-interface](https://github.com/Anime-Vanguards/r-interface) (each
© 2026 its authors, GPL-2.0-or-later) as references for Roblox behaviour:
r-engine's parity probes and their recorded Roblox outputs
(`tools/parity/`) are what many of roblox-editor's engine behaviours are checked
against. Some code is derived from r-engine and used here under GPL-3.0,
with a notice at the top of each file:

| roblox-editor file | Derived from (r-engine) |
|---|---|
| `crates/roblox-editor-engine/src/runtime_json.rs` (JSONEncode number writer, JSONDecode parser and typed objects) | `src/services/json.rs` |
| `crates/roblox-editor-physics/src/query_shapes.rs` (wedge/corner-wedge hull and truss ray tests) | `src/world/convex.rs`, `src/world/query.rs` |

## rbx_mesh

[rbx_mesh](https://github.com/krakow10/rbx_mesh) by krakow10, MIT or
Apache-2.0, was the reference for the layouts of the collision data in unions
and MeshParts (`CSGPHS` versions 3 to 8 and `CSGK` keys) that
`crates/roblox-editor-physics/src/csgphs.rs` reads. The reader is roblox-editor's own;
no code of rbx_mesh is copied or built in.

## ReShade FX language

`crates/roblox-editor-reshade-fx` compiles ReShade FX effects (`.fx`) to WGSL. Its
language front end is derived from [ReShade](https://github.com/crosire/reshade),
© 2014 Patrick Mours, BSD-3-Clause, rewritten in Rust: the licence is
`crates/roblox-editor-reshade-fx/LICENSE-RESHADE` and each derived file has a
notice at its top. roblox-editor does not contain, build or load ReShade, comes
with no effect files, and is not affiliated with or endorsed by ReShade.

## Bundled third-party art

| What | Licence | Used for |
|---|---|---|
| [Tabler Icons](https://tabler.io/icons) 3.50.0 (`app/assets/tabler/`: `tabler-icons.ttf`, `tabler-icons-filled.ttf`, the name → code point lists made from its CSS, and its `LICENSE`), © 2020-2026 Paweł Kuna | MIT | every ribbon, menu, top-row and class icon (src/ti.rs, src/class_icons.rs); no Roblox icon is copied |

## Vendored and patched crates

Under `vendor/`, each with its upstream licence file and a note of what
roblox-editor changed and why:

| Crate | Licence | Change |
|---|---|---|
| `luau0-src` (Luau) | MIT | host hooks, incl. `lua_hostcall` (`vendor/luau0-src/PATCHES.md`) |
| `mlua` 0.12.2 | MIT | `Lua::with_current_state` for the direct Instance bridge (`vendor/mlua/PATCHES.md`) |
| `rbx_dom_weak` 4.3.0 (rbx-dom) | MIT | bulk child detach and end-first child removal (`vendor/rbx_dom_weak/PATCHES.md`) |
| `rustls` 0.23.49 | Apache-2.0 / ISC / MIT | `vendor/rustls/RobloxEditor-PATCH.md` |
| `egui` 0.36.2 | MIT / Apache-2.0 | click selection on press (see the root `Cargo.toml`) |
| `mlua-sys` | MIT | see the root `Cargo.toml` |
| `luau-analysis` 0.745 (Luau) | MIT | unmodified (`vendor/luau-analysis/README.md`) |
| `rbx_binary` 3.1.0 (rbx-dom) | MIT | `vendor/rbx_binary/PATCHES.md` |
| `egui-wgpu`, `epaint` 0.36.2 | MIT / Apache-2.0 | see the root `Cargo.toml` |
| `egui_dock` 0.21.1 | MIT | see the root `Cargo.toml` |
| `wgpu-hal` 30.0.2 | MIT / Apache-2.0 | see the root `Cargo.toml` |
| `winit` 0.30.13 | Apache-2.0 | see the root `Cargo.toml` |
| `parry3d` 0.31.1, `rapier3d` 0.36.1 | Apache-2.0 | see the root `Cargo.toml` |


## Bundled fallback fonts

The editor and player include unmodified regular faces from
[Noto](https://github.com/notofonts/noto-fonts/tree/main/hinted/ttf),
[Arimo](https://github.com/googlefonts/arimo/tree/main/fonts/ttf) and
[Twemoji Mozilla](https://github.com/mozilla/gecko-dev/blob/master/browser/fonts/TwemojiMozilla.ttf).
When a Chinese, Japanese or Korean glyph is missing, native builds can cache
[Noto Sans CJK JP 2.004](https://github.com/notofonts/noto-cjk/tree/Sans2.004/Sans/OTF/Japanese).
See the [copyright notices](assets/fallback/NOTICE.txt),
[SIL Open Font License](assets/fallback/OFL.txt) and
[Twemoji credits and license](assets/fallback/Twemoji-LICENSE.md).

## Openly licensed fonts for the offline players

`assets/fonts` holds unmodified files, from their official sources, for the
faces Roblox's font families name. [files.tsv](assets/fonts/files.tsv) gives
each file's source, checksum and licence; the licence texts are in
[licenses](assets/fonts/licenses). They are not compiled into any build: a
player without Studio's content asks its host for the ones a place uses.

Builder Sans, Builder Extended, Builder Mono, Highway Gothic, Roman Antique
and Zekton have no open licence. [faces.tsv](assets/fonts/faces.tsv) names
what is drawn instead: Figtree, Montserrat, Roboto Mono, Overpass, IM Fell
English and Electrolize, with the line height of the original.

## Movement sounds

`assets/sounds` holds the character's steps, jump, landing, get-up, fall, swim,
splash and death sounds for players without Studio's content. All are cut from
recordings on [Freesound](https://freesound.org) published under
[CC0 1.0](https://creativecommons.org/publicdomain/zero/1.0/), taken from the
44.1 kHz copies in [FSD50K](https://zenodo.org/records/4060432), by sturmankin
(running), Ryding (jacket), TylerAM, animationIsaac and Adam_N (falls), corkob and
Zixem (wind), EpicWizard (paddling), NIkhill Kumar and qubodup, after blaukreuz
(splashes). [files.tsv](assets/sounds/files.tsv) gives each file's source pages,
authors, edits and checksum. None comes from Roblox.
