//! Source calls through the real barter request/open systems, with authored data.
use super::*;
use fnv_esm::{raw::{write_subrecords, Subrecord}, Plugin};

fn sub(sig: &[u8; 4], data: Vec<u8>) -> Subrecord { Subrecord { sig: *sig, data, extended: false } }
fn z(text: &str) -> Vec<u8> { [text.as_bytes(), &[0]].concat() }
fn record(sig: &[u8; 4], id: u32, subs: &[Subrecord]) -> Vec<u8> {
    let body = write_subrecords(subs);
    [&sig[..], &(body.len() as u32).to_le_bytes(), &[0; 4], &id.to_le_bytes(), &[0; 4], &15u16.to_le_bytes(), &[0; 2], &body].concat()
}
fn group(label: [u8; 4], kind: i32, body: &[u8]) -> Vec<u8> {
    [&b"GRUP"[..], &((24 + body.len()) as u32).to_le_bytes(), &label, &kind.to_le_bytes(), &[0; 8], body].concat()
}
fn top(sig: &[u8; 4], body: &[u8]) -> Vec<u8> { group(*sig, 0, body) }

fn fixture() -> Vec<u8> { fixture_with_staging(false) }

fn fixture_with_staging(remote_stock: bool) -> Vec<u8> { merchant_fixture(remote_stock, false) }

fn merchant_fixture(remote_stock: bool, gra: bool) -> Vec<u8> {
    let cnto = |item: u32, count: i32| sub(b"CNTO", [item.to_le_bytes(), count.to_le_bytes()].concat());
    let inventory = |item: u32| cnto(item, 1);
    let actor = |sig, id| record(sig, id, &[inventory(0x901)]);
    let list = |sig, id, actor: u32| record(sig, id, &[
        sub(b"LVLD", vec![0]), sub(b"LVLF", vec![0]),
        sub(b"LVLO", [1u16.to_le_bytes().to_vec(), vec![0; 2], actor.to_le_bytes().to_vec(), 1u16.to_le_bytes().to_vec(), vec![0; 2]].concat()),
    ]);
    let placed = |sig, id: u32, base: u32| record(sig, id, &[
        sub(b"EDID", if gra && id == 0x301 { z("VendortronREF") } else { z(&format!("Ref{id:X}")) }), sub(b"NAME", base.to_le_bytes().to_vec()),
        sub(b"DATA", vec![0; 24]), sub(b"XMRC", 0x310u32.to_le_bytes().to_vec()),
    ]);
    let mut refs = [placed(b"ACHR", 0x301, 0x801), placed(b"ACHR", 0x302, 0x811),
        placed(b"ACRE", 0x303, 0x802), placed(b"ACRE", 0x304, 0x812),
        placed(b"REFR", 0x310, 0x820)].concat();
    let mut supplemental = placed(b"REFR", 0x311, 0x821);
    if gra {
        // A regular faction-owned box and a second staged but unmoved chest.
        refs.extend_from_slice(&placed(b"REFR", 0x312, 0x821));
        supplemental.extend_from_slice(&placed(b"REFR", 0x313, 0x821));
    }
    if !remote_stock { refs.extend_from_slice(&supplemental); }
    let mut cell = [record(b"CELL", 0x200, &[sub(b"DATA", vec![1])]), group(0x200u32.to_le_bytes(), 6, &group(0x200u32.to_le_bytes(), 8, &refs))].concat();
    if remote_stock {
        let mut subs = vec![sub(b"DATA", vec![1])];
        if gra { subs.insert(0, sub(b"EDID", z("NVDLC05VendorChestsCell"))); }
        cell.extend_from_slice(&record(b"CELL", 0x201, &subs));
        cell.extend_from_slice(&group(0x201u32.to_le_bytes(), 6, &group(0x201u32.to_le_bytes(), 8, &supplemental)));
    }
    if gra {
        cell.extend_from_slice(&record(b"CELL", 0x202, &[sub(b"DATA", vec![1])]));
    }
    let item = |id: u32| record(b"MISC", id, &[sub(b"EDID", z(&format!("Item{id:X}"))), sub(b"FULL", z(&format!("Item {id:X}"))), sub(b"DATA", [5i32.to_le_bytes(), 1f32.to_le_bytes()].concat())]);
    let mut stock_entries = vec![inventory(0x903)];
    if gra {
        stock_entries.extend([cnto(0x904, 1), cnto(0x905, 12)]);
    }
    let mut bytes = [record(b"TES4", 0, &[sub(b"HEDR", [1.34f32.to_le_bytes(), 0i32.to_le_bytes(), 0x800u32.to_le_bytes()].concat())]),
        top(b"NPC_", &[actor(b"NPC_", FormId::PLAYER_BASE.0), actor(b"NPC_", 0x801)].concat()),
        top(b"CREA", &actor(b"CREA", 0x802)), top(b"LVLN", &list(b"LVLN", 0x811, 0x801)), top(b"LVLC", &list(b"LVLC", 0x812, 0x802)),
        top(b"CONT", &[record(b"CONT", 0x820, &[inventory(0x902)]), record(b"CONT", 0x821, &stock_entries)].concat()),
        top(b"MISC", &[item(0x901), item(0x902), item(0x903)].concat()),
        top(b"CELL", &group(0i32.to_le_bytes(), 2, &group(0i32.to_le_bytes(), 3, &cell))),
    ].concat();
    if gra {
        let weap_data = [10i32.to_le_bytes().to_vec(), 100i32.to_le_bytes().to_vec(), 3f32.to_le_bytes().to_vec(), 10i16.to_le_bytes().to_vec(), vec![12]].concat();
        let ammo_data = [1f32.to_le_bytes().to_vec(), vec![0; 4], 2i32.to_le_bytes().to_vec(), vec![10]].concat();
        let ammo_dat2 = [1u32.to_le_bytes(), 0u32.to_le_bytes(), 0.1f32.to_le_bytes()].concat();
        bytes.extend_from_slice(&top(b"FACT", &record(b"FACT", 0x830, &[sub(b"EDID", z("NVDLC05VendortronFaction"))])));
        bytes.extend_from_slice(&top(b"WEAP", &record(b"WEAP", 0x904, &[sub(b"EDID", z("TestDlcWeapon")), sub(b"FULL", z("DLC weapon")), sub(b"DATA", weap_data)])));
        bytes.extend_from_slice(&top(b"AMMO", &record(b"AMMO", 0x905, &[sub(b"EDID", z("TestDlcAmmo")), sub(b"FULL", z("DLC ammo")), sub(b"DATA", ammo_data), sub(b"DAT2", ammo_dat2)])));
    }
    bytes
}

