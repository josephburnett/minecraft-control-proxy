//! Regenerates the data files bundled into the `bedrock` and `java` crates.
//!
//! ```text
//! gendata bedrock <mojang-blocks.json> <tag> <out blocks.json>
//! gendata java <generated/reports dir> <version.json> <en_us.json> <java crate dir>
//! gendata add-version <Java release, e.g. 26.5>
//! ```
//!
//! `java` writes one version's data to `<crate>/data/<version>/` and then regenerates the
//! crate's `src/packet_ids.rs` (internal packet ids) and `src/supported.rs` (the version table)
//! from every `data/*/packets.txt`, so adding a version is one run plus a commit.
//!
//! See `crates/bedrock/data/README.md` and `crates/java/data/README.md` for where the inputs come
//! from. `add-version` does the whole recipe of `crates/java/data/README.md` for one release
//! (download, data generator in Docker, `java`, rustfmt, provenance) and reports how its packets
//! differ from the newest version bundled before it ([`add_version`]). Every check that the former Python generators made is kept: the Java block-state ordering
//! is verified against the report's explicit `states` array, registry and packet ids must be dense,
//! and unknown Bedrock property types are rejected.

mod add_version;
mod zip;

use serde_json::{Map, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;
use std::process::exit;

fn fail(msg: impl std::fmt::Display) -> ! {
    eprintln!("gendata: {msg}");
    exit(1)
}

fn read_json(path: &Path) -> Value {
    let data = fs::read(path).unwrap_or_else(|e| fail(format!("{}: {e}", path.display())));
    serde_json::from_slice(&data).unwrap_or_else(|e| fail(format!("{}: {e}", path.display())))
}

fn write(path: &Path, content: &str) {
    fs::write(path, content).unwrap_or_else(|e| fail(format!("{}: {e}", path.display())));
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        Some("bedrock") if args.len() == 4 => {
            bedrock(Path::new(&args[1]), &args[2], Path::new(&args[3]))
        }
        Some("java") if args.len() == 5 => java(
            Path::new(&args[1]),
            Path::new(&args[2]),
            Path::new(&args[3]),
            Path::new(&args[4]),
        )
        .print(),
        Some("add-version") if args.len() == 2 => add_version::run(&args[1]),
        _ => fail(
            "usage: gendata bedrock <mojang-blocks.json> <tag> <out>\n       gendata java <reports dir> <version.json> <en_us.json> <crate dir>\n       gendata add-version <Java release>",
        ),
    }
}

// --- Bedrock -----------------------------------------------------------------------------------

/// Compact vanilla block-state list from Mojang's `mojang-blocks.json`.
///
/// Output: `{"source": ..., "properties": {"<prop>": [type, [values...]]}, "blocks": [[name, [props]]]}`
/// with one property and one block per line for readable diffs.
fn bedrock(src: &Path, tag: &str, out: &Path) {
    let d = read_json(src);
    let mut props: BTreeMap<String, (String, Vec<Value>)> = BTreeMap::new();
    for p in d["block_properties"]
        .as_array()
        .unwrap_or_else(|| fail("missing block_properties"))
    {
        let name = p["name"]
            .as_str()
            .unwrap_or_else(|| fail("property without name"));
        let t = p["type"].as_str().unwrap_or_default();
        if !matches!(t, "bool" | "int" | "string") {
            fail(format!("unknown property type {t} for {name}"));
        }
        let values = p["values"]
            .as_array()
            .unwrap_or_else(|| fail(format!("{name}: no values")))
            .iter()
            .map(|v| v["value"].clone())
            .collect();
        props.insert(name.to_string(), (t.to_string(), values));
    }
    let mut items: Vec<&Value> = d["data_items"]
        .as_array()
        .unwrap_or_else(|| fail("missing data_items"))
        .iter()
        .collect();
    items.sort_by_key(|it| it["name"].as_str().unwrap_or_default().to_string());
    let mut used = BTreeSet::new();
    let mut blocks = Vec::new();
    for it in items {
        let name = it["name"]
            .as_str()
            .unwrap_or_else(|| fail("block without name"));
        let names: Vec<String> = it["properties"]
            .as_array()
            .map(|a| {
                a.iter()
                    .map(|p| p["name"].as_str().unwrap_or_default().to_string())
                    .collect()
            })
            .unwrap_or_default();
        for n in &names {
            if !props.contains_key(n) {
                fail(format!("{name}: undefined property {n}"));
            }
            used.insert(n.clone());
        }
        blocks.push(Value::Array(vec![
            Value::String(name.to_string()),
            Value::Array(names.into_iter().map(Value::String).collect()),
        ]));
    }
    let mut s = String::new();
    let source =
        format!("Mojang/bedrock-samples {tag} metadata/vanilladata_modules/mojang-blocks.json");
    s.push_str(&format!(
        "{{\"source\":{},\n\"properties\":{{\n",
        Value::String(source)
    ));
    let prop_lines: Vec<String> = used
        .iter()
        .map(|k| {
            let (t, values) = &props[k];
            format!(
                "{}:{}",
                Value::String(k.clone()),
                Value::Array(vec![Value::String(t.clone()), Value::Array(values.clone())])
            )
        })
        .collect();
    s.push_str(&prop_lines.join(",\n"));
    s.push_str("},\n\"blocks\":[\n");
    let block_lines: Vec<String> = blocks.iter().map(Value::to_string).collect();
    s.push_str(&block_lines.join(",\n"));
    s.push_str("]}\n");
    write(out, &s);
}

