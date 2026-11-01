//! Regenerates the data files bundled into the `bedrock` and `java` crates.
//!
//! ```text
//! gendata bedrock <mojang-blocks.json> <tag> <out blocks.json>
//! gendata java <generated/reports dir> <java crate dir> <en_us.json>
//! ```
//!
//! See `crates/bedrock/data/README.md` and `crates/java/data/README.md` for where the inputs come
//! from. Every check that the former Python generators made is kept: the Java block-state ordering
//! is verified against the report's explicit `states` array, registry and packet ids must be dense,
//! and unknown Bedrock property types are rejected.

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
        Some("java") if args.len() == 4 => java(
            Path::new(&args[1]),
            Path::new(&args[2]),
            Path::new(&args[3]),
        ),
        _ => fail(
            "usage: gendata bedrock <mojang-blocks.json> <tag> <out>\n       gendata java <reports dir> <crate dir> <en_us.json>",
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

fn java(reports: &Path, crate_dir: &Path, lang: &Path) {
    let data = crate_dir.join("data");
    let (nblocks, nstates) = gen_blocks(&reports.join("blocks.json"), &data.join("blocks.txt"));
    let regs = read_json(&reports.join("registries.json"));
    let nitems = gen_registry(&regs, "minecraft:item", &data.join("items.txt"));
    let nentities = gen_registry(
        &regs,
        "minecraft:entity_type",
        &data.join("entity_types.txt"),
    );
    gen_registry(
        &regs,
        "minecraft:data_component_type",
        &data.join("data_components.txt"),
    );
    gen_packet_ids(
        &reports.join("packets.json"),
        &crate_dir.join("src").join("packet_ids.rs"),
    );
    let nlang = gen_lang(lang, &data.join("lang_en_us.txt"));
    println!(
        "blocks={nblocks} states={nstates} items={nitems} entity_types={nentities} lang={nlang}"
    );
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

/// `src/packet_ids.rs`: constants and `NAMES` tables per state and direction. Run `cargo fmt` after.
fn gen_packet_ids(path: &Path, out: &Path) {
    let packets = read_json(path);
    let mut src = vec![
        "//! Packet ids for protocol 777 (Java Edition 26.3).".to_string(),
        "//!".to_string(),
        "//! Generated by `crates/gendata` from the vanilla server's `packets.json` report. Do not edit.".to_string(),
        String::new(),
    ];
    for state in ["handshake", "status", "login", "configuration", "play"] {
        let Some(st) = packets.get(state) else {
            fail(format!("packets.json has no state {state}"))
        };
        src.push(format!("pub mod {state} {{"));
        for dir in ["serverbound", "clientbound"] {
            let Some(pk) = st.get(dir).and_then(Value::as_object) else {
                continue;
            };
            if pk.is_empty() {
                continue;
            }
            let mut items: Vec<(&String, i64)> = pk
                .iter()
                .map(|(k, v)| (k, v["protocol_id"].as_i64().unwrap_or(-1)))
                .collect();
            items.sort_by_key(|(_, id)| *id);
            src.push(format!("    pub mod {dir} {{"));
            for (name, id) in &items {
                src.push(format!(
                    "        pub const {}: i32 = 0x{id:02x};",
                    const_name(name)
                ));
            }
            src.push(String::new());
            src.push("        /// Resource names by id (`NAMES[id]`).".to_string());
            src.push("        pub const NAMES: &[&str] = &[".to_string());
            for (i, (name, id)) in items.iter().enumerate() {
                if *id != i as i64 {
                    fail(format!("{state}/{dir}: ids not dense at {name}"));
                }
                src.push(format!("            \"{name}\","));
            }
            src.push("        ];".to_string());
            src.push("    }".to_string());
        }
        src.push("}".to_string());
        src.push(String::new());
    }
    write(out, &src.join("\n"));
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