fn source(app: &mut App, text: &str) {
    app.world_mut().resource_scope(|world, mut script: Mut<crate::script::ScriptState>| {
        let mut sim = world.resource_mut::<SimState>();
        crate::script::with_world(script.rt.as_mut().unwrap(), &mut sim, |rt| {
            rt.game.run_query(&format!("Begin Function {{}}\n{text}\nEnd\n"), Default::default()).unwrap();
        });
    });
}

fn open_and_assert(app: &mut App, merchant: u32, stock: u32, item: u32) {
    app.world_mut().resource_mut::<ActiveMenu>().0 = None;
    source(app, &format!("Ref{merchant:X}.ShowBarterMenu 0\n"));
    app.update();
    let active = app.world().resource::<ActiveMenu>();
    let menu = active.0.as_ref().expect("the production request opens barter");
    assert_eq!(menu.mode, Mode::Barter(FormId(merchant)));
    let trade = menu.trade.as_ref().unwrap();
    assert_eq!(trade.stock, FormId(stock));
    // These merchants have no services: the actual stock still reaches the model,
    // whose existing service filter withholds its item rather than offering it.
    assert_eq!(trade.withheld.iter().map(|(id, _)| id.0).collect::<Vec<_>>(), vec![item]);
}

#[test]
fn source_merchant_clear_and_setter_reach_actual_barter_stock_before_and_after_restore() {
    let bytes = fixture();
    let plugins = [Plugin::parse(&bytes, "MerchantSource.esm".into()).unwrap()];
    let mut script = crate::script::ScriptState::over_plugins(&plugins);
    let rt = script.rt.as_mut().unwrap();
    let forms = rt.game.world.forms;
    let refs = rt.game.world.placed;
    let sim = SimState { forms, refs, world: std::mem::replace(&mut rt.game.world, fnv_sim::World::new(forms, refs, Default::default())) };
    let mut app = App::new();
    app.insert_resource(script).insert_resource(sim)
        .insert_resource(State::new(PlayState::Playing)).init_resource::<NextState<PlayState>>()
        .init_resource::<ActiveMenu>().init_resource::<FreshMenu>()
        .add_message::<OpenContainer>().add_message::<crate::pickpocket::OpenPickpocket>()
        .add_message::<OpenInventory>().add_message::<OpenBarter>()
        .add_systems(Update, (scripts_open_barter, open_menus).chain());

    for merchant in [0x301, 0x302, 0x303, 0x304] {
        open_and_assert(&mut app, merchant, 0x310, 0x902);
        source(&mut app, &format!("RemoveMerchantContainer Ref{merchant:X}\n"));
        open_and_assert(&mut app, merchant, merchant, 0x901);
    }
    source(&mut app, "RemoveMerchantContainer 0\nRemoveMerchantContainer Ref310\n");
    open_and_assert(&mut app, 0x302, 0x302, 0x901);

    app.world_mut().resource_scope(|world, mut script: Mut<crate::script::ScriptState>| {
        let mut sim = world.resource_mut::<SimState>();
        crate::script::with_world(script.rt.as_mut().unwrap(), &mut sim, |rt| {
            let snapshot = rt.game.snapshot();
            let restored_world = fnv_sim::World::restore(forms, refs, &snapshot.sim).unwrap();
            rt.game = fnv_game::Game::restore(rt.game.data, restored_world, rt.game.cfg, &snapshot).unwrap();
        });
    });
    for merchant in [0x301, 0x302, 0x303, 0x304] {
        open_and_assert(&mut app, merchant, merchant, 0x901);
        source(&mut app, &format!("Ref{merchant:X}.SetMerchantContainer Ref311\n"));
        open_and_assert(&mut app, merchant, 0x311, 0x903);
    }
}