// --- Java --------------------------------------------------------------------------------------

/// What [`java`] generated for one version.
pub struct Summary {
    pub name: String,
    pub protocol: i64,
    pub blocks: usize,
    pub states: i64,
    pub items: usize,
    pub entity_types: usize,
    pub data_components: usize,
    pub packets: usize,
    pub lang: usize,
}

impl Summary {
    fn print(&self) {
        println!(
            "{} (protocol {}): blocks={} states={} items={} entity_types={} data_components={} \
             packets={} lang={}",
            self.name,
            self.protocol,
            self.blocks,
            self.states,
            self.items,
            self.entity_types,
            self.data_components,
            self.packets,
            self.lang
        );
    }
}

fn java(reports: &Path, version_json: &Path, lang: &Path, crate_dir: &Path) -> Summary {
    let version = read_json(version_json);
    let name = version["id"]
        .as_str()
        .unwrap_or_else(|| fail("version.json has no id"));
    let protocol = version["protocol_version"]
        .as_i64()
        .unwrap_or_else(|| fail("version.json has no protocol_version"));
    if name.is_empty() || !name.chars().all(|c| c.is_ascii_alphanumeric() || c == '.') {
        fail(format!("unsupported version name {name:?}"));
    }
    let data = crate_dir.join("data").join(name);
    fs::create_dir_all(&data).unwrap_or_else(|e| fail(format!("{}: {e}", data.display())));
    let (nblocks, nstates) = gen_blocks(&reports.join("blocks.json"), &data.join("blocks.txt"));
    let regs = read_json(&reports.join("registries.json"));
    let nitems = gen_registry(&regs, "minecraft:item", &data.join("items.txt"));
    let nentities = gen_registry(
        &regs,
        "minecraft:entity_type",
        &data.join("entity_types.txt"),
    );
    let ncomponents = gen_registry(
        &regs,
        "minecraft:data_component_type",
        &data.join("data_components.txt"),
    );
    let data_version = version["world_version"]
        .as_i64()
        .unwrap_or_else(|| fail("version.json has no world_version"));
    let npackets = gen_packets(
        &reports.join("packets.json"),
        protocol,
        data_version,
        &data.join("packets.txt"),
    );
    let nlang = gen_lang(lang, &data.join("lang_en_us.txt"));
    gen_index(crate_dir);
    Summary {
        name: name.to_string(),
        protocol,
        blocks: nblocks,
        states: nstates,
        items: nitems,
        entity_types: nentities,
        data_components: ncomponents,
        packets: npackets,
        lang: nlang,
    }
}

