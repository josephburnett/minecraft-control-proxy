//! Round-trip and robustness tests for the larger packets.

use super::testutil::{fuzz, round_trip};
use super::*;
use crate::codec::{BlockPos, Reader, Vec2, Vec3, Writer};
use crate::nbt::{Compound, Value};

fn uuid() -> uuid::Uuid {
    uuid::Uuid::parse_str("01234567-89ab-cdef-0123-456789abcdef").unwrap()
}

fn item(id: i16, net: Option<i32>) -> ItemInstance {
    let mut it = ItemInstance::new(
        id,
        3,
        0,
        if id == 0 { 0 } else { 1234 },
        &ItemUserData {
            nbt: Some(Compound::new().with("Damage", Value::Int(1))),
            can_be_placed_on: vec!["minecraft:dirt".into()],
            can_break: vec!["minecraft:stone".into(), "minecraft:sand".into()],
            blocking_tick: None,
        },
        false,
    );
    it.stack_network_id = net;
    it
}

fn origin() -> CommandOrigin {
    CommandOrigin {
        origin: CommandOrigin::PLAYER.into(),
        uuid: uuid(),
        request_id: "96045347-a6a3-4114-94c0-1bc4cc561694".into(),
        player_unique_id: -4294967295,
    }
}

/// A structurally valid skin as written by gophertunnel's Skin.Marshal.
fn skin_bytes() -> Vec<u8> {
    let mut w = Writer::new();
    w.string("skin-id");
    w.bytes(b"{\"geometry\":{\"default\":\"geometry.humanoid.custom\"}}");
    w.u32(2);
    w.u32(1);
    w.bytes(&[0xffu8; 8]);
    w.varu32(1); // one animation
    w.u32(1);
    w.u32(1);
    w.bytes(&[1, 2, 3, 4]);
    w.varu32(1);
    w.f32(2.0);
    w.varu32(0);
    w.u32(0);
    w.u32(0);
    w.bytes(&[]); // cape
    w.bytes(b"{}");
    w.bytes(b"1.14.0");
    w.bytes(b"");
    w.string("cape");
    w.string("full-id");
    w.u8(1);
    w.i32_be(0x11223344);
    w.varu32(1); // persona piece
    w.string("piece");
    w.u32(2);
    w.uuid(&uuid());
    w.bool(true);
    w.string("product");
    w.varu32(1); // tint
    w.string("persona_eyes");
    w.raw(&[7u8; 16]);
    w.raw(&[1, 0, 0, 1, 0]);
    w.string("true");
    w.string("hash");
    w.into_inner()
}

#[test]
fn skin_skip_consumes_exactly() {
    let s = skin_bytes();
    let mut longer = s.clone();
    longer.extend_from_slice(&[9, 9]);
    let mut r = Reader::new(&longer);
    assert_eq!(read_skin_raw(&mut r).unwrap(), &s[..]);
    assert_eq!(r.remaining(), 2);
    for cut in 0..s.len() {
        assert!(read_skin_raw(&mut Reader::new(&s[..cut])).is_err());
    }
}

#[test]
fn chat_and_commands() {
    round_trip(&Text::chat("Steve", "hello", "2535400000000000"));
    round_trip(&Text {
        needs_translation: true,
        category: text_category::MESSAGE_WITH_PARAMETERS,
        text_type: text_type::TRANSLATION,
        message: "commands.tp.success".into(),
        parameters: vec!["Steve".into(), "1".into()],
        filtered_message: Some("x".into()),
        ..Text::default()
    });
    round_trip(&Text {
        category: Text::category_for(text_type::SYSTEM),
        text_type: text_type::SYSTEM,
        message: "sys".into(),
        ..Text::default()
    });
    round_trip(&CommandRequest {
        command_line: "/time set day".into(),
        origin: origin(),
        internal: false,
        version: "latest".into(),
    });
    round_trip(&CommandOutput {
        origin: origin(),
        output_type: "alloutput".into(),
        success_count: 1,
        messages: vec![CommandOutputMessage {
            message: "commands.time.set".into(),
            success: true,
            parameters: vec!["1000".into()],
        }],
        data_set: None,
    });
    let bad = CommandOutput {
        output_type: "bogus".into(),
        ..CommandOutput::default()
    };
    assert!(CommandOutput::decode(&bad.to_body()).is_err());
}

