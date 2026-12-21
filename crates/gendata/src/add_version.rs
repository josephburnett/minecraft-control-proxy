//! `gendata add-version <release>`: bundle a Java Edition release in one command.
//!
//! 1. Resolve the release in Mojang's version manifest and fetch its version JSON (SHA-1 checked
//!    against the manifest).
//! 2. Download the server jar into `target/mc-versions/<release>/` (SHA-1 checked against the
//!    version JSON; a verified jar already there is reused).
//! 3. Run the data generator in Docker (`itzg/minecraft-server:java25 --entrypoint java`, as
//!    `crates/java/data/README.md` shows; skipped when the cache has its reports for this jar).
//! 4. Read `version.json` and `en_us.json` out of the jar's inner jar, then do what `gendata java`
//!    does: write `crates/java/data/<release>/`, regenerate `packet_ids.rs` and `supported.rs`,
//!    and rustfmt them.
//! 5. Update the version table and provenance in `crates/java/data/README.md` (an existing
//!    provenance section of the release is left as written).
//! 6. Report the packets added, removed and renamed per state and direction against the newest
//!    version bundled before, and which of them the proxy's code names (those need a check).

use super::{DIRECTIONS, STATES, fail, read_bundled};
use crate::zip::Archive;
use serde_json::Value;
use sha1::{Digest, Sha1};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

const MANIFEST: &str = "https://piston-meta.mojang.com/mc/game/version_manifest_v2.json";
const IMAGE: &str = "itzg/minecraft-server:java25";
/// Server jars are about 64 MB; leave room for growth.
const MAX_JAR: usize = 512 * 1024 * 1024;

/// The repository root (this crate is `crates/gendata`).
fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .unwrap_or_else(|e| fail(format!("repository root: {e}")))
}

fn sha1_hex(data: &[u8]) -> String {
    Sha1::digest(data)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn get(rt: &tokio::runtime::Runtime, url: &str, max: usize) -> Vec<u8> {
    let client = http::Client::new();
    let req = http::Request::get(url)
        .timeout(Duration::from_secs(600))
        .max_body(max);
    rt.block_on(client.send_ok(req))
        .unwrap_or_else(|e| fail(format!("GET {url}: {e}")))
        .body
}

fn get_json(rt: &tokio::runtime::Runtime, url: &str, sha1: Option<&str>) -> Value {
    let body = get(rt, url, 16 * 1024 * 1024);
    if let Some(want) = sha1
        && sha1_hex(&body) != want
    {
        fail(format!(
            "{url}: SHA-1 {} does not match {want}",
            sha1_hex(&body)
        ));
    }
    serde_json::from_slice(&body).unwrap_or_else(|e| fail(format!("{url}: {e}")))
}

fn str_field<'a>(v: &'a Value, path: &[&str], what: &str) -> &'a str {
    let mut cur = v;
    for p in path {
        cur = &cur[*p];
    }
    cur.as_str()
        .unwrap_or_else(|| fail(format!("{what}: no {}", path.join("."))))
}

/// Where the server jar of a release is, per the manifest.
struct Download {
    version_json_url: String,
    jar_url: String,
    jar_sha1: String,
}

fn resolve(rt: &tokio::runtime::Runtime, release: &str) -> Download {
    eprintln!("add-version: looking up {release} in {MANIFEST}");
    let manifest = get_json(rt, MANIFEST, None);
    let versions = manifest["versions"]
        .as_array()
        .unwrap_or_else(|| fail("version manifest has no versions"));
    let Some(entry) = versions.iter().find(|v| v["id"].as_str() == Some(release)) else {
        fail(format!(
            "{release} is not in Mojang's version manifest (latest release {}, latest snapshot {}); \
             pass a version id exactly as the launcher lists it",
            manifest["latest"]["release"].as_str().unwrap_or("?"),
            manifest["latest"]["snapshot"].as_str().unwrap_or("?"),
        ))
    };
    let url = str_field(entry, &["url"], release);
    let version = get_json(rt, url, entry["sha1"].as_str());
    Download {
        version_json_url: url.to_string(),
        jar_url: str_field(&version, &["downloads", "server", "url"], url).to_string(),
        jar_sha1: str_field(&version, &["downloads", "server", "sha1"], url).to_string(),
    }
}