fn props_of(v: &Value) -> BTreeMap<String, String> {
    v.as_object()
        .map(|m| {
            m.iter()
                .map(|(k, v)| (k.clone(), v.as_str().unwrap_or_default().to_string()))
                .collect()
        })
        .unwrap_or_default()
}

/// One line per block: `name base_id default_id [prop=v1,v2,...]...`. Properties sorted by name
/// (Minecraft's `StateDefinition` order); state id = base + index over the cartesian product with
/// the last property varying fastest. Verified against every explicit state in the report.
fn gen_blocks(path: &Path, out: &Path) -> (usize, i64) {
    let blocks = read_json(path);
    let blocks = blocks
        .as_object()
        .unwrap_or_else(|| fail("blocks.json is not an object"));
    struct Row {
        base: i64,
        name: String,
        default: i64,
        keys: Vec<String>,
        props: Map<String, Value>,
        count: usize,
    }
    let mut rows = Vec::new();
    for (name, block) in blocks {
        let props = block
            .get("properties")
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();
        let states = block["states"]
            .as_array()
            .unwrap_or_else(|| fail(format!("{name}: no states")));
        let base = states
            .iter()
            .filter_map(|s| s["id"].as_i64())
            .min()
            .unwrap_or_else(|| fail(format!("{name}: no ids")));
        let defaults: Vec<i64> = states
            .iter()
            .filter(|s| s["default"].as_bool().unwrap_or(false))
            .filter_map(|s| s["id"].as_i64())
            .collect();
        if defaults.len() != 1 {
            fail(format!(
                "{name}: expected exactly one default state, got {defaults:?}"
            ));
        }
        let keys: Vec<String> = props.keys().cloned().collect(); // Map is sorted by key
        let value_lists: Vec<Vec<String>> = keys
            .iter()
            .map(|k| {
                props[k]
                    .as_array()
                    .unwrap_or_else(|| fail(format!("{name}: {k} not a list")))
                    .iter()
                    .map(|v| v.as_str().unwrap_or_default().to_string())
                    .collect()
            })
            .collect();
        let combos = cartesian(&value_lists);
        if combos.len() != states.len() {
            fail(format!(
                "{name}: {} combinations but {} states",
                combos.len(),
                states.len()
            ));
        }
        let by_id: BTreeMap<i64, BTreeMap<String, String>> = states
            .iter()
            .map(|s| (s["id"].as_i64().unwrap_or(-1), props_of(&s["properties"])))
            .collect();
        for (i, combo) in combos.iter().enumerate() {
            let sid = base + i as i64;
            let Some(have) = by_id.get(&sid) else {
                fail(format!("{name}: state id {sid} missing"))
            };
            let want: BTreeMap<String, String> =
                keys.iter().cloned().zip(combo.iter().cloned()).collect();
            if *have != want {
                fail(format!(
                    "{name}: state {sid} is {have:?}, computed {want:?}"
                ));
            }
        }
        rows.push(Row {
            base,
            name: name.clone(),
            default: defaults[0],
            keys,
            props,
            count: states.len(),
        });
    }
    rows.sort_by(|a, b| a.base.cmp(&b.base).then_with(|| a.name.cmp(&b.name)));
    let mut expected_next = 0i64;
    let mut lines = Vec::new();
    for r in &rows {
        if r.base != expected_next {
            fail(format!(
                "{}: base id {}, expected {expected_next} (ids not dense)",
                r.name, r.base
            ));
        }
        expected_next = r.base + r.count as i64;
        let mut parts = vec![r.name.clone(), r.base.to_string(), r.default.to_string()];
        for k in &r.keys {
            let vals: Vec<String> = r.props[k]
                .as_array()
                .unwrap()
                .iter()
                .map(|v| v.as_str().unwrap_or_default().to_string())
                .collect();
            for v in &vals {
                if v.contains(',') || v.contains(' ') || v.contains('=') {
                    fail(format!("{}: unsupported character in value {v:?}", r.name));
                }
            }
            parts.push(format!("{k}={}", vals.join(",")));
        }
        lines.push(parts.join(" "));
    }
    write(out, &(lines.join("\n") + "\n"));
    (rows.len(), expected_next)
}