#[test]
fn movement() {
    round_trip(&MovePlayer {
        entity_runtime_id: 1,
        position: Vec3::new(0.5, 65.62, 0.5),
        pitch: 10.0,
        yaw: 90.0,
        head_yaw: 90.0,
        mode: move_mode::TELEPORT,
        on_ground: true,
        ridden_entity_runtime_id: 0,
        teleport: Some(TeleportData {
            cause: 1,
            source_entity_type: 0,
        }),
        tick: 100,
    });
    round_trip(&PlayerAction {
        entity_runtime_id: 1,
        action_type: player_action::START_ITEM_USE_ON,
        block_position: BlockPos::new(1, -60, 2),
        result_position: BlockPos::new(1, -59, 2),
        block_face: 1,
    });
    round_trip(&MoveActorAbsolute {
        entity_runtime_id: 9,
        flags: move_actor_flags::ON_GROUND,
        position: Vec3::new(1.0, 2.0, 3.0),
        rotation: [0, 64, 128],
    });
    round_trip(&MoveActorDelta {
        entity_runtime_id: 9,
        position_x: Some(1.5),
        position_y: None,
        position_z: Some(-2.0),
        rotation_x: None,
        rotation_y: Some(200),
        rotation_y_head: Some(201),
        on_ground: true,
        force_move: false,
        force_move_local_entity: false,
        force_completion: true,
        ticks: 1234,
    });
    round_trip(&RemoveActor {
        entity_unique_id: -12,
    });
    round_trip(&SetHealth { health: 20 });
    round_trip(&Interact {
        action_type: interact_action::MOUSE_OVER_ENTITY,
        target_entity_runtime_id: 3,
        position: Some(Vec3::new(1.0, 1.0, 1.0)),
    });
    round_trip(&SetTitle {
        action_type: title_action::SET_TITLE,
        text: "Hi".into(),
        fade_in_duration: 10,
        remain_duration: 70,
        fade_out_duration: 20,
        ..SetTitle::default()
    });
    round_trip(&UpdateAttributes {
        entity_runtime_id: 1,
        attributes: vec![Attribute {
            min: 0.0,
            max: 20.0,
            value: 18.0,
            default_min: 0.0,
            default_max: 20.0,
            default: 20.0,
            name: "minecraft:health".into(),
            modifiers: vec![AttributeModifier {
                id: "m".into(),
                name: "n".into(),
                amount: 1.0,
                operation: 0,
                operand: 2,
                serializable: true,
            }],
        }],
        tick: 5,
    });
}

fn use_item() -> UseItemTransactionData {
    UseItemTransactionData {
        action_type: use_item_action::CLICK_BLOCK,
        trigger_type: trigger_type::PLAYER_INPUT,
        block_position: BlockPos::new(10, 63, -4),
        block_face: 1,
        hotbar_slot: 2,
        hand: 0,
        held_item: item(5, Some(77)),
        position: Vec3::new(10.5, 65.6, -3.5),
        clicked_position: Vec3::new(0.5, 1.0, 0.5),
        block_runtime_id: 0x9a8b7c6d,
        client_prediction: client_prediction::SUCCESS,
        client_cooldown_state: 0,
    }
}