#[test]
fn show_barter_menu_hides_keys_for_misc_vendor_and_jip_item_list() {
    const VENDOR_BASE: u32 = 0x805;
    const VENDOR_REF: u32 = 0x305;
    const STOCK_BASE: u32 = 0x825;
    const STOCK_REF: u32 = 0x315;
    const PLAYER_MISC: u32 = 0x910;
    const VENDOR_MISC: u32 = 0x911;
    const SHOP_KEY: u32 = 0x912;

    let inventory = |item: u32| sub(b"CNTO", [item.to_le_bytes(), 1i32.to_le_bytes()].concat());
    let aidt_misc = sub(b"AIDT", [&[0u8; 8][..], &fnv_game::services::MISC.to_le_bytes(), &[0u8; 8]].concat());
    let misc_item = |id: u32, name: &str| {
        record(b"MISC", id, &[sub(b"EDID", z(name)), sub(b"FULL", z(name)), sub(b"DATA", [10i32.to_le_bytes(), 1f32.to_le_bytes()].concat())])
    };
    let key_item = record(
        b"KEYM",
        SHOP_KEY,
        &[sub(b"EDID", z("ShopKey")), sub(b"FULL", z("Shop Key")), sub(b"DATA", [25i32.to_le_bytes(), 0f32.to_le_bytes()].concat())],
    );
    let refs = [
        record(
            b"ACHR",
            VENDOR_REF,
            &[
                sub(b"EDID", z("MiscVendorRef")),
                sub(b"NAME", VENDOR_BASE.to_le_bytes().to_vec()),
                sub(b"DATA", vec![0; 24]),
                sub(b"XMRC", STOCK_REF.to_le_bytes().to_vec()),
            ],
        ),
        record(b"REFR", STOCK_REF, &[sub(b"EDID", z("MiscStockRef")), sub(b"NAME", STOCK_BASE.to_le_bytes().to_vec()), sub(b"DATA", vec![0; 24])]),
    ]
    .concat();
    let cell = [record(b"CELL", 0x200, &[sub(b"DATA", vec![1])]), group(0x200u32.to_le_bytes(), 6, &group(0x200u32.to_le_bytes(), 8, &refs))].concat();
    let bytes = [
        record(b"TES4", 0, &[sub(b"HEDR", [1.34f32.to_le_bytes(), 0i32.to_le_bytes(), 0x800u32.to_le_bytes()].concat())]),
        top(
            b"NPC_",
            &[
                record(b"NPC_", FormId::PLAYER_BASE.0, &[inventory(PLAYER_MISC), inventory(SHOP_KEY)]),
                record(b"NPC_", VENDOR_BASE, &[aidt_misc, inventory(SHOP_KEY)]),
            ]
            .concat(),
        ),
        top(b"CONT", &record(b"CONT", STOCK_BASE, &[inventory(VENDOR_MISC), inventory(SHOP_KEY)])),
        top(b"MISC", &[misc_item(PLAYER_MISC, "PlayerJunk"), misc_item(VENDOR_MISC, "VendorJunk")].concat()),
        top(b"KEYM", &key_item),
        top(b"CELL", &group(0i32.to_le_bytes(), 2, &group(0i32.to_le_bytes(), 3, &cell))),
    ]
    .concat();

    let plugins = [Plugin::parse(&bytes, "BarterKeys.esm".into()).unwrap()];
    let mut script = crate::script::ScriptState::over_plugins(&plugins);
    let rt = script.rt.as_mut().unwrap();
    let forms = rt.game.world.forms;
    let refs = rt.game.world.placed;
    let sim = SimState { forms, refs, world: std::mem::replace(&mut rt.game.world, fnv_sim::World::new(forms, refs, Default::default())) };
    let mut app = App::new();
    app.insert_resource(script)
        .insert_resource(sim)
        .insert_resource(State::new(PlayState::Playing))
        .init_resource::<NextState<PlayState>>()
        .init_resource::<ActiveMenu>()
        .init_resource::<FreshMenu>()
        .add_message::<OpenContainer>()
        .add_message::<crate::pickpocket::OpenPickpocket>()
        .add_message::<OpenInventory>()
        .add_message::<OpenBarter>()
        .add_systems(Update, (scripts_open_barter, open_menus, publish_jip_menus).chain());

    source(&mut app, "MiscVendorRef.ShowBarterMenu 0\n");
    app.update();

    {
        let active = app.world().resource::<ActiveMenu>();
        let m = active.0.as_ref().expect("barter menu opened");
        assert_eq!(m.list(Side::Player).rows.iter().map(|r| r.item.0).collect::<Vec<_>>(), vec![PLAYER_MISC]);
        assert_eq!(m.list(Side::Container).rows.iter().map(|r| r.item.0).collect::<Vec<_>>(), vec![VENDOR_MISC]);
        assert!(m.trade.as_ref().unwrap().withheld.is_empty(), "keys are excluded directly, not logged as withheld services");
    }

    // Switch both columns to Misc category and verify JIP's BarterMenu item lists also exclude the key.
    app.world_mut().resource_scope(|world, mut active: Mut<ActiveMenu>| {
        let mut sim = world.resource_mut::<SimState>();
        let m = active.0.as_mut().unwrap();
        m.apply(&mut sim.world, Command::SetCategory(Side::Player, model::Category::Misc));
        m.apply(&mut sim.world, Command::SetCategory(Side::Container, model::Category::Misc));
    });
    app.update();

    let active = app.world().resource::<ActiveMenu>();
    let m = active.0.as_ref().unwrap();
    assert_eq!(m.list(Side::Player).rows.iter().map(|r| r.item.0).collect::<Vec<_>>(), vec![PLAYER_MISC]);
    assert_eq!(m.list(Side::Container).rows.iter().map(|r| r.item.0).collect::<Vec<_>>(), vec![VENDOR_MISC]);
    let view = app.world().resource::<crate::script::ScriptState>().rt.as_ref().unwrap().game.other.jip12.item_menus.get(&crate::script::MENU_BARTER).expect("barter item menu view published");
    assert_eq!(view.lists[0].rows.iter().map(|(_, id, _)| id.0).collect::<Vec<_>>(), vec![PLAYER_MISC]);
    assert_eq!(view.lists[1].rows.iter().map(|(_, id, _)| id.0).collect::<Vec<_>>(), vec![VENDOR_MISC]);
}