fn cartesian(lists: &[Vec<String>]) -> Vec<Vec<String>> {
    let mut out: Vec<Vec<String>> = vec![Vec::new()];
    for list in lists {
        let mut next = Vec::with_capacity(out.len() * list.len());
        for prefix in &out {
            for v in list {
                let mut row = prefix.clone();
                row.push(v.clone());
                next.push(row);
            }
        }
        out = next;
    }
    out
}

/// Registry names, line number (0-based) = protocol id.
fn gen_registry(regs: &Value, registry: &str, out: &Path) -> usize {
    let entries = regs[registry]["entries"]
        .as_object()
        .unwrap_or_else(|| fail(format!("no registry {registry}")));
    let mut by_id: Vec<(i64, String)> = entries
        .iter()
        .map(|(k, v)| (v["protocol_id"].as_i64().unwrap_or(-1), k.clone()))
        .collect();
    by_id.sort();
    for (i, (pid, name)) in by_id.iter().enumerate() {
        if *pid != i as i64 {
            fail(format!(
                "{registry}: protocol ids not dense at {name} ({pid} != {i})"
            ));
        }
    }
    let names: Vec<&str> = by_id.iter().map(|(_, n)| n.as_str()).collect();
    write(out, &(names.join("\n") + "\n"));
    by_id.len()
}

fn const_name(name: &str) -> String {
    name.split_once(':')
        .map(|(_, n)| n)
        .unwrap_or(name)
        .replace('/', "_")
        .to_uppercase()
}

fn capitalize(s: &str) -> String {
    let mut c = s.chars();
    c.next()
        .map(|f| f.to_ascii_uppercase().to_string() + c.as_str())
        .unwrap_or_default()
}

/// Connection states and directions in `packets.json`, in the order of the generated tables.
const STATES: [&str; 5] = ["handshake", "status", "login", "configuration", "play"];
const DIRECTIONS: [&str; 2] = ["serverbound", "clientbound"];

/// `packets.txt`: `protocol <n>`, `data_version <n>` (the world version, which structure files
/// call `DataVersion`), then `<state> <direction> <id> <name>` per packet, by state, direction
/// and id. Ids must be dense per state and direction.
fn gen_packets(path: &Path, protocol: i64, data_version: i64, out: &Path) -> usize {
    let packets = read_json(path);
    let mut lines = vec![
        format!("protocol {protocol}"),
        format!("data_version {data_version}"),
    ];
    for state in STATES {
        let Some(st) = packets.get(state) else {
            fail(format!("packets.json has no state {state}"))
        };
        for dir in DIRECTIONS {
            let Some(pk) = st.get(dir).and_then(Value::as_object) else {
                continue;
            };
            let mut items: Vec<(i64, &String)> = pk
                .iter()
                .map(|(k, v)| (v["protocol_id"].as_i64().unwrap_or(-1), k))
                .collect();
            items.sort();
            for (i, (id, name)) in items.iter().enumerate() {
                if *id != i as i64 {
                    fail(format!("{state}/{dir}: ids not dense at {name}"));
                }
                if name.contains(char::is_whitespace) {
                    fail(format!("{state}/{dir}: unsupported packet name {name:?}"));
                }
                lines.push(format!("{state} {dir} {id} {name}"));
            }
        }
    }
    write(out, &(lines.join("\n") + "\n"));
    lines.len() - 2
}

/// One bundled version, read back from `data/<name>/packets.txt`.
struct Bundled {
    name: String,
    protocol: i64,
    data_version: i64,
    /// `(state, direction)` -> names in wire id order.
    packets: BTreeMap<(usize, usize), Vec<String>>,
}