fn stack_request() -> StackRequest {
    let slot = StackRequestSlotInfo {
        container: FullContainerName {
            container_id: container::HOTBAR,
            dynamic_container_id: Some(4),
        },
        slot: 3,
        stack_network_id: 99,
    };
    let mut req = StackRequest::creative_take(-1, 42, 64, 0, 0);
    let all = vec![
        StackAction::Place {
            count: 1,
            source: slot,
            destination: slot,
        },
        StackAction::Swap {
            source: slot,
            destination: slot,
        },
        StackAction::Drop {
            count: 2,
            source: slot,
            randomly: true,
        },
        StackAction::Destroy {
            count: 1,
            source: slot,
        },
        StackAction::Consume {
            count: 1,
            source: slot,
        },
        StackAction::Create { results_slot: 4 },
        StackAction::LabTableCombine,
        StackAction::BeaconPayment {
            primary_effect: 1,
            secondary_effect: 10,
        },
        StackAction::MineBlock {
            hotbar_slot: 1,
            predicted_durability: 50,
            stack_network_id: 7,
        },
        StackAction::CraftRecipe {
            recipe_network_id: 300,
            number_of_crafts: 1,
        },
        StackAction::CraftRecipeAuto {
            recipe_network_id: 301,
            number_of_crafts: 2,
            ingredients: vec![
                ItemDescriptorCount {
                    legacy_type: 1,
                    descriptor: ItemDescriptor::Default {
                        name: "minecraft:planks".into(),
                        metadata: 32767,
                    },
                    count: 4,
                },
                ItemDescriptorCount {
                    legacy_type: 3,
                    descriptor: ItemDescriptor::ItemTag {
                        tag: "minecraft:logs".into(),
                    },
                    count: 1,
                },
                ItemDescriptorCount {
                    legacy_type: 2,
                    descriptor: ItemDescriptor::MoLang {
                        expression: "q.any_tag('x')".into(),
                        version: 10,
                    },
                    count: 1,
                },
                ItemDescriptorCount {
                    legacy_type: 0,
                    descriptor: ItemDescriptor::Invalid,
                    count: 0,
                },
            ],
        },
        StackAction::CraftRecipeOptional {
            recipe_network_id: 5,
            filter_string_index: 0,
        },
        StackAction::CraftGrindstone {
            recipe_network_id: 6,
            number_of_crafts: 1,
            cost: 3,
        },
        StackAction::CraftLoom {
            pattern: "bri".into(),
            times_crafted: 1,
        },
        StackAction::CraftReserved {
            reserved_id: "r".into(),
            number_of_crafts: 1,
        },
        StackAction::CraftNonImplemented,
        StackAction::CraftResultsDeprecated {
            result_items: vec![
                StackRequestItem {
                    legacy_variant: 1,
                    identifier: "minecraft:stick".into(),
                    metadata: 0,
                    count: 4,
                    block_runtime_id: 0,
                    user_data: vec![0, 0, 0, 0, 0, 0, 0, 0, 0, 0],
                },
                StackRequestItem::default(),
            ],
            times_crafted: 1,
        },
    ];
    req.actions
        .extend(all.into_iter().map(StackRequestAction::from));
    req.filter_strings = vec!["f".into()];
    req
}

#[test]
fn player_auth_input_full() {
    let mut p = PlayerAuthInput {
        pitch: 1.0,
        yaw: 2.0,
        position: Vec3::new(3.0, 4.0, 5.0),
        move_vector: Vec2 { x: 0.0, y: 1.0 },
        head_yaw: 2.0,
        input_flags: vec![
            input_flag::UP,
            input_flag::PERFORM_ITEM_INTERACTION,
            input_flag::INTERNAL_UPDATE,
        ],
        input_mode: 1,
        play_mode: 0,
        interaction_model: 0,
        interact_pitch: 1.0,
        interact_yaw: 2.0,
        tick: 123456,
        delta: Vec3::new(0.0, -0.08, 0.0),
        item_interaction: Some(PlayerInventoryAction {
            legacy_request_id: -3,
            legacy_set_item_slots: Some(vec![LegacySetItemSlot {
                container_id: 28,
                slots: vec![2],
            }]),
            actions: vec![InventoryAction {
                source_type: action_source::CONTAINER,
                window_id: Some(0),
                source_flags: None,
                inventory_slot: 2,
                old_item: item(5, Some(77)),
                new_item: item(5, Some(77)),
            }],
            data: use_item(),
        }),
        item_stack_request: Some(stack_request()),
        block_actions: Some(vec![PlayerBlockAction {
            action: player_action::START_BREAK,
            block_pos: BlockPos::new(1, 2, 3),
            face: 4,
        }]),
        vehicle_rotation: Some(Vec2 { x: 1.0, y: 2.0 }),
        client_predicted_vehicle: Some(-5),
        analogue_move_vector: Vec2 { x: 0.0, y: 1.0 },
        camera_orientation: Vec3::new(0.0, 0.0, 1.0),
        raw_move_vector: Vec2 { x: 0.0, y: 1.0 },
    };
    assert!(p.has_flag(input_flag::UP));
    round_trip(&p);
    p.item_interaction = None;
    p.item_stack_request = None;
    p.block_actions = None;
    p.vehicle_rotation = None;
    p.client_predicted_vehicle = None;
    p.input_flags.clear();
    round_trip(&p);
    // Unknown and duplicate flags are rejected.
    let mut q = p.clone();
    q.input_flags = vec![input_flag::COUNT];
    assert!(PlayerAuthInput::decode(&q.to_body()).is_err());
    q.input_flags = vec![1, 1];
    assert!(PlayerAuthInput::decode(&q.to_body()).is_err());
}

