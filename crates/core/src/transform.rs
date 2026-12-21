//! Rotating and mirroring structures: positions and Java block state properties.
//!
//! A [`Transform`] is a mirror followed by a clockwise rotation seen from above (north up, x
//! east, z south), the order Minecraft's structure placement uses. `mirror: x` flips along the
//! x axis (east and west swap), `mirror: z` along the z axis (north and south swap).
//!
//! Block states are transformed by property, so it works for any block that uses the vanilla
//! property names:
//!
//! | Property | Values | Rotation | Mirror |
//! |---|---|---|---|
//! | `facing` | `north` `east` `south` `west` (`up` `down` unchanged) | turned | flipped on the mirrored axis |
//! | `axis` | `x` `z` (`y` unchanged) | swapped on 90/270 | unchanged |
//! | `rotation` | 0-15 (signs, banners, heads) | +4 per quarter turn | x: 16-r, z: 8-r (mod 16) |
//! | `north` `east` `south` `west` | any (fences, panes, walls, redstone, vines, lichen, mushroom blocks, ...) | values move between the keys | values move between the keys |
//! | `shape` (stairs) | `straight` `inner_*` `outer_*` | unchanged | left and right swap |
//! | `shape` (rails) | `north_south` `east_west` `ascending_*` and the four curves | directions turned | directions flipped |
//! | `hinge` | `left` `right` (doors) | unchanged | swapped |
//! | `type` | `left` `right` (chests, trapped chests) | unchanged | swapped |
//! | `orientation` | `<front>_<top>` (crafter, jigsaw) | both turned | both flipped |
//!
//! Anything else passes through unchanged (see the docs for what that leaves out).

use serde::Deserialize;

use crate::BlockState;

/// Mirror axis.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Mirror {
    #[default]
    None,
    /// Flip x: east and west swap.
    X,
    /// Flip z: north and south swap.
    Z,
}

/// A mirror, then `quarter_turns` clockwise turns seen from above.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Transform {
    pub mirror: Mirror,
    /// 0 to 3.
    pub quarter_turns: u8,
}

/// Horizontal direction as (dx, dz).
fn dir_vec(name: &str) -> Option<(i32, i32)> {
    Some(match name {
        "north" => (0, -1),
        "south" => (0, 1),
        "east" => (1, 0),
        "west" => (-1, 0),
        _ => return None,
    })
}

fn vec_dir(v: (i32, i32)) -> &'static str {
    match v {
        (0, -1) => "north",
        (0, 1) => "south",
        (1, 0) => "east",
        _ => "west",
    }
}

impl Transform {
    pub fn new(rotate_degrees: u32, mirror: Mirror) -> Result<Transform, String> {
        if !rotate_degrees.is_multiple_of(90) || rotate_degrees >= 360 {
            return Err(format!(
                "rotate must be 0, 90, 180 or 270, not {rotate_degrees}"
            ));
        }
        Ok(Transform {
            mirror,
            quarter_turns: (rotate_degrees / 90) as u8,
        })
    }

    pub fn is_identity(&self) -> bool {
        self.mirror == Mirror::None && self.quarter_turns == 0
    }

    /// Transform a horizontal vector (dx, dz).
    pub fn vec(&self, (mut x, mut z): (i32, i32)) -> (i32, i32) {
        match self.mirror {
            Mirror::None => {}
            Mirror::X => x = -x,
            Mirror::Z => z = -z,
        }
        for _ in 0..self.quarter_turns % 4 {
            // Clockwise from above: north (0,-1) -> east (1,0) -> south (0,1).
            (x, z) = (-z, x);
        }
        (x, z)
    }

    /// Size of the box after the transform (x, y, z).
    pub fn size(&self, size: [u32; 3]) -> [u32; 3] {
        if self.quarter_turns % 2 == 1 {
            [size[2], size[1], size[0]]
        } else {
            size
        }
    }

