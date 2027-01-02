use crate::data::GameData;
use crate::game::{Game, GameConfig};
use fnv_esm::{LoadOrder, Schema};
use fnv_script::FunctionTable;
use fnv_sim::{FormId, FormStore, RefTable, SimConfig, World};

fn empty_game() -> (GameData, FormStore, RefTable) {
    let plugins: &[fnv_esm::Plugin] = &[];
    let lo = LoadOrder::new(plugins).unwrap();
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../schemas");
    let schema = Schema::load_dir(root.join("fnv")).unwrap();
    let path = root.join("script/functions.json");
    let catalog: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    let forms = FormStore::build(&lo, &schema);
    let refs = RefTable::build(&lo, &schema);
    let data = GameData::build(&lo, &schema, FunctionTable::load(&path).unwrap(), &catalog, &refs);
    (data, forms, refs)
}

#[test]
fn extra_index_tracks_sparse_flags_across_cold_build_and_live_mutations() {
    let (data, forms, refs) = empty_game();
    let mut g = Game::new(&data, World::new(&forms, &refs, SimConfig::default()), GameConfig::default());
    let a = FormId(0x0000_6001);
    let b = FormId(0x0000_6002);
    let c = FormId(0x0000_6003);

    // Pre-populate before lazy index initialization.
    g.extra.entry(a).or_default().teammate = true;
    g.extra.entry(a).or_default().marked_for_delete = true;
    g.extra.entry(b).or_default().burning = Some(5.0);

    assert_eq!(g.teammates_indexed(), vec![a]);
    assert_eq!(g.marked_for_delete_refs(), vec![a]);
    assert!(g.extra.index.initialized);
    assert!(g.extra.index.burning.contains(&b));

    // Live mutations after initialization stay synchronized.
    g.extra.entry(c).or_default().teammate = true;
    assert_eq!(g.teammates_indexed(), vec![a, c]);

    g.extra.entry(a).or_default().teammate = false;
    assert_eq!(g.teammates_indexed(), vec![c]);

    g.extra.entry(c).or_default().marked_for_delete = true;
    assert_eq!(g.marked_for_delete_refs(), vec![a, c]);

    g.extra.entry(b).or_default().burning = None;
    g.extra.refresh_index();
    assert!(g.extra.index.burning.is_empty());

    g.extra.get_mut(&c).unwrap().av_damage.insert(crate::actor_values::FATIGUE, 30.0);
    g.tick_knockouts(0.25);
    assert!(g.extra.get(&c).unwrap().av_damage[&crate::actor_values::FATIGUE] < 30.0);

    g.extra.remove(&c);
    assert!(g.teammates_indexed().is_empty());
    assert_eq!(g.marked_for_delete_refs(), vec![a]);
    assert!(g.extra.index.fatigue_damaged.is_empty());

    g.extra.values_mut().for_each(|e| e.marked_for_delete = false);
    assert!(g.marked_for_delete_refs().is_empty());

    // Knockouts & concussions stay fast when sparse sets are empty.
    assert!(g.tick_knockouts(0.016).is_empty());
    g.tick_concussions();
    assert!(g.destruction_tick(0.016).is_empty());
}

#[test]
fn newly_eligible_actors_choose_at_the_next_periodic_scan_in_form_id_order() {
    use crate::{data::ActorDef, package::PackageDef, trace::EventKind};

    let (mut data, mut forms, refs) = empty_game();
    let cell = FormId(0x8001);
    let package = FormId(0x8002);
    let base = FormId(0x8003);
    data.package_defs.insert(package, PackageDef::default());
    data.actors.insert(base, ActorDef { packages: vec![package], ..Default::default() });
    data.sigs.insert(base, *b"NPC_");
    forms.sigs.insert(base, *b"NPC_");
    let cfg = GameConfig { package_interval: Some(10.0), ..Default::default() };
    let mut g = Game::new(&data, World::new(&forms, &refs, SimConfig::default()), cfg);
    g.loaded_cells.insert(cell);
    g.time = 1.0;
    g.tick_packages();
    assert_eq!(g.package_scan_due, 11.0);

    let actors = std::array::from_fn::<_, 4, _>(|_| g.create_at(base, Some(cell), [0.0; 3], [0.0; 3]).unwrap());
    assert_eq!(g.world.created_after(None).map(|(id, _)| id).collect::<Vec<_>>(), actors);
    assert_eq!(g.world.created_after(Some(actors[1])).map(|(id, _)| id).collect::<Vec<_>>(), actors[2..]);
    assert_eq!(g.world.created_after(Some(actors[3])).count(), 0);
    let [_, enabled, resurrected, unpaused] = actors;
    g.world.set_enabled(enabled, false).unwrap();
    g.extra.entry(resurrected).or_default().dead = true;
    g.extra.entry(unpaused).or_default().ai_off = true;

    g.time = 5.0;
    crate::functions::refs::enable_ref(&mut g, enabled, false).unwrap();
    g.resurrect(resurrected, false);
    g.extra.entry(unpaused).or_default().ai_off = false;
    let chosen = |g: &Game| {
        g.events
            .iter()
            .filter_map(|e| match e.kind {
                EventKind::PackageChosen { actor, package: Some(p) } if p == package => Some(actor),
                _ => None,
            })
            .collect::<Vec<_>>()
    };
    g.tick_packages();
    assert!(chosen(&g).is_empty());
    assert_eq!(g.package_scan_due, 11.0);

    g.time = 11.0;
    g.tick_packages();
    assert_eq!(chosen(&g), actors);
}

#[test]
fn repeated_unsaid_requests_share_only_the_outstanding_completion() {
    let (data, forms, refs) = empty_game();
    let mut g = Game::new(&data, World::new(&forms, &refs, SimConfig::default()), GameConfig::default());
    let a = FormId(0x6001);
    let b = FormId(0x6002);
    let topic = FormId(0x7001);
    let other = FormId(0x7002);
    for _ in 0..100 { g.queue_unsaid(a, topic); }
    g.queue_unsaid(a, other);
    g.queue_unsaid(b, topic);
    g.queue_unsaid(a, topic);
    assert_eq!(g.say_to_unsaid, vec![(a, topic), (a, other), (b, topic)]);
    // The drain in update_speech removes all outstanding requests before invoking
    // handlers. A new request after the drain can complete in the next update.
    let _ = std::mem::take(&mut g.say_to_unsaid);
    g.queue_unsaid(a, topic);
    assert_eq!(g.say_to_unsaid, vec![(a, topic)]);
}
