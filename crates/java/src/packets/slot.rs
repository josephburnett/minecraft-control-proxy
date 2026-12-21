//! Item stacks (`Slot`) with data component patches.
//!
//! Wire form (clientbound `ItemStack.OPTIONAL_STREAM_CODEC`): VarInt count; if > 0, VarInt item
//! id, VarInt number of added components, VarInt number of removed components, then each added
//! component as `VarInt type | data` and each removed type as a VarInt.
//!
//! Component data is **not** length-prefixed in clientbound packets, so skipping a component
//! means knowing its format. This module knows the formats of the components that occur on
//! ordinary items (verified against the 26.3 and 26.4.1 server jars' stream codecs); anything else yields
//! [`Error::UnsupportedComponent`], after which the rest of the packet cannot be located.
//! Added components keep their raw bytes so encoding is exact.

use crate::codec::{Error, Reader, Result, Writer};
use crate::nbt;
use crate::version::Version;

const MAX_DEPTH: usize = 16;

/// First protocol whose `tooltip_display` starts with a `split_lines` boolean (26.4.1).
const TOOLTIP_SPLIT_LINES: i32 = 779;

/// Data component patch: added components (type id and raw encoded data) and removed types.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Components {
    pub added: Vec<(i32, Vec<u8>)>,
    pub removed: Vec<i32>,
}

impl Components {
    pub fn is_empty(&self) -> bool {
        self.added.is_empty() && self.removed.is_empty()
    }

    /// Raw data of an added component by name (`minecraft:damage`); ids are `v`'s.
    pub fn get(&self, v: &Version, name: &str) -> Option<&[u8]> {
        let id = v.data_components().id(name)? as i32;
        self.added
            .iter()
            .find(|(i, _)| *i == id)
            .map(|(_, d)| d.as_slice())
    }

    /// `minecraft:damage`, if set.
    pub fn damage(&self, v: &Version) -> Option<i32> {
        Reader::new(self.get(v, "minecraft:damage")?).varint().ok()
    }

    /// `minecraft:custom_name` as plain text, if set.
    pub fn custom_name(&self, v: &Version) -> Option<String> {
        let mut r = Reader::new(self.get(v, "minecraft:custom_name")?);
        nbt::read_network(&mut r)
            .ok()
            .map(|n| v.lang().plain_from_nbt(&n))
    }

    pub fn read(r: &mut Reader<'_>, depth: usize) -> Result<Components> {
        let n_add = r.count("components", 256, 1)?;
        let n_remove = r.count("components", 256, 0)?;
        let mut added = Vec::with_capacity(n_add);
        for _ in 0..n_add {
            let id = r.varint()?;
            let start = r.position();
            skip_component(r, id, depth)?;
            added.push((id, r.since(start).to_vec()));
        }
        let removed = (0..n_remove).map(|_| r.varint()).collect::<Result<_>>()?;
        Ok(Components { added, removed })
    }

    pub fn write(&self, w: &mut Writer) {
        w.length(self.added.len()).length(self.removed.len());
        for (id, data) in &self.added {
            w.varint(*id).bytes(data);
        }
        for id in &self.removed {
            w.varint(*id);
        }
    }
}

/// A non-empty item stack.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ItemStack {
    pub count: i32,
    /// `minecraft:item` registry id.
    pub item_id: i32,
    pub components: Components,
}

impl ItemStack {
    pub fn new(item_id: i32, count: i32) -> ItemStack {
        ItemStack {
            count,
            item_id,
            components: Components::default(),
        }
    }

    /// Item name in `v`'s registry.
    pub fn item_name<'v>(&self, v: &'v Version) -> Option<&'v str> {
        v.items().name(self.item_id)
    }

    /// Read a Slot (`None` for an empty slot).
    pub fn read_slot(r: &mut Reader<'_>) -> Result<Option<ItemStack>> {
        read_slot_depth(r, 0)
    }

    pub fn write_slot(w: &mut Writer, slot: &Option<ItemStack>) {
        match slot {
            None => {
                w.varint(0);
            }
            Some(s) => {
                w.varint(s.count).varint(s.item_id);
                s.components.write(w);
            }
        }
    }
}

fn read_slot_depth(r: &mut Reader<'_>, depth: usize) -> Result<Option<ItemStack>> {
    let count = r.varint()?;
    if count <= 0 {
        return Ok(None);
    }
    let item_id = r.varint()?;
    let components = Components::read(r, depth)?;
    Ok(Some(ItemStack {
        count,
        item_id,
        components,
    }))
}