    /// Where the block at `(x, y, z)` of a box of `size` (relative to its minimum corner) ends
    /// up, relative to the minimum corner of the transformed box.
    pub fn position(&self, size: [u32; 3], (x, y, z): (u32, u32, u32)) -> (u32, u32, u32) {
        // Transform about the origin, then shift so the minimum corner is at 0.
        let (tx, tz) = self.vec((x as i32, z as i32));
        let corners = [
            (0, 0),
            (size[0] as i32 - 1, 0),
            (0, size[2] as i32 - 1),
            (size[0] as i32 - 1, size[2] as i32 - 1),
        ]
        .map(|c| self.vec(c));
        let mx = corners.iter().map(|c| c.0).min().unwrap_or(0);
        let mz = corners.iter().map(|c| c.1).min().unwrap_or(0);
        ((tx - mx) as u32, y, (tz - mz) as u32)
    }

    fn dir(&self, name: &str) -> Option<&'static str> {
        dir_vec(name).map(|v| vec_dir(self.vec(v)))
    }

    fn mirrors(&self) -> bool {
        self.mirror != Mirror::None
    }

    /// Transform one block state.
    pub fn block(&self, b: &BlockState) -> BlockState {
        if self.is_identity() || b.properties.is_empty() {
            return b.clone();
        }
        let mut out = b.clone();
        let p = &b.properties;
        if let Some(v) = p.get("facing")
            && let Some(d) = self.dir(v)
        {
            out.properties.insert("facing".into(), d.into());
        }
        if let Some(v) = p.get("axis")
            && self.quarter_turns % 2 == 1
        {
            let swapped = match v.as_str() {
                "x" => "z",
                "z" => "x",
                other => other,
            };
            out.properties.insert("axis".into(), swapped.into());
        }
        if let Some(r) = p.get("rotation").and_then(|v| v.parse::<i32>().ok())
            && (0..16).contains(&r)
        {
            let r = match self.mirror {
                Mirror::None => r,
                Mirror::X => 16 - r,
                Mirror::Z => 8 - r,
            };
            let r = (r + 4 * self.quarter_turns as i32).rem_euclid(16);
            out.properties.insert("rotation".into(), r.to_string());
        }
        // Connection properties move between the side keys.
        for side in ["north", "east", "south", "west"] {
            out.properties.remove(side);
        }
        for side in ["north", "east", "south", "west"] {
            if let Some(v) = p.get(side)
                && let Some(d) = self.dir(side)
            {
                out.properties.insert(d.into(), v.clone());
            }
        }
        if let Some(shape) = p.get("shape") {
            let s = self.shape(shape);
            out.properties.insert("shape".into(), s);
        }
        if self.mirrors() {
            for key in ["hinge", "type"] {
                if let Some(v) = p.get(key) {
                    let swapped = match v.as_str() {
                        "left" => "right",
                        "right" => "left",
                        other => other,
                    };
                    out.properties.insert(key.into(), swapped.into());
                }
            }
        }
        if let Some(o) = p.get("orientation")
            && let Some((front, top)) = o.split_once('_')
        {
            let t = |d: &str| {
                self.dir(d)
                    .map(str::to_string)
                    .unwrap_or_else(|| d.to_string())
            };
            out.properties
                .insert("orientation".into(), format!("{}_{}", t(front), t(top)));
        }
        out
    }

    /// Stairs and rail shapes.
    fn shape(&self, shape: &str) -> String {
        // Stairs: relative to the facing, so only a mirror changes them (handedness flips).
        if let Some(kind) = shape
            .strip_suffix("_left")
            .map(|k| (k, "_right"))
            .or_else(|| shape.strip_suffix("_right").map(|k| (k, "_left")))
            && matches!(kind.0, "inner" | "outer")
        {
            return if self.mirrors() {
                format!("{}{}", kind.0, kind.1)
            } else {
                shape.to_string()
            };
        }
        // Rails: absolute directions.
        if let Some(d) = shape.strip_prefix("ascending_")
            && let Some(t) = self.dir(d)
        {
            return format!("ascending_{t}");
        }
        if let Some((a, b)) = shape.split_once('_')
            && let (Some(a), Some(b)) = (self.dir(a), self.dir(b))
        {
            let straight = |d: &str| matches!(d, "north" | "south");
            return match (straight(a), straight(b)) {
                // north_south / east_west.
                (true, true) => "north_south".into(),
                (false, false) => "east_west".into(),
                // Curves are named north/south first: south_east, north_west, ...
                (true, false) => format!("{a}_{b}"),
                (false, true) => format!("{b}_{a}"),
            };
        }
        shape.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn all() -> Vec<Transform> {
        let mut v = Vec::new();
        for mirror in [Mirror::None, Mirror::X, Mirror::Z] {
            for quarter_turns in 0..4 {
                v.push(Transform {
                    mirror,
                    quarter_turns,
                });
            }
        }
        v
    }

    fn rot(q: u8) -> Transform {
        Transform {
            mirror: Mirror::None,
            quarter_turns: q,
        }
    }

    fn mir(m: Mirror) -> Transform {
        Transform {
            mirror: m,
            quarter_turns: 0,
        }
    }

    /// One block of every property kind the transform handles, plus one it leaves alone.
    fn samples() -> Vec<BlockState> {
        let b = BlockState::new;
        let mut v = vec![
            b("stone"),
            b("oak_log").with("axis", "x"),
            b("oak_log").with("axis", "y"),
            b("oak_sign").with("rotation", "3"),
            b("white_banner").with("rotation", "0"),
            b("oak_fence")
                .with("north", "true")
                .with("east", "false")
                .with("south", "false")
                .with("west", "true")
                .with("waterlogged", "false"),
            b("cobblestone_wall")
                .with("north", "low")
                .with("east", "tall")
                .with("south", "none")
                .with("west", "none")
                .with("up", "true"),
            b("redstone_wire")
                .with("north", "side")
                .with("east", "up")
                .with("south", "none")
                .with("west", "none")
                .with("power", "3"),
            b("oak_door")
                .with("facing", "east")
                .with("half", "lower")
                .with("hinge", "left")
                .with("open", "false"),
            b("chest").with("facing", "south").with("type", "left"),
            b("hopper").with("facing", "down"),
            b("piston").with("facing", "up"),
            b("crafter").with("orientation", "north_up"),
            b("jigsaw").with("orientation", "up_east"),
            b("oak_slab").with("type", "top"),
            b("lever").with("face", "wall").with("facing", "west"),
        ];
        for shape in ["straight", "inner_left", "outer_right"] {
            for facing in ["north", "east"] {
                v.push(
                    b("oak_stairs")
                        .with("facing", facing)
                        .with("shape", shape)
                        .with("half", "top"),
                );
            }
        }
        for shape in [
            "north_south",
            "east_west",
            "ascending_east",
            "ascending_north",
            "south_east",
            "south_west",
            "north_west",
            "north_east",
        ] {
            v.push(b("rail").with("shape", shape));
        }
        for r in 0..16 {
            v.push(b("skeleton_skull").with("rotation", r.to_string()));
        }
        v
    }

    fn apply(ts: &[Transform], b: &BlockState) -> BlockState {
        ts.iter().fold(b.clone(), |b, t| t.block(&b))
    }

    #[test]
    fn group_laws_hold_for_every_property() {
        for s in samples() {
            assert_eq!(apply(&[rot(1); 4], &s), s, "four turns: {s}");
            assert_eq!(apply(&[rot(2); 2], &s), s, "two half turns: {s}");
            assert_eq!(apply(&[rot(1), rot(3)], &s), s, "90 then 270: {s}");
            for m in [Mirror::X, Mirror::Z] {
                assert_eq!(apply(&[mir(m), mir(m)], &s), s, "mirror twice: {s}");
            }
            assert_eq!(
                rot(2).block(&s),
                apply(&[mir(Mirror::X), mir(Mirror::Z)], &s),
                "180 = mirror x then z: {s}"
            );
            // mirror x then 180 = mirror z.
            assert_eq!(
                apply(&[mir(Mirror::X), rot(2)], &s),
                mir(Mirror::Z).block(&s),
                "{s}"
            );
            // A combined transform equals its parts in order.
            for t in all() {
                assert_eq!(
                    t.block(&s),
                    apply(&[mir(t.mirror), rot(t.quarter_turns)], &s),
                    "{t:?} {s}"
                );
            }
            // Rotation by 90 never leaves a value outside the set it came from.
            let r = rot(1).block(&s);
            assert_eq!(
                r.properties.keys().collect::<Vec<_>>(),
                s.properties.keys().collect::<Vec<_>>(),
                "{s}"
            );
        }
    }

    #[test]
    fn concrete_values() {
        let b = BlockState::new;
        let t90 = rot(1);
        assert_eq!(
            t90.block(&b("furnace").with("facing", "north")).properties["facing"],
            "east"
        );
        assert_eq!(
            t90.block(&b("oak_log").with("axis", "x")).properties["axis"],
            "z"
        );
        // Sign facing south (0) turns to west (4).
        assert_eq!(
            t90.block(&b("oak_sign").with("rotation", "0")).properties["rotation"],
            "4"
        );
        // Mirror x: rotation 4 (west) becomes 12 (east); mirror z: 0 (south) becomes 8.
        assert_eq!(
            mir(Mirror::X)
                .block(&b("oak_sign").with("rotation", "4"))
                .properties["rotation"],
            "12"
        );
        assert_eq!(
            mir(Mirror::Z)
                .block(&b("oak_sign").with("rotation", "0"))
                .properties["rotation"],
            "8"
        );
        let fence = b("oak_fence").with("north", "true").with("east", "false");
        let f = t90.block(&fence);
        assert_eq!(f.properties["east"], "true");
        assert_eq!(f.properties["south"], "false");
        assert!(!f.properties.contains_key("north"));
        assert_eq!(
            t90.block(&b("rail").with("shape", "north_east")).properties["shape"],
            "south_east"
        );
        assert_eq!(
            t90.block(&b("rail").with("shape", "north_south"))
                .properties["shape"],
            "east_west"
        );
        assert_eq!(
            t90.block(&b("rail").with("shape", "ascending_west"))
                .properties["shape"],
            "ascending_north"
        );
        assert_eq!(
            mir(Mirror::X)
                .block(&b("rail").with("shape", "south_east"))
                .properties["shape"],
            "south_west"
        );
        let stairs = b("oak_stairs")
            .with("facing", "north")
            .with("shape", "inner_left");
        assert_eq!(t90.block(&stairs).properties["shape"], "inner_left");
        let m = mir(Mirror::X).block(&stairs);
        assert_eq!(m.properties["shape"], "inner_right");
        assert_eq!(m.properties["facing"], "north");
        let door = b("oak_door").with("facing", "north").with("hinge", "left");
        assert_eq!(mir(Mirror::Z).block(&door).properties["hinge"], "right");
        assert_eq!(mir(Mirror::Z).block(&door).properties["facing"], "south");
        assert_eq!(t90.block(&door).properties["hinge"], "left");
        assert_eq!(
            mir(Mirror::X)
                .block(&b("chest").with("type", "single"))
                .properties["type"],
            "single"
        );
        assert_eq!(
            t90.block(&b("crafter").with("orientation", "down_north"))
                .properties["orientation"],
            "down_east"
        );
        assert_eq!(
            t90.block(&b("jigsaw").with("orientation", "west_up"))
                .properties["orientation"],
            "north_up"
        );
    }

    #[test]
    fn positions_stay_in_the_box_and_compose() {
        let size = [3, 2, 5];
        for t in all() {
            let ts = t.size(size);
            let mut seen = std::collections::HashSet::new();
            for y in 0..size[1] {
                for z in 0..size[2] {
                    for x in 0..size[0] {
                        let (a, b, c) = t.position(size, (x, y, z));
                        assert!(a < ts[0] && b < ts[1] && c < ts[2], "{t:?}");
                        assert!(seen.insert((a, b, c)));
                    }
                }
            }
        }
        // 90 clockwise: the north-west corner goes to the north-east corner.
        assert_eq!(rot(1).position(size, (0, 0, 0)), (4, 0, 0));
        // East end of the north edge goes to the south-east corner.
        assert_eq!(rot(1).position(size, (2, 0, 0)), (4, 0, 2));
        assert_eq!(rot(2).position(size, (0, 1, 0)), (2, 1, 4));
        assert_eq!(mir(Mirror::X).position(size, (0, 0, 1)), (2, 0, 1));
        assert_eq!(mir(Mirror::Z).position(size, (0, 0, 1)), (0, 0, 3));
        // A block facing north at the north edge still sits at the edge it faces after turning.
        let t = rot(3);
        let (x, _, _) = t.position(size, (1, 0, 0));
        assert_eq!(x, 0);
        assert_eq!(
            t.block(&BlockState::new("chest").with("facing", "north"))
                .properties["facing"],
            "west"
        );
        assert!(Transform::new(45, Mirror::None).is_err());
        assert!(Transform::new(360, Mirror::None).is_err());
        assert_eq!(Transform::new(270, Mirror::X).unwrap().quarter_turns, 3);
    }
}
