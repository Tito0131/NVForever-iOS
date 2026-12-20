# Mobile mod manager - data-only packages

The iOS title screen has a Mods entry **separate from the in-game Mods/MCM page**.
It manages private local copies, not a mod marketplace, installer executable, or
a second game-data loader.

## Installation and activation

1. Launch Platinum Engine once; its Documents/NVForever/MobileMods/Imports folder
   is created automatically. In iOS Files, unzip a mod archive. For RAR/7z, use a
   trusted extractor or convert it to ZIP first. Copy the extracted folder into
   Imports. A single wrapper or Data folder is accepted.
2. In the title screen choose Mods > Import > Refresh, then Import beside a folder.
3. Imported folders default to disabled. The Folders tab shows each imported folder
   and its enabled/total plugin count. Use Enable all or Disable all to change a
   whole folder atomically, or Open to enable and disable individual plugins.
4. The Load order tab shows the resolved order of enabled managed plugins (after
   base game and DLC). Earlier/Later moves individual plugins across folders.
   The selection persists in profile.json. Moves that violate master dependencies
   or master-file precedence are rejected without changing the profile.
5. Close and reopen the app. The title manager blocks beginning/loading a game
   while the selected profile differs from the running profile.
6. Disable dependent plugins before their masters. Removal is available only for
   disabled packages; bytes are cleaned at the next fresh launch. The original
   extracted source in Imports is not deleted.

The first release supports simple flat ESM/ESP + associated BSA packages only.
It ignores documentation and FOMOD metadata, but **does not run FOMOD choices**
or install arbitrary loose-file trees, Windows DLLs, NVSE native plugins, or
other executables. It cannot download mods from the internet or directly
unpack ZIP/RAR from the game. Use the native Files ZIP extraction operation.
No user mod data is bundled in source control or the IPA.

## Engine integration and safety

- Base and installed DLC masters remain the existing startup list.
- A separate MobileMods/Packages store prevents the generic legacy mods folder
  fallback from mounting disabled packages. Only the explicit active layers
  join the existing plugin resolver and archive VFS.
- Validate ESM/ESP and BSA tables at import; reject duplicate case-insensitive
  plugin/archive names, Game/Data replacement, unsupported file types,
  unassociated archives and unsafe names. Missing masters, cycles and limits
  are checked before committing changes. Import is single-worker and disabled
  by default. Atomic profile replacement occurs only after successful copies.
- Failed plugin opening triggers a base/legacy fallback and a title-screen
  restart-required message, never a silent partial managed profile. Disable
  all is a recovery option. If startup fails before the title screen or profile
  JSON is malformed, fully close the app and rename MobileMods/profile.json in
  Files to start with no managed mods, keeping original package data for recovery.
- iOS refuses to load saves with missing plugins instead of silently remapping
  away mod content. Keep independent backups when testing mods; loading with a
  changed load order may still be refused for other reasons by the engine.
- No per-frame scans, archive parsing, or imports in gameplay. The manager's UI
  system is conditional on the panel being open. The existing stock-data benchmark excludes managed packages. Ordinary
  iOS profiling can measure the active mod profile; disable all for stock
  comparisons. Mods can introduce
  extra records, scripts, actors, geometries and GPU work when enabled.

## Validation

Synthetic integration tests cover duplicate and stock-file protection, malformed
input, missing master rejection, dependency sorting, atomic folder toggles, cross-folder ordering, rejected invalid moves, profile
persistence and retirement. Optional local tests use NVF_TEST_MOBILE_MODS with
three folders (AWOP, Dead Money, Sink); no copyrighted content is checked in.
They parse the supplied plugins, validate associated BSA tables, resolve the
optional vendor patch only after AWOP's master, mount both archives through the
runtime VFS, read one real asset from each, and verify disabling AWOP removes its
archive from the mount plan. This is not a device gameplay compatibility claim.