/// The verified server jar in the cache, downloading it when missing or stale.
fn fetch_jar(rt: &tokio::runtime::Runtime, dl: &Download, cache: &Path) -> Vec<u8> {
    let path = cache.join("server.jar");
    if let Ok(jar) = fs::read(&path)
        && sha1_hex(&jar) == dl.jar_sha1
    {
        eprintln!("add-version: using the cached {}", path.display());
        return jar;
    }
    eprintln!("add-version: downloading {}", dl.jar_url);
    let jar = get(rt, &dl.jar_url, MAX_JAR);
    let got = sha1_hex(&jar);
    if got != dl.jar_sha1 {
        fail(format!(
            "{}: SHA-1 {got} does not match {} from the version JSON",
            dl.jar_url, dl.jar_sha1
        ));
    }
    fs::write(&path, &jar).unwrap_or_else(|e| fail(format!("{}: {e}", path.display())));
    jar
}

/// Run the data generator unless the cache already has its reports for this jar.
fn run_generator(cache: &Path, jar_sha1: &str) -> PathBuf {
    let reports = cache.join("generated").join("reports");
    let marker = cache.join("generated").join(".mcbridge-jar-sha1");
    if fs::read_to_string(&marker).ok().as_deref() == Some(jar_sha1)
        && reports.join("packets.json").is_file()
    {
        eprintln!(
            "add-version: using the cached reports in {}",
            reports.display()
        );
        return reports;
    }
    let _ = fs::remove_dir_all(cache.join("generated"));
    let meta = fs::metadata(cache).unwrap_or_else(|e| fail(format!("{}: {e}", cache.display())));
    let user = format!("{}:{}", meta.uid(), meta.gid());
    let volume = format!("{}:/work", cache.display());
    eprintln!("add-version: running the data generator in Docker ({IMAGE}, Java 25)");
    let out = Command::new("docker")
        .args(["run", "--rm", "-u", &user, "-v", &volume, "-w", "/work"])
        .args(["--entrypoint", "java", IMAGE])
        .args([
            "-DbundlerMainClass=net.minecraft.data.Main",
            "-jar",
            "server.jar",
        ])
        .arg("--reports")
        .output()
        .unwrap_or_else(|e| fail(format!("docker: {e} (is Docker installed and running?)")));
    if !out.status.success() || !reports.join("packets.json").is_file() {
        let text = String::from_utf8_lossy(&out.stdout).into_owned()
            + &String::from_utf8_lossy(&out.stderr);
        let tail: Vec<&str> = text.lines().rev().take(30).collect();
        let tail: Vec<&str> = tail.into_iter().rev().collect();
        fail(format!(
            "the data generator failed ({}); last output:\n{}",
            out.status,
            tail.join("\n")
        ));
    }
    fs::write(&marker, jar_sha1).unwrap_or_else(|e| fail(format!("{}: {e}", marker.display())));
    reports
}

/// `version.json` and `en_us.json` from the jar's inner jar
/// (`META-INF/versions/<v>/server-<v>.jar`), written to `<cache>/extracted/`.
fn extract(jar: &[u8], release: &str, cache: &Path) -> (PathBuf, PathBuf, String) {
    let outer = Archive::parse(jar).unwrap_or_else(|e| fail(format!("server.jar: {e}")));
    let inner_name = outer
        .entries
        .iter()
        .map(|e| e.name.as_str())
        .find(|n| {
            n.starts_with("META-INF/versions/")
                && n.rsplit('/')
                    .next()
                    .is_some_and(|f| f.starts_with("server-") && f.ends_with(".jar"))
        })
        .unwrap_or_else(|| fail("server.jar has no META-INF/versions/*/server-*.jar"))
        .to_string();
    let inner = outer
        .read(&inner_name)
        .unwrap_or_else(|e| fail(format!("server.jar: {e}")));
    let inner_zip = Archive::parse(&inner).unwrap_or_else(|e| fail(format!("{inner_name}: {e}")));
    let dir = cache.join("extracted");
    fs::create_dir_all(&dir).unwrap_or_else(|e| fail(format!("{}: {e}", dir.display())));
    let mut out = Vec::new();
    for (entry, file) in [
        ("version.json", "version.json"),
        ("assets/minecraft/lang/en_us.json", "en_us.json"),
    ] {
        let data = inner_zip
            .read(entry)
            .unwrap_or_else(|e| fail(format!("{inner_name}: {e}")));
        let path = dir.join(file);
        fs::write(&path, data).unwrap_or_else(|e| fail(format!("{}: {e}", path.display())));
        out.push(path);
    }
    let version: Value = super::read_json(&out[0]);
    if version["id"].as_str() != Some(release) {
        fail(format!(
            "{inner_name}: version.json says {:?}, not {release}",
            version["id"]
        ));
    }
    (out.remove(0), out.remove(0), inner_name)
}