/// The live Pip-Boy (the glance) is up: a container or a barter request puts it down and opens
/// instead of being ignored as "a menu is already open" (#5198).
#[test]
fn a_container_or_barter_request_puts_the_live_pipboy_down_and_opens() {
    let bytes = fixture();
    let plugins = [Plugin::parse(&bytes, "MerchantSource.esm".into()).unwrap()];
    let mut script = crate::script::ScriptState::over_plugins(&plugins);
    let rt = script.rt.as_mut().unwrap();
    let forms = rt.game.world.forms;
    let refs = rt.game.world.placed;
    let sim = SimState { forms, refs, world: std::mem::replace(&mut rt.game.world, fnv_sim::World::new(forms, refs, Default::default())) };
    let mut app = App::new();
    app.insert_resource(script).insert_resource(sim)
        .insert_resource(State::new(PlayState::Playing)).init_resource::<NextState<PlayState>>()
        .init_resource::<ActiveMenu>().init_resource::<FreshMenu>().init_resource::<LiveMenu>()
        .add_message::<OpenContainer>().add_message::<crate::pickpocket::OpenPickpocket>()
        .add_message::<OpenInventory>().add_message::<OpenBarter>()
        .add_systems(Update, (scripts_open_barter, open_menus).chain());
    let raise_glance = |app: &mut App| {
        let model = app.world_mut().resource_scope(|world, mut sim: Mut<SimState>| {
            let _ = world;
            MenuModel::open_inventory(&mut sim.world).unwrap()
        });
        app.world_mut().resource_mut::<ActiveMenu>().0 = Some(model);
        app.world_mut().resource_mut::<LiveMenu>().0 = true;
    };

    raise_glance(&mut app);
    app.world_mut().write_message(OpenContainer { container: 0x310 });
    app.update();
    let menu = app.world().resource::<ActiveMenu>().0.as_ref().expect("the container opens over the glance");
    assert_eq!(menu.mode, Mode::Container(FormId(0x310)));
    assert!(!app.world().resource::<LiveMenu>().0, "the container is not the live menu");

    app.world_mut().resource_mut::<ActiveMenu>().0 = None;
    raise_glance(&mut app);
    source(&mut app, "Ref301.ShowBarterMenu 0\n");
    app.update();
    let menu = app.world().resource::<ActiveMenu>().0.as_ref().expect("the barter opens over the glance");
    assert_eq!(menu.mode, Mode::Barter(FormId(0x301)));
    assert!(!app.world().resource::<LiveMenu>().0, "the barter is not the live menu");
}