fn read_bundled(dir: &Path) -> Bundled {
    let name = dir
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or_else(|| fail(format!("{}: bad directory name", dir.display())))
        .to_string();
    let path = dir.join("packets.txt");
    let src =
        fs::read_to_string(&path).unwrap_or_else(|e| fail(format!("{}: {e}", path.display())));
    let mut lines = src.lines();
    let protocol = lines
        .next()
        .and_then(|l| l.strip_prefix("protocol "))
        .and_then(|p| p.parse().ok())
        .unwrap_or_else(|| fail(format!("{}: no protocol line", path.display())));
    let data_version = lines
        .next()
        .and_then(|l| l.strip_prefix("data_version "))
        .and_then(|p| p.parse().ok())
        .unwrap_or_else(|| fail(format!("{}: no data_version line", path.display())));
    let mut packets: BTreeMap<(usize, usize), Vec<String>> = BTreeMap::new();
    for line in lines.filter(|l| !l.is_empty()) {
        let f: Vec<&str> = line.split(' ').collect();
        let (Some(s), Some(d), [_, _, id, pname]) = (
            STATES.iter().position(|x| Some(x) == f.first()),
            DIRECTIONS.iter().position(|x| Some(x) == f.get(1)),
            f.as_slice(),
        ) else {
            fail(format!("{}: bad line {line:?}", path.display()))
        };
        let list = packets.entry((s, d)).or_default();
        if id.parse::<usize>().ok() != Some(list.len()) {
            fail(format!("{}: ids not dense at {line:?}", path.display()));
        }
        list.push(pname.to_string());
    }
    Bundled {
        name,
        protocol,
        data_version,
        packets,
    }
}

