# Zeta unique skins and weapon-card damage

The supplied Fallout 3 reskin ESP cannot be loaded unchanged: it has eight masters,
including Fallout3.esm, the unrelated DLCs, Unofficial Fallout 3 Patch.esm and Iron
Sights Plus. `tools/zeta/port_unique_reskin.py` creates a separate FalloutNV.esm +
Zeta.esm plugin from user-provided records/assets. No game files are stored in Git.

The port changes only appearance on the six Zeta unique weapons. It preserves all
other subrecords byte for byte. Dedicated mesh/texture paths and six new first-person
STATs avoid changing ordinary weapons through shared WNAM models. NIF geometry,
controllers and every non-texture block remain unchanged. Zeta's own animated
Paulson/Captain meshes avoid dependencies on the original mod's custom sights;
MPLX uses the supplied geometry with its sight textures mapped to supplied MPLX maps.
Firelance is not imported because no counterpart was verified in this conversion.

Validation completed on the generated private ZIP: six WEAPs, six STATs, twelve
NIFs, all private model/texture references resolve, two masters only, ZIP CRC check
passed. Weapon source records agree between the uploaded Zeta.esm and the latest
lab-vent checkpoint. No quest/script changes or perk changes are included.
Device rendering/animation has not been verified.

## Damage finding

The current Pip-Boy DAM/DPS cards used only weapon base damage, condition and mods.
They did not read actor skill or Calculate Weapon Damage perks. The proposed source
change uses the combat attacker/entry-point/hit path, summing noncritical damage
before target effects. Selected/equipped comparisons use the same path. Without a
script runtime the record-only fallback is retained. This does not change actual
hit damage and does not claim to repair the separately reported combat failure.

The inspected Disintegrator and Destabilizer DNAMs already specify Energy Weapons
(34); Xenotech's weapon-tab OR conditions already include both forms, and its entry
is Multiply Value 1.2 on Calculate Weapon Damage. Existing live-hit code reads the
actor skill and those perk entries. A current failing save and loaded mod list are
needed to distinguish load-order/save-state issues from a remaining runtime fault.
No speculative stat multiplier or duplicate perk bonus has been added.

Validation: three existing portable Python compatibility tests passed; git diff
--check passed. Added a Rust regression for skill 0/100 and a weapon-conditioned
1.2 perk, including an unaffected neighbor. Rust tests and compilation are NOT RUN:
cargo/rustc are unavailable on this workspace's PATH. No IPA was built.

Required before merge: cargo test --locked --manifest-path engine/Cargo.toml -p
nvf-play --lib player_preview_tracks_energy_skill_and_weapon_conditioned_perks;
then the existing Pip-Boy item regressions and an iOS compilation check.