/// Result of reading a list of slots that may contain an unsupported component.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SlotsPrefix {
    /// Slots decoded before the first failure (all of them when `error` is `None`).
    pub slots: Vec<Option<ItemStack>>,
    /// Item id and count of the slot that failed, when the failure was inside its components.
    pub failed_slot: Option<(i32, i32)>,
    pub error: Option<Error>,
}

/// Read a prefixed array of slots as far as possible.
pub fn read_slots_prefix(r: &mut Reader<'_>) -> SlotsPrefix {
    let mut out = SlotsPrefix {
        slots: Vec::new(),
        failed_slot: None,
        error: None,
    };
    let n = match r.count("slots", 4096, 1) {
        Ok(n) => n,
        Err(e) => {
            out.error = Some(e);
            return out;
        }
    };
    for _ in 0..n {
        let mut probe = r.clone();
        let head = (|| -> Result<Option<(i32, i32)>> {
            let count = probe.varint()?;
            if count <= 0 {
                return Ok(None);
            }
            Ok(Some((probe.varint()?, count)))
        })();
        match read_slot_depth(r, 0) {
            Ok(s) => out.slots.push(s),
            Err(e) => {
                out.failed_slot = head.ok().flatten();
                out.error = Some(e);
                return out;
            }
        }
    }
    out
}

// --- component skipping -------------------------------------------------------------------

fn skip_text(r: &mut Reader<'_>) -> Result<()> {
    nbt::skip_network(r)
}

fn skip_list(r: &mut Reader<'_>, mut f: impl FnMut(&mut Reader<'_>) -> Result<()>) -> Result<()> {
    let n = r.count("list", usize::MAX, 0)?;
    for _ in 0..n {
        f(r)?;
    }
    Ok(())
}

fn skip_opt(r: &mut Reader<'_>, f: impl FnOnce(&mut Reader<'_>) -> Result<()>) -> Result<()> {
    if r.bool()? { f(r) } else { Ok(()) }
}

