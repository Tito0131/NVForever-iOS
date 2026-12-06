# Project Mojave 0.0.28 — validation checkpoint

Base: successful 0.0.27 integration commit 4326e37cd4ff9b546730221c354aa397d7250fb9.
Branch: mojave-0.0.28-dev. Owner approved the 0.0.28 checklist and explicitly requested compilation. Keep 0.0.27 integration unchanged. This is a validation build, not a verified release.

## Staged source changes

- Approved ADS+Fire, Fire, Sneak, Jump, Light and 12 contextual action glyphs; cached vector Back arrow.
- Contextual Action button with verified target identity, lock/terminal state, HUD/crime color, release guards; original hover text restored to display-only.
- Earlier compass, XP, VATS confirmation pulse, continuous aim drag, flat mobile Pip-Boy, HUD-colored feedback, and native keyboard name entry.
- Real-time momentum engine plus Pip-Boy, dialogue, terminal, settings/dropdowns, ordinary container/barter integrations; tests added but not run.
- Solo active-game and title-screen Continue/Load restoration through the same validated game snapshot decoder and loading cover; explicit saved interior worldspace, transient player and combat reset, save-writer and autosave protections. Existing automatic death-recovery uses LoadRequest. Existing return-to-title relaunch fallback remains.
- Activation hot-path: omit long-range script-only ray for touch-only picks; squared range and conservative world-space AABB rejection before inverse transforms; reusable visual sync scratch tables.
- 0.0.27 diagnostics show a 5-second sample at 26.78 FPS with activation 4.18 ms/frame (overlapping schedule wall segment), script 2.69 ms/frame and UI 2.59 ms/frame; allocation sample 1.36 million calls/~596 MB requested in roughly a second. These are reasons for targeted optimization, not proof of a speedup.
- Runtime and IPA metadata bumped to 0.0.28 (bundle build 29), preserving package ID and existing native ARM64/Metal workflow.

## Outstanding validation and remaining scope

- Compile and fix actual compiler errors before installing. Validate all controls, keyboard, safe areas, scroll ownership, save/load (including older saves, cross-world interiors, title, corrupt save refusal, death, repeated loads) on iPhone. Verify actor/navigation/render state, combat, death camera, script events and save hooks after restoration. No device testing yet.
- Return-to-title/new-game session replacement still requires relaunch. Other scrollable surfaces (crafting, descriptions, message boxes, quest/other menus, save/load lists) need complete integration and testing; do not claim universal scrolling.
- Broader CPU/GPU, renderer, streaming, animation and allocator profiling/optimization remains open. No measured FPS improvement or 60 FPS guarantee. Preserve visual quality, game logic and thermals.
- Use the development branch workflow for validation. Existing integration branch remains rollback. Cache restore is best effort because Actions cache scope may differ by branch.