/// Run rustfmt on the generated sources (the toolchain's, next to the cargo running us).
fn rustfmt(files: &[PathBuf]) {
    let rustfmt = std::env::var_os("CARGO")
        .map(PathBuf::from)
        .map(|c| c.with_file_name("rustfmt"))
        .filter(|p| p.is_file())
        .unwrap_or_else(|| PathBuf::from("rustfmt"));
    let status = Command::new(&rustfmt)
        .args(["--edition", "2024"])
        .args(files)
        .status()
        .unwrap_or_else(|e| fail(format!("{}: {e}", rustfmt.display())));
    if !status.success() {
        fail(format!("rustfmt failed ({status})"));
    }
}

/// Today (UTC) as `YYYY-MM-DD`.
fn today() -> String {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let (y, m, d) = civil_from_days((secs / 86_400) as i64);
    format!("{y:04}-{m:02}-{d:02}")
}

/// Days since 1970-01-01 to a proleptic Gregorian date (Howard Hinnant's algorithm).
fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    let y = yoe + era * 400 + i64::from(m <= 2);
    (y, m, d)
}

/// Add or replace the release's row in the version table, and append a provenance section
/// unless one exists.
fn update_readme(
    readme: &str,
    s: &super::Summary,
    dl: &Download,
    inner_jar: &str,
    version: &Value,
    date: &str,
) -> String {
    let row = format!(
        "| `{n}/` | {n} | {} | {} / {} | {} | {} | {} | {} | {} |",
        s.protocol,
        s.blocks,
        s.states,
        s.items,
        s.entity_types,
        s.data_components,
        s.packets,
        s.lang,
        n = s.name
    );
    let mut lines: Vec<String> = readme.lines().map(str::to_string).collect();
    let prefix = format!("| `{}/` |", s.name);
    if let Some(i) = lines.iter().position(|l| l.starts_with(&prefix)) {
        lines[i] = row;
    } else {
        // After the last row of the table that starts with the `Directory` header.
        let header = lines
            .iter()
            .position(|l| l.starts_with("| Directory |"))
            .unwrap_or_else(|| fail("data/README.md has no version table"));
        let mut end = header;
        while lines.get(end + 1).is_some_and(|l| l.starts_with('|')) {
            end += 1;
        }
        lines.insert(end + 1, row);
    }
    let heading = format!("### {}", s.name);
    if !lines.contains(&heading) {
        let world = version["world_version"]
            .as_i64()
            .map(|w| w.to_string())
            .unwrap_or_else(|| "?".into());
        let built = version["build_time"].as_str().unwrap_or("?");
        let section = [
            heading,
            String::new(),
            format!(
                "- `version.json` in the jar: `protocol_version` {}, `world_version` {world}, build time",
                s.protocol
            ),
            format!("  {built}."),
            format!("- Server jar: {},", dl.jar_url),
            format!(
                "  SHA-1 `{}` (from the {} version JSON,",
                dl.jar_sha1, s.name
            ),
            format!(
                "  {}, listed in `version_manifest_v2.json`).",
                dl.version_json_url
            ),
            format!(
                "- Generated: {date}, with Java 25 (`{IMAGE}` run with `--entrypoint java`) by"
            ),
            format!("  `make add-version V={}`.", s.name),
            format!("- Inputs: as for 26.3, from `{inner_jar}`."),
            String::new(),
        ];
        let at = lines
            .iter()
            .position(|l| l.starts_with("## Regenerating"))
            .unwrap_or(lines.len());
        for (k, l) in section.into_iter().enumerate() {
            lines.insert(at + k, l);
        }
    }
    lines.join("\n") + "\n"
}