/// `ID or X` holder: VarInt registry id + 1, or 0 followed by an inline value.
fn skip_holder(
    r: &mut Reader<'_>,
    id: i32,
    inline: Option<fn(&mut Reader<'_>) -> Result<()>>,
) -> Result<()> {
    if r.varint()? != 0 {
        return Ok(());
    }
    match inline {
        Some(f) => f(r),
        None => Err(Error::UnsupportedComponent(id)),
    }
}

/// Inline sound event: identifier and optional fixed range.
fn skip_sound_event_inline(r: &mut Reader<'_>) -> Result<()> {
    r.identifier()?;
    skip_opt(r, |r| r.f32().map(drop))
}

fn skip_sound_event(r: &mut Reader<'_>, id: i32) -> Result<()> {
    skip_holder(r, id, Some(skip_sound_event_inline))
}

/// ID Set: VarInt 0 + tag identifier, or n+1 followed by n VarInt ids.
fn skip_id_set(r: &mut Reader<'_>) -> Result<()> {
    let t = r.varint()?;
    if t == 0 {
        r.identifier()?;
    } else {
        for _ in 0..t.saturating_sub(1) {
            r.varint()?;
        }
    }
    Ok(())
}

fn skip_properties(r: &mut Reader<'_>) -> Result<()> {
    super::Property::read_list(r).map(drop)
}

fn skip_effect_details(r: &mut Reader<'_>, depth: usize) -> Result<()> {
    if depth > MAX_DEPTH {
        return Err(Error::Invalid("effect details nested too deeply".into()));
    }
    r.varint()?; // amplifier
    r.varint()?; // duration
    r.bool()?; // ambient
    r.bool()?; // show particles
    r.bool()?; // show icon
    if r.bool()? {
        skip_effect_details(r, depth + 1)?; // hidden effect
    }
    Ok(())
}

fn skip_firework_explosion(r: &mut Reader<'_>) -> Result<()> {
    r.varint()?; // shape
    skip_list(r, |r| r.i32().map(drop))?; // colors
    skip_list(r, |r| r.i32().map(drop))?; // fade colors
    r.bool()?; // trail
    r.bool().map(drop) // twinkle
}

/// `ItemStackTemplate`: VarInt item, VarInt count, component patch (nested items).
fn skip_template(r: &mut Reader<'_>, depth: usize) -> Result<()> {
    if depth > MAX_DEPTH {
        return Err(Error::Invalid("item nested too deeply".into()));
    }
    r.varint()?;
    r.varint()?;
    Components::read(r, depth + 1).map(drop)
}

fn skip_component(r: &mut Reader<'_>, id: i32, depth: usize) -> Result<()> {
    let Some(name) = r.version().data_components().name(id) else {
        return Err(Error::UnsupportedComponent(id));
    };
    let name = name.strip_prefix("minecraft:").unwrap_or(name);
    match name {
        // Network NBT (no stream codec: synchronized through the persistent codec).
        "custom_data"
        | "intangible_projectile"
        | "map_decorations"
        | "debug_stick_state"
        | "recipes"
        | "lock"
        | "container_loot"
        | "bucket_entity_data"
        | "dispense_behavior" => nbt::skip_network(r),
        // VarInt (plain ints, enums by id, registry references).
        "max_stack_size"
        | "max_damage"
        | "damage"
        | "repair_cost"
        | "additional_trade_cost"
        | "rarity"
        | "map_id"
        | "map_post_processing"
        | "ominous_bottle_amplifier"
        | "enchantable"
        | "damage_type"
        | "dye"
        | "base_color"
        | "wolf/collar"
        | "cat/collar"
        | "sheep/color"
        | "shulker/color"
        | "cushion/color"
        | "tropical_fish/base_color"
        | "tropical_fish/pattern_color"
        | "tropical_fish/pattern"
        | "fox/variant"
        | "salmon/size"
        | "parrot/variant"
        | "mooshroom/variant"
        | "rabbit/variant"
        | "axolotl/variant"
        | "llama/variant"
        | "horse/variant"
        | "wolf/variant" => r.varint().map(drop),
        "unbreakable" | "creative_slot_lock" | "glider" | "waxed" => Ok(()),
        "enchantment_glint_override" => r.bool().map(drop),
        "minimum_attack_charge" | "potion_duration_scale" => r.f32().map(drop),
        "dyed_color" => r.i32().map(drop),
        "item_model" | "tooltip_style" | "note_block_sound" => r.identifier().map(drop),
        "custom_name" | "item_name" => skip_text(r),
        "lore" => skip_list(r, skip_text),
        "enchantments" | "stored_enchantments" | "suspicious_stew_effects" => skip_list(r, |r| {
            r.varint()?;
            r.varint().map(drop)
        }),
        "tooltip_display" => {
            // 26.4 put `split_lines` before `hide_tooltip`.
            if r.version().since(TOOLTIP_SPLIT_LINES) {
                r.bool()?;
            }
            r.bool()?;
            skip_list(r, |r| r.varint().map(drop)) // hidden component types
        }
        "custom_model_data" => {
            skip_list(r, |r| r.f32().map(drop))?;
            skip_list(r, |r| r.bool().map(drop))?;
            skip_list(r, |r| r.string(32767).map(drop))?;
            skip_list(r, |r| r.i32().map(drop))
        }
        "food" => {
            r.varint()?;
            r.f32()?;
            r.bool().map(drop)
        }
        "weapon" => {
            r.varint()?;
            r.f32().map(drop)
        }
        "use_cooldown" => {
            r.f32()?;
            skip_opt(r, |r| r.identifier().map(drop))
        }
        "repairable" | "provides_banner_patterns" => skip_id_set(r),
        "break_sound" => skip_sound_event(r, id),
        "potion_contents" => {
            skip_opt(r, |r| r.varint().map(drop))?; // potion
            skip_opt(r, |r| r.i32().map(drop))?; // custom color
            skip_list(r, |r| {
                r.varint()?; // effect
                skip_effect_details(r, 0)
            })?;
            skip_opt(r, |r| r.string(32767).map(drop)) // custom name
        }
        "writable_book_content" => skip_list(r, |r| {
            r.string(1024)?;
            skip_opt(r, |r| r.string(1024).map(drop))
        }),
        "written_book_content" => {
            r.string(32)?; // title (raw)
            skip_opt(r, |r| r.string(32).map(drop))?; // title (filtered)
            r.string(32767)?; // author
            r.varint()?; // generation
            skip_list(r, |r| {
                skip_text(r)?;
                skip_opt(r, skip_text)
            })?;
            r.bool().map(drop) // resolved
        }
        "trim" => {
            skip_holder(r, id, None)?; // material
            skip_holder(r, id, None) // pattern
        }
        "instrument" | "jukebox_playable" | "provides_trim_material" | "painting/variant" => {
            skip_holder(r, id, None)
        }
        "entity_data" | "block_entity_data" => {
            r.varint()?;
            nbt::skip_network(r)
        }
        "lodestone_tracker" => {
            skip_opt(r, |r| {
                r.identifier()?;
                r.i64().map(drop)
            })?;
            r.bool().map(drop)
        }
        "firework_explosion" => skip_firework_explosion(r),
        "fireworks" => {
            r.varint()?;
            skip_list(r, skip_firework_explosion)
        }
        "profile" => {
            if r.bool()? {
                // Complete game profile.
                r.uuid()?;
                r.string(16)?;
                skip_properties(r)?;
            } else {
                // Partial profile.
                skip_opt(r, |r| r.string(16).map(drop))?;
                skip_opt(r, |r| r.uuid().map(drop))?;
                skip_properties(r)?;
            }
            // Skin patch: body, cape, elytra textures and the model (a boolean on the wire).
            for _ in 0..3 {
                skip_opt(r, |r| r.identifier().map(drop))?;
            }
            skip_opt(r, |r| r.bool().map(drop))
        }
        "banner_patterns" => skip_list(r, |r| {
            skip_holder(
                r,
                id,
                Some(|r| {
                    r.identifier()?; // asset id
                    r.string(32767).map(drop) // translation key
                }),
            )?;
            r.varint().map(drop) // dye color
        }),
        "pot_decorations" => {
            for _ in 0..4 {
                skip_opt(r, |r| skip_template(r, depth))?;
            }
            Ok(())
        }
        "container" | "bundle_contents" | "charged_projectiles" => {
            skip_list(r, |r| skip_template(r, depth))
        }
        "block_state" => skip_list(r, |r| {
            r.string(32767)?;
            r.string(32767).map(drop)
        }),
        "bees" => skip_list(r, |r| {
            r.varint()?; // entity type
            nbt::skip_network(r)?; // entity data
            r.varint()?; // ticks in hive
            r.varint().map(drop) // min ticks in hive
        }),
        _ => Err(Error::UnsupportedComponent(id)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn v() -> &'static Version {
        crate::version::oldest()
    }

    fn component_id(name: &str) -> i32 {
        v().data_components().id(name).unwrap() as i32
    }

    fn encoded(slot: &Option<ItemStack>) -> Vec<u8> {
        let mut w = Writer::new();
        ItemStack::write_slot(&mut w, slot);
        w.into_inner()
    }

    #[test]
    fn empty_and_plain() {
        assert_eq!(encoded(&None), vec![0]);
        let stone = Some(ItemStack::new(1, 64));
        let bytes = encoded(&stone);
        assert_eq!(bytes, vec![64, 1, 0, 0]);
        let mut r = Reader::new(&bytes);
        assert_eq!(ItemStack::read_slot(&mut r).unwrap(), stone);
        r.finish().unwrap();
        assert_eq!(
            ItemStack::new(1, 64).item_name(v()),
            Some("minecraft:stone")
        );
    }

    #[test]
    fn components_round_trip() {
        // A damaged, named, enchanted sword with a removed component.
        let mut data = Writer::new();
        data.varint(component_id("minecraft:damage")).varint(12);
        let mut name = Writer::new();
        nbt::write_network(&mut name, &nbt::Value::String("Blade".into()));
        let mut ench = Writer::new();
        ench.length(2).varint(5).varint(3).varint(9).varint(1);
        let mut potion = Writer::new();
        potion
            .bool(true)
            .varint(3)
            .bool(false)
            .length(1)
            .varint(1)
            .varint(0)
            .varint(200)
            .bool(false)
            .bool(true)
            .bool(true)
            .bool(true) // hidden effect
            .varint(0)
            .varint(100)
            .bool(false)
            .bool(true)
            .bool(true)
            .bool(false)
            .bool(false);
        let mut container = Writer::new();
        container.length(1).varint(1).varint(32).length(0).length(0);
        let mut profile = Writer::new();
        profile
            .bool(false)
            .bool(true)
            .string("Joe")
            .bool(false)
            .length(0)
            .bool(false)
            .bool(false)
            .bool(false)
            .bool(true)
            .bool(true);
        let stack = ItemStack {
            count: 1,
            item_id: 900,
            components: Components {
                added: vec![
                    (component_id("minecraft:damage"), vec![12]),
                    (component_id("minecraft:custom_name"), name.into_inner()),
                    (component_id("minecraft:enchantments"), ench.into_inner()),
                    (
                        component_id("minecraft:potion_contents"),
                        potion.into_inner(),
                    ),
                    (component_id("minecraft:container"), container.into_inner()),
                    (component_id("minecraft:profile"), profile.into_inner()),
                    (component_id("minecraft:unbreakable"), vec![]),
                ],
                removed: vec![component_id("minecraft:food")],
            },
        };
        let slot = Some(stack.clone());
        let bytes = encoded(&slot);
        let mut r = Reader::new(&bytes);
        let back = ItemStack::read_slot(&mut r).unwrap().unwrap();
        r.finish().unwrap();
        assert_eq!(back, stack);
        assert_eq!(back.components.damage(v()), Some(12));
        assert_eq!(back.components.custom_name(v()).as_deref(), Some("Blade"));
        // Truncations fail without panicking.
        for cut in 0..bytes.len() {
            assert!(ItemStack::read_slot(&mut Reader::new(&bytes[..cut])).is_err());
        }
    }

    #[test]
    fn unsupported_component_reports_prefix() {
        let mut w = Writer::new();
        w.length(3);
        ItemStack::write_slot(&mut w, &Some(ItemStack::new(1, 2)));
        // Second slot uses `minecraft:tool`, which this module cannot skip.
        w.varint(1)
            .varint(800)
            .length(1)
            .length(0)
            .varint(component_id("minecraft:tool"))
            .bytes(&[0, 0, 0]);
        let p = read_slots_prefix(&mut Reader::new(&w.buf));
        assert_eq!(p.slots, vec![Some(ItemStack::new(1, 2))]);
        assert_eq!(p.failed_slot, Some((800, 1)));
        assert_eq!(
            p.error,
            Some(Error::UnsupportedComponent(component_id("minecraft:tool")))
        );
        // Unknown component ids are unsupported too.
        let mut w = Writer::new();
        w.varint(1).varint(1).length(1).length(0).varint(9999);
        assert_eq!(
            ItemStack::read_slot(&mut Reader::new(&w.buf)),
            Err(Error::UnsupportedComponent(9999))
        );
    }

    #[test]
    fn layouts_of_26_4_1() {
        // tooltip_display gained `split_lines` ahead of 26.3's two fields; dispense_behavior
        // (new) has no stream codec, so it travels as network NBT.
        let new = crate::version::by_protocol(779).unwrap();
        let id = |n: &str| new.data_components().id(n).unwrap() as i32;
        let mut nbt = Writer::new();
        nbt::write_network(
            &mut nbt,
            &nbt::Value::Compound(vec![("type".into(), nbt::Value::String("x".into()))]),
        );
        let mut w = Writer::new();
        w.varint(1).varint(1).length(2).length(0);
        w.varint(id("minecraft:tooltip_display"))
            .bool(true)
            .bool(false)
            .length(1)
            .varint(3);
        w.varint(id("minecraft:dispense_behavior")).bytes(&nbt.buf);
        let mut r = Reader::with_version(&w.buf, new);
        let s = ItemStack::read_slot(&mut r).unwrap().unwrap();
        r.finish().unwrap();
        assert_eq!(
            s.components.get(new, "minecraft:tooltip_display"),
            Some(&[1, 0, 1, 3][..])
        );
        assert_eq!(
            s.components.get(new, "minecraft:dispense_behavior"),
            Some(&nbt.buf[..])
        );
    }

    #[test]
    fn registry_names() {
        let c = v().data_components();
        assert_eq!(c.name(0), Some("minecraft:custom_data"));
        assert_eq!(c.name(3), Some("minecraft:damage"));
        assert_eq!(c.len(), 122);
    }

    #[test]
    fn components_resolve_in_the_readers_version() {
        // 26.4.1 inserted `minecraft:dispense_behavior` at 45, so later ids moved by one and its
        // last id is past the end of 26.3's registry.
        let new = crate::version::by_protocol(779).unwrap();
        let old = crate::version::oldest();
        let name = "minecraft:map_id";
        let id = new.data_components().id(name).unwrap() as i32;
        assert_eq!(old.data_components().id(name).unwrap() as i32 + 1, id);
        let mut w = Writer::new();
        w.varint(1)
            .varint(1)
            .varint(1)
            .varint(0)
            .varint(id)
            .varint(250);
        let mut r = Reader::with_version(&w.buf, new);
        let s = ItemStack::read_slot(&mut r).unwrap().unwrap();
        assert_eq!(s.components.get(new, name), Some(&[250, 1][..]));
        let id = new.data_components().id("minecraft:damage").unwrap() as i32;
        let mut w = Writer::new();
        w.varint(1)
            .varint(1)
            .varint(1)
            .varint(0)
            .varint(id)
            .varint(7);
        let mut r = Reader::with_version(&w.buf, new);
        let s = ItemStack::read_slot(&mut r).unwrap().unwrap();
        assert_eq!(s.components.damage(new), Some(7));
        let last = new.data_components().len() as i32 - 1;
        let mut w = Writer::new();
        w.varint(1).varint(1).varint(1).varint(0).varint(last);
        assert_eq!(
            ItemStack::read_slot(&mut Reader::new(&w.buf)),
            Err(Error::UnsupportedComponent(last))
        );
    }
}