#[test]
fn inventory() {
    round_trip(&InventoryContent {
        window_id: window::INVENTORY,
        content: vec![item(0, None), item(5, Some(1)), item(7, Some(2))],
        container: FullContainerName {
            container_id: container::INVENTORY,
            dynamic_container_id: None,
        },
        storage_item: item(0, None),
    });
    round_trip(&InventorySlot {
        window_id: window::INVENTORY,
        slot: 3,
        container: Some(FullContainerName {
            container_id: container::HOTBAR,
            dynamic_container_id: Some(1),
        }),
        storage_item: None,
        new_item: item(5, Some(9)),
    });
    round_trip(&MobEquipment {
        entity_runtime_id: 1,
        new_item: item(5, Some(9)),
        inventory_slot: 2,
        hotbar_slot: 2,
        window_id: 0,
    });
    round_trip(&PlayerHotbar {
        selected_hotbar_slot: 4,
        window_id: 0,
        select_hotbar_slot: true,
    });
    round_trip(&ItemStackRequest {
        requests: vec![stack_request(), StackRequest::creative_take(-3, 1, 1, 8, 0)],
    });
    for data in [
        TransactionData::Normal,
        TransactionData::Mismatch,
        TransactionData::UseItem(use_item()),
        TransactionData::UseItemOnEntity(UseItemOnEntityTransactionData {
            target_entity_runtime_id: 5,
            action_type: 1,
            hotbar_slot: 0,
            hand: 0,
            held_item: item(0, None),
            position: Vec3::new(1.0, 2.0, 3.0),
            clicked_position: Vec3::default(),
        }),
        TransactionData::ReleaseItem(ReleaseItemTransactionData {
            action_type: 0,
            hotbar_slot: 1,
            held_item: item(300, Some(5)),
            head_position: Vec3::new(1.0, 2.0, 3.0),
            hand: 0,
        }),
    ] {
        round_trip(&InventoryTransaction {
            legacy_request_id: 0,
            legacy_set_item_slots: None,
            actions: vec![InventoryAction {
                source_type: action_source::WORLD,
                window_id: None,
                source_flags: Some(0),
                inventory_slot: 0,
                old_item: item(0, None),
                new_item: item(5, None),
            }],
            data,
        });
    }
    round_trip(&InventoryTransaction {
        legacy_request_id: -2,
        legacy_set_item_slots: Some(vec![LegacySetItemSlot {
            container_id: 1,
            slots: vec![1, 2],
        }]),
        actions: vec![],
        data: TransactionData::UseItem(use_item()),
    });
}

#[test]
fn entities() {
    let add = PlayerListAdd {
        entity_unique_id: -5,
        username: "Steve".into(),
        xuid: "2535400000000000".into(),
        playfab_id: "ABC".into(),
        platform_chat_id: String::new(),
        build_platform: 7,
        skin: skin_bytes(),
        teacher: false,
        host: true,
        sub_client: false,
        player_colour: -1,
    };
    round_trip(&PlayerList {
        entries: vec![
            PlayerListEntry::add(uuid(), add.clone()),
            PlayerListEntry::remove(uuid()),
        ],
    });
    let meta = EntityMetadata(vec![
        (0, MetadataValue::Long(0)),
        (4, MetadataValue::String("Steve".into())),
    ]);
    let props = EntityProperties {
        ints: vec![(0, 1)],
        floats: vec![(1, 0.5)],
    };
    let link = EntityLink {
        ridden_unique_id: 1,
        rider_unique_id: 2,
        link_type: 1,
        immediate: false,
        rider_initiated: true,
        vehicle_angular_velocity: 0.0,
    };
    round_trip(&AddPlayer {
        uuid: uuid(),
        username: "Alex".into(),
        entity_runtime_id: 2,
        platform_chat_id: String::new(),
        position: Vec3::new(1.0, 2.0, 3.0),
        velocity: Vec3::default(),
        pitch: 0.0,
        yaw: 0.0,
        head_yaw: 0.0,
        held_item: item(0, None),
        game_type: 0,
        metadata: meta.clone(),
        properties: props.clone(),
        ability_data: AbilityData {
            entity_unique_id: 2,
            player_permissions: 1,
            command_permissions: 0,
            layers: vec![AbilityLayer {
                layer_type: 1,
                abilities: 0x3ffff,
                values: 0x1,
                fly_speed: 0.05,
                vertical_fly_speed: 1.0,
                walk_speed: 0.1,
            }],
        },
        links: vec![link.clone()],
        passenger_of_block: Some(PassengerOfBlockData {
            block_position: BlockPos::new(1, 2, 3),
            offset: Vec3::default(),
            rotation: 0.0,
            rotation_limit: 90.0,
            emote_type: 1,
        }),
        device_id: "dev".into(),
        build_platform: 1,
    });
    round_trip(&AddActor {
        entity_unique_id: -100,
        entity_runtime_id: 100,
        entity_type: "minecraft:cow".into(),
        position: Vec3::new(1.0, 2.0, 3.0),
        velocity: Vec3::default(),
        pitch: 0.0,
        yaw: 45.0,
        head_yaw: 45.0,
        body_yaw: 45.0,
        attributes: vec![AttributeValue {
            name: "minecraft:health".into(),
            min: 0.0,
            value: 10.0,
            max: 10.0,
        }],
        metadata: meta,
        properties: props,
        links: vec![],
        passenger_of_block: None,
    });
}

