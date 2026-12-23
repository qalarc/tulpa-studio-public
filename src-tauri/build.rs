// v0.4.17: version discipline — tauri.conf.json's version is AUTO-SYNCED
// from the newest heading in docs/CHANGELOG.md at build time, so the window
// title (which reads package_info → conf version) always answers "am I on
// the latest build?" without a human remembering to bump anything.
//
// v0.4.54: the CHANGELOG is the single source of truth. Cargo.toml's version
// cannot be rewritten from here for the running build, so when the two
// disagree the build says so instead of shipping two different numbers.
fn main() {
    sync_version_from_changelog();
    tauri_build::build();
}

fn sync_version_from_changelog() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
    let changelog = std::fs::read_to_string(root.join("docs/CHANGELOG.md")).unwrap_or_default();
    let latest = changelog
        .lines()
        .find_map(|l| {
            l.trim()
                .strip_prefix("## v")
                .map(|r| r.split_whitespace().next().unwrap_or("").to_string())
        })
        .unwrap_or_default();
    if latest.is_empty() {
        println!("cargo:warning=CHANGELOG has no '## vX.Y.Z' heading — version left untouched");
        return;
    }
    let conf_path = root.join("src-tauri/tauri.conf.json");
    let conf = std::fs::read_to_string(&conf_path).unwrap_or_default();
    if let Some(pos) = conf.find("\"version\":") {
        let rest = &conf[pos + 10..];
        if let Some(a) = rest.find('"') {
            let vstart = pos + 10 + a;
            if let Some(b) = rest[a + 1..].find('"') {
                let vend = vstart + 1 + b;
                let current = &conf[vstart + 1..vend];
                if current != latest {
                    let patched = format!("{}{}{}", &conf[..vstart + 1], latest, &conf[vend..]);
                    std::fs::write(&conf_path, patched).expect("write tauri.conf.json");
                    println!("cargo:warning=version auto-synced {current} -> {latest} (from CHANGELOG)");
                }
            }
        }
    }
    if env!("CARGO_PKG_VERSION") != latest {
        println!(
            "cargo:warning=Cargo.toml version {} differs from the CHANGELOG's {latest} — \
             bump [package] version to match (the CHANGELOG is the source of truth)",
            env!("CARGO_PKG_VERSION")
        );
    }
    println!("cargo:rerun-if-changed=docs/CHANGELOG.md");
}
