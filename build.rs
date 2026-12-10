use std::{
    fmt::Write as _,
    fs,
    path::{Path, PathBuf},
};

fn main() {
    println!("cargo:rerun-if-changed=skills");
    println!("cargo:rerun-if-changed=web/dist");
    let web = Path::new("web/dist");
    assert!(
        web.join("index.html")
            .symlink_metadata()
            .is_ok_and(|m| m.is_file()),
        "Web chat assets are missing. Run npm ci --prefix web && npm run build --prefix web before building Kodrik."
    );
    let out = PathBuf::from(std::env::var_os("OUT_DIR").unwrap());
    let staged = out.join("chat-assets");
    if staged.exists() {
        fs::remove_dir_all(&staged).unwrap();
    }
    fs::create_dir_all(&staged).unwrap();
    let (files, _) = collect(web, Some(&staged));
    fs::write(
        out.join("chat-assets.rs"),
        table("ASSETS", &files, "\"chat-assets/\""),
    )
    .unwrap();

    let skills = Path::new("skills");
    assert!(
        skills.symlink_metadata().is_ok_and(|m| m.is_dir()),
        "Built-in skills root must be a regular directory"
    );
    let (files, dirs) = collect(skills, None);
    let mut bundled = table(
        "BUNDLED",
        &files,
        "env!(\"CARGO_MANIFEST_DIR\"), \"/skills/\"",
    );
    writeln!(bundled, "static BUNDLED_DIRS: &[&str] = &{dirs:?};").unwrap();
    fs::write(out.join("bundled-skills.rs"), bundled).unwrap();
}

fn table(name: &str, files: &[String], include_prefix: &str) -> String {
    let mut table = format!("static {name}: &[(&str, &[u8])] = &[\n");
    for path in files {
        writeln!(
            table,
            "    ({path:?}, include_bytes!(concat!({include_prefix}, {path:?}))),"
        )
        .unwrap();
    }
    table.push_str("];\n");
    table
}

fn collect(root: &Path, staged: Option<&Path>) -> (Vec<String>, Vec<String>) {
    fn walk(
        source: &Path,
        staged: Option<&Path>,
        prefix: &str,
        files: &mut Vec<String>,
        dirs: &mut Vec<String>,
    ) {
        for entry in fs::read_dir(source).unwrap() {
            let entry = entry.unwrap();
            let kind = entry.file_type().unwrap();
            // Web staging has always skipped links. Fail rather than silently
            // shipping an incomplete skill bundle or embedding files outside it.
            assert!(
                staged.is_some() || !kind.is_symlink(),
                "Built-in skill bundles must not contain symlinks: {:?}",
                entry.path()
            );
            if !kind.is_dir() && !kind.is_file() {
                continue;
            }
            let name = entry.file_name();
            let name = name.to_str().expect("Bundle paths must be UTF-8");
            assert!(
                staged.is_some() || !name.contains(['\\', ':']),
                "Non-portable bundle name: {name:?}"
            );
            let path = format!("{prefix}{name}");
            if kind.is_dir() {
                if let Some(staged) = staged {
                    fs::create_dir_all(staged.join(&path)).unwrap();
                }
                walk(&entry.path(), staged, &format!("{path}/"), files, dirs);
                dirs.push(path);
            } else {
                if let Some(staged) = staged {
                    fs::copy(entry.path(), staged.join(&path)).unwrap();
                }
                files.push(path);
            }
        }
    }
    let (mut files, mut dirs) = (Vec::new(), Vec::new());
    walk(root, staged, "", &mut files, &mut dirs);
    files.sort_unstable();
    dirs.sort_unstable();
    (files, dirs)
}