fn start_game() -> StartGame {
    StartGame {
        entity_unique_id: -4294967295,
        entity_runtime_id: 1,
        player_game_mode: 1,
        player_position: Vec3::new(0.5, 65.62, 0.5),
        world_spawn: BlockPos::new(0, 64, 0),
        dimension: 0,
        level_id: "level".into(),
        world_name: "Bedrock level".into(),
        game_rules: vec![
            GameRule {
                name: "dodaylightcycle".into(),
                can_be_modified_by_player: true,
                value: GameRuleValue::Bool(true),
            },
            GameRule {
                name: "randomtickspeed".into(),
                can_be_modified_by_player: true,
                value: GameRuleValue::Int(1),
            },
            GameRule {
                name: "f".into(),
                can_be_modified_by_player: false,
                value: GameRuleValue::Float(0.5),
            },
        ],
        experiments: vec![("gametest".into(), false)],
        base_game_version: "*".into(),
        education_shared_resource_uri: ("b".into(), "l".into()),
        force_experimental_gameplay: Some(false),
        player_movement_settings: PlayerMovementSettings {
            rewind_history_size: 40,
            server_authoritative_block_breaking: true,
        },
        blocks: vec![BlockEntry {
            name: "custom:block".into(),
            properties: Compound::new().with("menu_category", Value::Compound(Compound::new())),
        }],
        server_authoritative_inventory: true,
        game_version: "1.26.60".into(),
        property_data: Compound::new(),
        world_template_id: uuid(),
        use_block_network_id_hashes: true,
        server_join_information: Some(ServerJoinInformation {
            gathering_join_info: Some(GatheringJoinInfo {
                experience_id: uuid(),
                experience_name: "x".into(),
                experience_world_id: None,
                experience_world_name: Some("w".into()),
                creator_id: "c".into(),
                target_id: Some(uuid()),
                scenario_id: None,
                server_id: Some("s".into()),
            }),
            store_entry_point_info: Some(("a".into(), "b".into())),
            presence_info: Some(None),
        }),
        owner_id: "owner".into(),
        ..StartGame::default()
    }
}

#[test]
fn start_game_and_item_registry() {
    let sg = start_game();
    round_trip(&sg);
    let mut sg2 = sg.clone();
    sg2.server_join_information = None;
    sg2.force_experimental_gameplay = None;
    round_trip(&sg2);
    let reg = ItemRegistry {
        items: vec![
            ItemEntry {
                name: "minecraft:shield".into(),
                runtime_id: 380,
                component_based: false,
                version: 1,
                data: Compound::new(),
            },
            ItemEntry {
                name: "minecraft:stone".into(),
                runtime_id: 1,
                component_based: true,
                version: 2,
                data: Compound::new().with("components", Value::Compound(Compound::new())),
            },
        ],
    };
    round_trip(&reg);
    assert_eq!(reg.network_id("minecraft:shield"), Some(380));
}

#[test]
fn fuzz_no_panics() {
    fuzz::<StartGame>(1);
    fuzz::<PlayerAuthInput>(2);
    fuzz::<InventoryTransaction>(3);
    fuzz::<ItemStackRequest>(4);
    fuzz::<PlayerList>(5);
    fuzz::<AddPlayer>(6);
    fuzz::<AddActor>(7);
    fuzz::<Text>(8);
    fuzz::<CommandOutput>(9);
    fuzz::<InventoryContent>(10);
    fuzz::<ItemRegistry>(11);
    fuzz::<MoveActorDelta>(12);
    // Bit flips of valid encodings must not panic either.
    let samples = [
        start_game().to_body(),
        ItemStackRequest {
            requests: vec![stack_request()],
        }
        .to_body(),
    ];
    for s in &samples {
        for i in 0..s.len() {
            let mut m = s.clone();
            m[i] ^= 0xa5;
            let _ = StartGame::decode(&m);
            let _ = ItemStackRequest::decode(&m);
            let _ = PlayerAuthInput::decode(&m);
        }
    }
}