#[test]
fn supplemental_stock_merges_matching_units_and_debits_real_sources_across_restore() {
    let bytes = fixture_with_staging(true);
    let plugins = [Plugin::parse(&bytes, "SupplementalStock.esm".into()).unwrap()];
    let mut script = crate::script::ScriptState::over_plugins(&plugins);
    let rt = script.rt.as_mut().unwrap();
    let merchant = FormId(0x301);
    let primary = FormId(0x310);
    let supplemental = FormId(0x311);
    assert_eq!(rt.game.world.placed.get(supplemental).unwrap().cell, Some(FormId(0x201)));
    assert!(model::owned_stock(&rt.game.world, merchant, primary).is_empty());
    // Same script operations used by the DLC to relocate and assign a chest.
    rt.game.run_query("Begin Function {}\nRef311.MoveTo Ref301\nRef311.SetOwnership Ref301\nEnd\n", Default::default()).unwrap();
    let world = &mut rt.game.world;
    assert_eq!(world.peek(supplemental).unwrap().cell, Some(FormId(0x200)));
    assert_eq!(world.peek(supplemental).unwrap().extra.owner, Some(merchant));
    let money = FormId(0x901);
    let shared = FormId(0x902);
    let unique = FormId(0x903);
    let player = FormId::PLAYER_REF;
    world.add_item(supplemental, shared, 2).unwrap();
    world.add_item(player, money, 100).unwrap();
    assert_eq!(model::owned_stock(world, merchant, primary), vec![supplemental]);
    assert!(model::owned_stock(world, merchant, supplemental).is_empty(), "never count primary twice");
    assert!(model::owned_stock(world, FormId(0x303), primary).is_empty(), "not another actor's stock");

    let mut menu = MenuModel::open_barter(world, merchant, primary, money, 50.0, 0).unwrap();
    let rows = &menu.list(Side::Container).rows;
    assert_eq!(rows.iter().filter(|r| r.item == shared).count(), 1);
    assert_eq!(rows.iter().find(|r| r.item == shared).unwrap().count, 3);
    assert_eq!(rows.iter().find(|r| r.item == unique).unwrap().count, 1);
    let index = rows.iter().position(|r| r.item == shared).unwrap();
    menu.apply(world, Command::Hover(Side::Container, index));
    menu.apply(world, Command::Stack);
    assert!(menu.apply(world, Command::Accept).changed);
    assert_eq!(world.item_count(primary, shared).unwrap(), 0);
    assert_eq!(world.item_count(supplemental, shared).unwrap(), 0);
    assert_eq!(world.item_count(player, shared).unwrap(), 3);

    let index = menu.list(Side::Container).rows.iter().position(|r| r.item == unique).unwrap();
    menu.apply(world, Command::Hover(Side::Container, index));
    menu.apply(world, Command::Stack);
    assert!(menu.apply(world, Command::Accept).changed);
    assert_eq!(world.item_count(supplemental, unique).unwrap(), 0);
    assert_eq!(world.item_count(player, unique).unwrap(), 1);

    let snapshot = world.snapshot();
    let mut restored = fnv_sim::World::restore(world.forms, world.placed, &snapshot).unwrap();
    assert_eq!(model::owned_stock(&restored, merchant, primary), vec![supplemental]);
    let reopened = MenuModel::open_barter(&mut restored, merchant, primary, money, 50.0, 0).unwrap();
    assert!(!reopened.list(Side::Container).rows.iter().any(|r| r.item == shared || r.item == unique));
    assert_eq!(restored.item_count(player, unique).unwrap(), 1);
}