/// Packet names in wire order per (state, direction).
type Packets = BTreeMap<(usize, usize), Vec<String>>;

/// How one state and direction changed.
#[derive(Debug, Default, PartialEq)]
struct SpaceDiff {
    added: Vec<String>,
    removed: Vec<String>,
    /// `(old, new)`: a packet gone and a new one at the same wire id.
    renamed: Vec<(String, String)>,
    /// Packets in both whose wire id changed (handled by the id tables; informational).
    renumbered: usize,
}

fn diff(old: &[String], new: &[String]) -> SpaceDiff {
    let old_set: BTreeSet<&String> = old.iter().collect();
    let new_set: BTreeSet<&String> = new.iter().collect();
    let mut d = SpaceDiff::default();
    let mut added: Vec<(usize, &String)> = new
        .iter()
        .enumerate()
        .filter(|(_, n)| !old_set.contains(n))
        .collect();
    for (i, name) in old.iter().enumerate() {
        if new_set.contains(name) {
            if new.iter().position(|n| n == name) != Some(i) {
                d.renumbered += 1;
            }
        } else if let Some(k) = added.iter().position(|(j, _)| *j == i) {
            d.renamed.push((name.clone(), added.remove(k).1.clone()));
        } else {
            d.removed.push(name.clone());
        }
    }
    d.added = added.into_iter().map(|(_, n)| n.clone()).collect();
    d
}

/// Constant names (`SYSTEM_CHAT`) the java crate's code refers to as `...::NAME`, outside the
/// generated files: an over-approximation of the packets it decodes or injects.
fn referenced_constants(src: &Path) -> BTreeSet<String> {
    fn walk(dir: &Path, out: &mut Vec<PathBuf>) {
        for e in fs::read_dir(dir).into_iter().flatten().flatten() {
            let p = e.path();
            if p.is_dir() {
                walk(&p, out);
            } else if p.extension().is_some_and(|x| x == "rs") {
                out.push(p);
            }
        }
    }
    let mut files = Vec::new();
    walk(src, &mut files);
    let mut names = BTreeSet::new();
    for f in files {
        if matches!(
            f.file_name().and_then(|n| n.to_str()),
            Some("packet_ids.rs" | "supported.rs")
        ) {
            continue;
        }
        let text = fs::read_to_string(&f).unwrap_or_default();
        for (i, _) in text.match_indices("::") {
            let rest = &text[i + 2..];
            let n: String = rest
                .chars()
                .take_while(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || *c == '_')
                .collect();
            let next = rest[n.len()..].chars().next();
            if n.len() > 1
                && n.starts_with(|c: char| c.is_ascii_uppercase())
                && !next.is_some_and(|c| c.is_alphanumeric())
            {
                names.insert(n);
            }
        }
    }
    names
}

