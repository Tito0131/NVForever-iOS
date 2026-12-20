use super::*;

#[test]
fn non_actor_created_index_tracks_non_actors_and_ignores_dynamic_actors() {
    let mut forms = FormStore::default();
    let item_base = FormId(0x0001_0001);
    let npc_base = FormId(0x0001_0002);
    forms.sigs.insert(item_base, *b"MISC");
    forms.sigs.insert(npc_base, *b"NPC_");
    let placed = RefTable::default();
    let mut w = World::new(&forms, &placed, SimConfig::default());

    let epoch1 = w.created_epoch();
    let gen0 = w.non_actor_created_gen();
    assert_eq!(w.non_actor_created().count(), 0);

    // Placing an NPC dynamic ref must not enter non_actor_created or bump non_actor_created_gen.
    let npc_ref = w.place(npc_base, None, [0.0; 3], [0.0; 3], 1).unwrap();
    assert_eq!(w.non_actor_created_gen(), gen0);
    assert_eq!(w.non_actor_created().count(), 0);
    // Mutating the dynamic NPC via get() also leaves non_actor_created_gen unchanged.
    w.get(npc_ref).unwrap().pos[0] = 5.0;
    assert_eq!(w.non_actor_created_gen(), gen0);

    // Placing a non-actor dynamic ref enters non_actor_created and bumps non_actor_created_gen.
    let drop_ref = w.place(item_base, None, [1.0, 2.0, 3.0], [0.0; 3], 1).unwrap();
    let gen1 = w.non_actor_created_gen();
    assert!(gen1 > gen0);
    assert_eq!(w.non_actor_created().map(|(id, _)| id).collect::<Vec<_>>(), vec![drop_ref]);

    // Mutating the non-actor dynamic ref via get() bumps non_actor_created_gen.
    w.get(drop_ref).unwrap().pos[0] = 42.0;
    let gen2 = w.non_actor_created_gen();
    assert!(gen2 > gen1);

    // Snapshot & restore rebuilds non_actor_created (excluding actors) and assigns a fresh created_epoch.
    let snap = w.snapshot();
    let w2 = World::restore(&forms, &placed, &snap).unwrap();
    assert_ne!(w2.created_epoch(), epoch1);
    assert_eq!(w2.non_actor_created().map(|(id, _)| id).collect::<Vec<_>>(), vec![drop_ref]);
}


#[test]
fn created_actor_index_matches_ordered_scan_across_mutations_and_restore() {
    let mut forms = FormStore::default();
    let item = FormId(0x10001);
    let npc = FormId(0x10002);
    let creature = FormId(0x10003);
    let leveled_npc = FormId(0x10004);
    let leveled_creature = FormId(0x10005);
    for (id, sig) in [(item, *b"MISC"), (npc, *b"NPC_"), (creature, *b"CREA"),
        (leveled_npc, *b"LVLN"), (leveled_creature, *b"LVLC")] {
        forms.sigs.insert(id, sig);
    }
    let placed = RefTable::default();
    let mut world = World::new(&forms, &placed, SimConfig::default());
    let baseline = |world: &World<'_>| world.created()
        .filter(|(_, s)| !s.deleted() && matches!(forms.sig(s.base), Some(sig) if matches!(&sig, b"NPC_" | b"CREA" | b"LVLN" | b"LVLC")))
        .map(|(id, _)| id).collect::<Vec<_>>();
    let mut stamp = None;
    assert_eq!(world.created_actor_ids_since(&mut stamp), Some(vec![]));
    assert_eq!(world.created_actor_ids_since(&mut stamp), None);
    let mut drops = Vec::new();
    for _ in 0..512 {
        drops.push(world.place(item, None, [0.0; 3], [0.0; 3], 1).unwrap());
    }
    assert_eq!(world.created_actor_ids_since(&mut stamp), None);
    let a = world.place(npc, None, [0.0; 3], [0.0; 3], 1).unwrap();
    let b = world.place(creature, None, [0.0; 3], [0.0; 3], 1).unwrap();
    let c = world.place_as(FormId(0xff000fff), leveled_npc, None, [0.0; 3], [0.0; 3]).unwrap();
    assert_eq!(world.created_actor_ids_since(&mut stamp), Some(baseline(&world)));
    assert_eq!(world.created_actor_ids(), vec![a, b, c]);
    // Movement, ordinary item writes and enable/disable do not change membership.
    world.get(a).unwrap().pos[0] = 600.0;
    world.set_enabled(b, false).unwrap();
    world.get(drops[17]).unwrap().pos[2] = 100.0;
    assert_eq!(world.created_actor_ids_since(&mut stamp), None);
    assert_eq!(world.created_actor_ids(), baseline(&world));
    // A mutable RefState can change base identity outright, in either direction.
    world.get(drops[17]).unwrap().base = leveled_creature;
    world.get(a).unwrap().base = item;
    assert_eq!(world.created_actor_ids_since(&mut stamp), Some(baseline(&world)));
    assert_eq!(world.created_actor_ids(), vec![drops[17], b, c]);
    world.set_deleted(b, true).unwrap();
    assert_eq!(world.created_actor_ids_since(&mut stamp), Some(baseline(&world)));
    world.set_deleted(b, false).unwrap();
    assert_eq!(world.created_actor_ids_since(&mut stamp), Some(baseline(&world)));
    // Same membership in a new world still requires a fresh admission receipt.
    let snapshot = world.snapshot();
    let restored = World::restore(&forms, &placed, &snapshot).unwrap();
    assert_eq!(restored.created_actor_ids_since(&mut stamp), Some(baseline(&restored)));
    assert_eq!(restored.created_actor_ids_since(&mut stamp), None);
}

#[test]
fn created_actor_index_bounds_dirty_history_and_reconciles_duplicate_touches() {
    let mut forms = FormStore::default();
    let npc = FormId(0x10001);
    let item = FormId(0x10002);
    forms.sigs.insert(npc, *b"NPC_");
    forms.sigs.insert(item, *b"MISC");
    let placed = RefTable::default();
    let mut world = World::new(&forms, &placed, SimConfig::default());
    let actor = world.place(npc, None, [0.0; 3], [0.0; 3], 1).unwrap();
    let mut stamp = None;
    assert_eq!(world.created_actor_ids_since(&mut stamp), Some(vec![actor]));
    for i in 0..100 {
        world.get(actor).unwrap().pos[0] = i as f32;
    }
    {
        let mut index = world.created_actor_index.as_ref().unwrap().lock().unwrap();
        assert_eq!(index.sync(&world), [0, 0, 1]);
    }
    assert_eq!(world.created_actor_ids_since(&mut stamp), None);
    for i in 0..5000 {
        world.get(actor).unwrap().pos[0] = i as f32;
    }
    {
        let index = world.created_actor_index.as_ref().unwrap().lock().unwrap();
        assert!(index.dirty.len() <= 4096);
        assert_eq!(index.forms_identity, None);
    }
    // The rebuild after a long interval cannot invalidate an unchanged receipt.
    assert_eq!(world.created_actor_ids_since(&mut stamp), None);
    world.get(actor).unwrap().base = item;
    assert_eq!(world.created_actor_ids_since(&mut stamp), Some(vec![]));
    assert_eq!(world.created_actor_ids_since(&mut stamp), None);
}