#[test]
fn gra_vendortron_faction_stock_is_sold_from_the_relocated_dlc_chest() {
    let bytes = merchant_fixture(true, true);
    let plugins = [Plugin::parse(&bytes, "VendortronStock.esm".into()).unwrap()];
    let mut script = crate::script::ScriptState::over_plugins(&plugins);
    let rt = script.rt.as_mut().unwrap();
    let (vendor, primary, stock) = (FormId(0x301), FormId(0x310), FormId(0x311));
    let (ordinary, unmoved) = (FormId(0x312), FormId(0x313));
    let faction = FormId(0x830);
    assert_eq!(rt.game.world.forms.gra_vendortron_faction, Some(faction));
    assert_eq!(rt.game.world.placed.by_edid("VendortronREF"), Some(vendor));
    assert_eq!(rt.game.world.placed.cell_by_edid("NVDLC05VendorChestsCell"), Some(FormId(0x201)));
    assert!(model::owned_stock(&rt.game.world, vendor, primary).is_empty());
    // Authored DLC setup uses faction ownership rather than assigning the actor.
    rt.game.run_query("Begin Function {}\nRef311.MoveTo VendortronREF\nRef311.SetOwnership NVDLC05VendortronFaction\nRef312.SetOwnership NVDLC05VendortronFaction\nRef313.SetOwnership NVDLC05VendortronFaction\nEnd\n", Default::default()).unwrap();
    let world = &mut rt.game.world;
    assert_eq!(world.peek(stock).unwrap().extra.owner, Some(faction));
    assert_eq!(model::owned_stock(world, vendor, primary), vec![stock]);
    assert!(model::owned_stock(world, FormId(0x302), primary).is_empty(), "the faction cannot expose stock to another merchant");
    // The destination can be a separate stock/marker cell. Ownership and the
    // actual relocation must continue to identify the stock across save/load.
    world.get(stock).unwrap().cell = Some(FormId(0x202));
    assert_eq!(model::owned_stock(world, vendor, primary), vec![stock]);
    world.set_enabled(stock, false).unwrap();
    assert!(model::owned_stock(world, vendor, primary).is_empty(), "disabled stock is never offered");
    world.set_enabled(stock, true).unwrap();

    let (money, weapon, ammo) = (FormId(0x901), FormId(0x904), FormId(0x905));
    let player = FormId::PLAYER_REF;
    world.add_item(player, money, 1000).unwrap();
    let snapshot = world.snapshot();
    let mut world = fnv_sim::World::restore(world.forms, world.placed, &snapshot).unwrap();
    let mut menu = MenuModel::open_barter(&mut world, vendor, primary, money, 50.0, 0).unwrap();
    assert_eq!(menu.list(Side::Container).rows.iter().find(|r| r.item == weapon).unwrap().count, 1);
    assert_eq!(menu.list(Side::Container).rows.iter().find(|r| r.item == ammo).unwrap().count, 12);
    let index = menu.list(Side::Container).rows.iter().position(|r| r.item == weapon).unwrap();
    menu.apply(&mut world, Command::Hover(Side::Container, index));
    menu.apply(&mut world, Command::Stack);
    let index = menu.list(Side::Container).rows.iter().position(|r| r.item == ammo).unwrap();
    menu.apply(&mut world, Command::Hover(Side::Container, index));
    menu.apply(&mut world, Command::Stack);
    assert!(menu.apply(&mut world, Command::Accept).changed);
    assert_eq!(world.item_count(stock, weapon).unwrap(), 0);
    assert_eq!(world.item_count(stock, ammo).unwrap(), 0);
    assert_eq!(world.item_count(player, weapon).unwrap(), 1);
    assert_eq!(world.item_count(player, ammo).unwrap(), 12);
    assert_eq!(world.item_count(ordinary, weapon).unwrap(), 1);
    assert_eq!(world.item_count(unmoved, weapon).unwrap(), 1);

    let snapshot = world.snapshot();
    let mut restored = fnv_sim::World::restore(world.forms, world.placed, &snapshot).unwrap();
    let reopened = MenuModel::open_barter(&mut restored, vendor, primary, money, 50.0, 0).unwrap();
    assert!(!reopened.list(Side::Container).rows.iter().any(|r| r.item == weapon || r.item == ammo),
        "sold DLC items must not be recreated by opening barter or loading a save");
}

