# Mojave 0.0.22 — shared engine integration candidate

The iOS entry now invokes the same NVForever game runner as desktop/Android. The former iOS world viewer remains on main (0.0.21) and is not the active entry on this branch. No game assets are included. The IPA workflow builds the full nvforever library and mojave-ios bin, not the standalone smoke crate.

Reused paths: world streaming, terrain/LOD, original NIF material/rig animation, actor navigation and residents, nvf-play PlayPlugin (physics/controller, activation, inventory, Pip-Boy, combat, dialogue, script/quest runtime, loading and saves). These are registered by upstream run_with_args; actual iOS compatibility and runtime correctness require build and device testing.

Platform adapters: bundled schemas, Documents/Game/Data, Documents/NVForever, Metal, landscape, common touch plugin, low-cost vanilla settings, disabled reports. Desktop process handoff is deferred to a manual cold relaunch; a requested save path is persisted to the sandbox. No post-intro save is fabricated: initial launch uses the authentic main menu/New Game. Native iOS safe area, audio, memory limits, renderer feature support and automatic resume still need device verification. No claim of complete upstream engine or successful iOS build is made.