/// The change report against the previous newest version.
fn report(
    new_name: &str,
    new: &Packets,
    prev: Option<(&str, i64, &Packets)>,
    used: &BTreeSet<String>,
) -> String {
    let mut out = String::new();
    let Some((prev_name, prev_protocol, old)) = prev else {
        out.push_str("No other version is bundled, so there is nothing to compare against.\n");
        return out;
    };
    out.push_str(&format!(
        "Packets of {new_name} against {prev_name} (protocol {prev_protocol}):\n"
    ));
    let mut checks = Vec::new();
    let mut unchanged = Vec::new();
    for (si, state) in STATES.iter().enumerate() {
        for (di, dir) in DIRECTIONS.iter().enumerate() {
            let empty = Vec::new();
            let (o, n) = (
                old.get(&(si, di)).unwrap_or(&empty),
                new.get(&(si, di)).unwrap_or(&empty),
            );
            if o.is_empty() && n.is_empty() {
                continue;
            }
            let d = diff(o, n);
            let space = format!("{state} {dir}");
            if d == SpaceDiff::default() {
                unchanged.push(space);
                continue;
            }
            let short = |n: &str| n.strip_prefix("minecraft:").unwrap_or(n).to_string();
            let mut parts = Vec::new();
            if !d.added.is_empty() {
                let l: Vec<String> = d.added.iter().map(|n| short(n)).collect();
                parts.push(format!("added {}", l.join(", ")));
            }
            if !d.removed.is_empty() {
                let l: Vec<String> = d.removed.iter().map(|n| short(n)).collect();
                parts.push(format!("removed {}", l.join(", ")));
            }
            if !d.renamed.is_empty() {
                let l: Vec<String> = d
                    .renamed
                    .iter()
                    .map(|(a, b)| format!("{} -> {}", short(a), short(b)))
                    .collect();
                parts.push(format!("renamed {}", l.join(", ")));
            }
            if d.renumbered > 0 {
                parts.push(format!("{} renumbered", d.renumbered));
            }
            out.push_str(&format!("  {space}: {}\n", parts.join("; ")));
            let is_used = |n: &str| used.contains(&super::const_name(n));
            for n in &d.removed {
                if is_used(n) {
                    checks.push(format!("{space} {} (removed)", short(n)));
                }
            }
            for (a, b) in &d.renamed {
                if is_used(a) {
                    checks.push(format!("{space} {} (renamed to {})", short(a), short(b)));
                }
            }
        }
    }
    if !unchanged.is_empty() {
        out.push_str(&format!("  unchanged: {}\n", unchanged.join(", ")));
    }
    if checks.is_empty() {
        out.push_str(
            "None of the removed or renamed packets is one the proxy decodes or injects.\n",
        );
    } else {
        out.push_str(
            "NEEDS A CODE CHECK: the proxy decodes or injects these, and they are gone in the new version:\n",
        );
        for c in checks {
            out.push_str(&format!("  {c}\n"));
        }
    }
    out.push_str(
        "Renumbered packets need nothing (the id tables are generated). Field layouts are not \
         compared: run live_observe_direct against a server of this version (crates/java/data/README.md).\n",
    );
    out
}