#[test]
fn stale_supplemental_offer_does_not_transfer_items_or_caps() {
    let bytes = fixture_with_staging(true);
    let plugins = [Plugin::parse(&bytes, "SupplementalStock.esm".into()).unwrap()];
    let mut script = crate::script::ScriptState::over_plugins(&plugins);
    let rt = script.rt.as_mut().unwrap();
    rt.game.run_query("Begin Function {}\nRef311.MoveTo Ref301\nRef311.SetOwnership Ref301\nEnd\n", Default::default()).unwrap();
    let world = &mut rt.game.world;
    let (merchant, primary, supplemental) = (FormId(0x301), FormId(0x310), FormId(0x311));
    let (money, shared, player) = (FormId(0x901), FormId(0x902), FormId::PLAYER_REF);
    world.add_item(supplemental, shared, 2).unwrap();
    world.add_item(player, money, 100).unwrap();
    let mut menu = MenuModel::open_barter(world, merchant, primary, money, 50.0, 0).unwrap();
    let index = menu.list(Side::Container).rows.iter().position(|r| r.item == shared).unwrap();
    menu.apply(world, Command::Hover(Side::Container, index));
    menu.apply(world, Command::Stack);
    // A script changes the stock after the quote is displayed.
    world.remove_item(supplemental, shared, 2).unwrap();
    let before = world.item_count(player, money).unwrap();
    menu.apply(world, Command::Accept);
    assert_eq!(world.item_count(player, money).unwrap(), before);
    assert_eq!(world.item_count(player, shared).unwrap(), 0);
    assert_eq!(world.item_count(primary, shared).unwrap(), 1);
}
