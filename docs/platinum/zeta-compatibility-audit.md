# Zeta compatibility audit (Build 458 follow-up)

Scope: the supplied converted Zeta ESM and original user-provided Zeta archive; engine compatibility only, retaining the four post-458 development commits (weapon animations, merchant stock, mod manager, Metal/compass). No game data is checked into this repository.

## Static inventory

- 286 SCPT records, all with SCDA; 683 source blocks across scripts, quest results, dialogue results, and package fragments.
- 137 recognized runtime-function names in source, all registered as implementations; Return is an interpreter statement. This source-name scan is not an execution or opcode-semantic proof.
- 2,627 CTDA records, 45 distinct condition function indices; 44 map to registered implementations and index 451 has a dedicated IsLastIdlePlayed handler.
- 237 AI packages across 11 package types recognized by the existing package decoder.
- All 430 PlayGroup statement bytecode patterns matched the source group inventory: Forward 162, Backward 98, SpecialIdle 74, Left 39, Right 27, and six legacy ReloadA-F codes (142–147; counts 7/5/5/5/4/4). No additional PlayGroup code was found in these matching statements.

## Engine changes on this branch

- Zeta's activator-only legacy reload aliases map to native sequence names; IsAnimPlaying recognizes mixed legacy/native codes without changing actor semantics or saved raw codes.
- Explicit scripted object-group requests take precedence over incidental default Open/Close guesses; rejected requests leave the actual active clip visible to the runtime.
- NPCs traverse an already open unlocked physical door without re-triggering its toggle script, and stale refusal gates no longer exclude a subsequently open passage.
- Furniture clips with an explicitly bound Weapon track own the attachment pose; ordinary seats lacking that track retain the normal weapon overlay. The actual supplied claw KF keys Weapon; the claw is a large equipped WEAP model moved by that animation, not a static scene object. Keep the original skeleton parent (or the clip's PRN key) rather than forcing the regular holster attachment over the authored motion.
- Actual loaded Zeta ESM serialized SHA-256, size and index logged at startup to identify stale/duplicate mod revisions during future troubleshooting.

## Validation and release gates

- Core host cargo check passed on a matching local gameplay source snapshot with the first set of fixes and reload-query alias update. Final stale-door path change is small but requires exact-branch CI. Rust syntax and JSON parsing checked locally.
- Local regression tests could not run offline: the cached dependency set lacks proptest 1.11.0. Dedicated compatibility CI checks only the core regressions and engine compile/presentation regressions; it does not package an IPA.
- Do not describe this static audit as device validation. The exact branch needs passing compilation/regression checks and the real DLC needs clean-start and existing-save testing: hold-cell gate, release switch single activation and physical movement, log spin, claw animation orientation and audio, all generator stage progress (including death-ray core), linked activator state, streaming, and save/reload.
- One-time activation policy is content-specific: the supplied modified holding-cell script explicitly resets its State to 0. If a release button must be irrevocably one-shot, implement that policy in the companion plugin after confirming the loaded revision. Do not globally change how activation toggles work.
- A static audit cannot guarantee no later engine issue; neither non-Zeta assets, all possible player paths, nor every save-state transition were executed. No IPA has been launched from this audit.