pub fn run(release: &str) {
    if release.is_empty()
        || !release
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '.')
    {
        fail(format!(
            "unsupported version name {release:?} (releases look like 26.5 or 26.4.1)"
        ));
    }
    let root = root();
    let crate_dir = root.join("crates/java");
    let data = crate_dir.join("data");
    // The newest bundled version other than this one, to compare against.
    let mut bundled: Vec<super::Bundled> = fs::read_dir(&data)
        .unwrap_or_else(|e| fail(format!("{}: {e}", data.display())))
        .flatten()
        .filter(|e| e.path().join("packets.txt").is_file())
        .map(|e| read_bundled(&e.path()))
        .filter(|b| b.name != release)
        .collect();
    bundled.sort_by_key(|b| b.protocol);
    let prev = bundled.pop();

    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap_or_else(|e| fail(format!("tokio: {e}")));
    let dl = resolve(&rt, release);
    let cache = root.join("target/mc-versions").join(release);
    fs::create_dir_all(&cache).unwrap_or_else(|e| fail(format!("{}: {e}", cache.display())));
    let jar = fetch_jar(&rt, &dl, &cache);
    let reports = run_generator(&cache, &dl.jar_sha1);
    let (version_json, lang, inner_jar) = extract(&jar, release, &cache);
    drop(jar);

    let summary = super::java(&reports, &version_json, &lang, &crate_dir);
    summary.print();
    rustfmt(&[
        crate_dir.join("src/packet_ids.rs"),
        crate_dir.join("src/supported.rs"),
    ]);
    let readme_path = data.join("README.md");
    let readme = fs::read_to_string(&readme_path)
        .unwrap_or_else(|e| fail(format!("{}: {e}", readme_path.display())));
    let version = super::read_json(&version_json);
    let updated = update_readme(&readme, &summary, &dl, &inner_jar, &version, &today());
    if updated != readme {
        super::write(&readme_path, &updated);
    }

    let new = read_bundled(&data.join(release));
    let used = referenced_constants(&crate_dir.join("src"));
    println!();
    print!(
        "{}",
        report(
            &format!("{release} (protocol {})", new.protocol),
            &new.packets,
            prev.as_ref()
                .map(|p| (p.name.as_str(), p.protocol, &p.packets)),
            &used,
        )
    );
    println!(
        "\nWritten: crates/java/data/{release}/, crates/java/src/packet_ids.rs, \
         crates/java/src/supported.rs, crates/java/data/README.md. Next: make test (tests that \
         name the bundled versions may need the new one), then commit."
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(l: &[&str]) -> Vec<String> {
        l.iter().map(|s| format!("minecraft:{s}")).collect()
    }

    #[test]
    fn diff_finds_added_removed_renamed_and_renumbered() {
        let old = names(&["a", "hello", "b", "c", "gone"]);
        let new = names(&["a", "key", "new", "b", "c"]);
        let d = diff(&old, &new);
        assert_eq!(
            d.renamed,
            [("minecraft:hello".into(), "minecraft:key".into())]
        );
        assert_eq!(d.added, names(&["new"]));
        assert_eq!(d.removed, names(&["gone"]));
        assert_eq!(d.renumbered, 2);
        assert_eq!(diff(&old, &old), SpaceDiff::default());
    }

    #[test]
    fn report_flags_packets_the_code_uses() {
        let mut old = Packets::new();
        let mut new = Packets::new();
        old.insert((2, 1), names(&["login_disconnect", "hello"]));
        new.insert((2, 1), names(&["login_disconnect", "key"]));
        old.insert((4, 1), names(&["x", "unused_thing"]));
        new.insert((4, 1), names(&["x"]));
        let used: BTreeSet<String> = ["HELLO".to_string()].into();
        let r = report(
            "27.1 (protocol 800)",
            &new,
            Some(("26.4.1", 779, &old)),
            &used,
        );
        assert!(r.contains("login clientbound: renamed hello -> key"), "{r}");
        assert!(r.contains("play clientbound: removed unused_thing"), "{r}");
        assert!(r.contains("NEEDS A CODE CHECK"), "{r}");
        assert!(
            r.contains("login clientbound hello (renamed to key)"),
            "{r}"
        );
        assert!(!r.contains("unused_thing (removed)"), "{r}");
        let r = report("x", &old, Some(("y", 1, &old)), &used);
        assert!(r.contains("None of the removed or renamed"), "{r}");
    }

    #[test]
    fn referenced_constants_scan_the_java_crate() {
        let used = referenced_constants(&root().join("crates/java/src"));
        assert!(used.contains("SYSTEM_CHAT"));
        assert!(used.contains("LOGIN_FINISHED"));
        assert!(!used.contains("SPACE_UNUSED_NAME"));
    }

    #[test]
    fn dates() {
        assert_eq!(civil_from_days(0), (1970, 1, 1));
        assert_eq!(civil_from_days(20_807), (2026, 12, 20));
        assert_eq!(civil_from_days(-1), (1969, 12, 31));
    }

    #[test]
    fn readme_rows_are_replaced_or_appended() {
        let readme = "| Directory | V |\n|---|---|\n| `26.3/` | old |\n\n## Provenance\n\n### 26.3\n\n- x\n\n## Regenerating, or adding a version\n";
        let s = crate::Summary {
            name: "26.3".into(),
            protocol: 777,
            blocks: 1,
            states: 2,
            items: 3,
            entity_types: 4,
            data_components: 5,
            packets: 6,
            lang: 7,
        };
        let dl = Download {
            version_json_url: "https://v".into(),
            jar_url: "https://j".into(),
            jar_sha1: "abc".into(),
        };
        let v = serde_json::json!({"world_version": 1, "build_time": "t"});
        let out = update_readme(readme, &s, &dl, "inner", &v, "2026-12-20");
        assert!(out.contains("| `26.3/` | 26.3 | 777 | 1 / 2 | 3 | 4 | 5 | 6 | 7 |\n\n"));
        assert_eq!(
            out.matches("### 26.3").count(),
            1,
            "existing provenance kept"
        );
        let s = crate::Summary {
            name: "26.5".into(),
            ..s
        };
        let out = update_readme(&out, &s, &dl, "inner", &v, "2026-12-20");
        assert!(out.contains("7 |\n| `26.5/` | 26.5 | 777"), "{out}");
        assert!(out.contains("### 26.5\n\n- `version.json`"), "{out}");
        assert!(out.contains("`make add-version V=26.5`.\n- Inputs: as for 26.3, from `inner`.\n\n## Regenerating"), "{out}");
    }
}