/// Regenerate `src/packet_ids.rs` and `src/supported.rs` from every bundled version.
///
/// Internal packet ids: per state and direction, the oldest bundled version's names in wire
/// order (so internal ids equal that version's wire ids), then each newer version's additions
/// in its wire order. Run `cargo fmt` after.
fn gen_index(crate_dir: &Path) {
    let data = crate_dir.join("data");
    let mut versions: Vec<Bundled> = fs::read_dir(&data)
        .unwrap_or_else(|e| fail(format!("{}: {e}", data.display())))
        .filter_map(Result::ok)
        .filter(|e| e.path().join("packets.txt").is_file())
        .map(|e| read_bundled(&e.path()))
        .collect();
    versions.sort_by_key(|v| v.protocol);
    if versions.is_empty() {
        fail("no bundled versions");
    }
    for w in versions.windows(2) {
        if w[0].protocol == w[1].protocol {
            fail(format!(
                "{} and {} share protocol {}",
                w[0].name, w[1].name, w[0].protocol
            ));
        }
    }
    let oldest = &versions[0];
    let list = versions
        .iter()
        .map(|v| format!("{} (protocol {})", v.name, v.protocol))
        .collect::<Vec<_>>()
        .join(", ");
    let mut src = vec![
        format!(
            "//! Internal packet ids, the union of the packets of every bundled version: {list}."
        ),
        "//!".to_string(),
        format!(
            "//! Per state and direction, ids follow {} (protocol {}), so they equal its wire ids;",
            oldest.name, oldest.protocol
        ),
        "//! packets added by later versions follow. [`crate::version::Version`] maps them to"
            .to_string(),
        "//! each version's wire ids.".to_string(),
        "//!".to_string(),
        "//! Generated by `crates/gendata` from `data/*/packets.txt`. Do not edit.".to_string(),
        String::new(),
    ];
    for (si, state) in STATES.iter().enumerate() {
        src.push(format!("pub mod {state} {{"));
        for (di, dir) in DIRECTIONS.iter().enumerate() {
            let mut names: Vec<&str> = Vec::new();
            for v in &versions {
                for n in v.packets.get(&(si, di)).into_iter().flatten() {
                    if !names.contains(&n.as_str()) {
                        names.push(n);
                    }
                }
            }
            if names.is_empty() {
                continue;
            }
            src.push(format!("    pub mod {dir} {{"));
            src.push(format!(
                "        pub const SPACE: crate::packets::Space = crate::packets::Space::new(crate::packets::State::{}, crate::packets::Direction::{});",
                capitalize(state),
                capitalize(dir)
            ));
            src.push(String::new());
            for (id, name) in names.iter().enumerate() {
                let since: Vec<&str> = versions
                    .iter()
                    .filter(|v| {
                        !v.packets
                            .get(&(si, di))
                            .is_some_and(|l| l.iter().any(|n| n == name))
                    })
                    .map(|v| v.name.as_str())
                    .collect();
                if !since.is_empty() {
                    src.push(format!("        /// Not in {}.", since.join(", ")));
                }
                src.push(format!(
                    "        pub const {}: i32 = 0x{id:02x};",
                    const_name(name)
                ));
            }
            src.push(String::new());
            src.push("        /// Resource names by internal id (`NAMES[id]`).".to_string());
            src.push("        pub const NAMES: &[&str] = &[".to_string());
            for name in &names {
                src.push(format!("            \"{name}\","));
            }
            src.push("        ];".to_string());
            src.push("    }".to_string());
        }
        src.push("}".to_string());
        src.push(String::new());
    }
    write(
        &crate_dir.join("src").join("packet_ids.rs"),
        &src.join("\n"),
    );

    let mut src = vec![
        "//! The bundled versions, oldest first.".to_string(),
        "//!".to_string(),
        "//! Generated by `crates/gendata` from `data/*/packets.txt`. Do not edit.".to_string(),
        String::new(),
        "use crate::version::{Sources, Version};".to_string(),
        String::new(),
    ];
    let ident = |v: &Bundled| format!("V{}", v.name.replace('.', "_"));
    for v in &versions {
        let d = &v.name;
        src.push(format!("/// Java Edition {d} (protocol {}).", v.protocol));
        src.push(format!(
            "pub static {}: Version = Version::new(Sources {{",
            ident(v)
        ));
        src.push(format!("    name: \"{d}\","));
        src.push(format!("    protocol: {},", v.protocol));
        src.push(format!("    data_version: {},", v.data_version));
        for (field, file) in [
            ("packets", "packets.txt"),
            ("blocks", "blocks.txt"),
            ("items", "items.txt"),
            ("entity_types", "entity_types.txt"),
            ("data_components", "data_components.txt"),
            ("lang", "lang_en_us.txt"),
        ] {
            src.push(format!(
                "    {field}: include_str!(\"../data/{d}/{file}\"),"
            ));
        }
        src.push("});".to_string());
        src.push(String::new());
    }
    src.push("/// Every bundled version, oldest first.".to_string());
    src.push(format!(
        "pub static ALL: [&Version; {}] = [{}];",
        versions.len(),
        versions
            .iter()
            .map(|v| format!("&{}", ident(v)))
            .collect::<Vec<_>>()
            .join(", ")
    ));
    write(
        &crate_dir.join("src").join("supported.rs"),
        &(src.join("\n") + "\n"),
    );
}

const LANG_PREFIXES: &[&str] = &[
    "chat.",
    "commands.",
    "command.",
    "multiplayer.",
    "death.",
    "argument.",
    "gameMode.",
    "permissions.",
    "disconnect.",
    "sleep.",
    "block.minecraft.",
    "item.minecraft.",
    "entity.minecraft.",
    "translation.test.",
];

/// `key<TAB>value` translations for the keys the proxy renders.
fn gen_lang(path: &Path, out: &Path) -> usize {
    let lang = read_json(path);
    let lang = lang
        .as_object()
        .unwrap_or_else(|| fail("en_us.json is not an object"));
    let mut rows = Vec::new();
    for (k, v) in lang {
        // serde_json::Map iterates in sorted key order (byte order == code point order, as Python's sorted()).
        if !LANG_PREFIXES.iter().any(|p| k.starts_with(p)) {
            continue;
        }
        if k.contains('\t') || k.contains('\n') {
            fail(format!("unsupported key {k:?}"));
        }
        let v = v
            .as_str()
            .unwrap_or_default()
            .replace('\\', "\\\\")
            .replace('\n', "\\n")
            .replace('\t', "\\t");
        rows.push(format!("{k}\t{v}"));
    }
    write(out, &(rows.join("\n") + "\n"));
    rows.len()
}
