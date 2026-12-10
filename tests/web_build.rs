use std::{fs, process::Command};

#[test]
fn web_assets_must_exist_before_building_a_deployable_binary() {
    let temp = tempfile::tempdir().unwrap();
    let script = temp
        .path()
        .join(format!("build-script{}", std::env::consts::EXE_SUFFIX));
    assert!(
        Command::new("rustc")
            .arg("--edition=2024")
            .arg(concat!(env!("CARGO_MANIFEST_DIR"), "/build.rs"))
            .arg("-o")
            .arg(&script)
            .status()
            .unwrap()
            .success()
    );
    let out = temp.path().join("out");
    fs::create_dir(&out).unwrap();
    let run = || {
        Command::new(&script)
            .current_dir(temp.path())
            .env("OUT_DIR", &out)
            .output()
            .unwrap()
    };
    let missing = run();
    assert!(
        !missing.status.success(),
        "missing frontend must fail the build, not gateway startup"
    );
    assert!(String::from_utf8_lossy(&missing.stderr).contains("npm run build --prefix web"));
    fs::create_dir_all(temp.path().join("web/dist/assets")).unwrap();
    assert!(!run().status.success(), "an empty dist must also fail");
    fs::write(temp.path().join("web/dist/index.html"), "<html>chat</html>").unwrap();
    fs::write(
        temp.path().join("web/dist/assets/app.js"),
        "console.log('chat')",
    )
    .unwrap();
    let skills = temp.path().join("skills/example");
    fs::create_dir_all(skills.join("resources")).unwrap();
    fs::create_dir(skills.join("empty")).unwrap();
    fs::write(skills.join("resources/data.bin"), [0, 255]).unwrap();
    fs::write(skills.join("SKILL.md"), "example").unwrap();

    let generate = || {
        let output = run();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        ["chat-assets.rs", "bundled-skills.rs"].map(|name| fs::read(out.join(name)).unwrap())
    };
    let tables = generate();
    assert_eq!(tables, generate());

    #[cfg(unix)]
    {
        let link = skills.join("linked.md");
        std::os::unix::fs::symlink("SKILL.md", &link).unwrap();
        let output = run();
        assert!(!output.status.success());
        assert!(String::from_utf8_lossy(&output.stderr).contains("must not contain symlinks"));
        fs::remove_file(link).unwrap();
        let original = temp.path().join("skills");
        let relocated = temp.path().join("relocated-skills");
        fs::rename(&original, &relocated).unwrap();
        std::os::unix::fs::symlink(&relocated, &original).unwrap();
        let output = run();
        assert!(!output.status.success());
        assert!(
            String::from_utf8_lossy(&output.stderr)
                .contains("skills root must be a regular directory")
        );
        fs::remove_file(&original).unwrap();
        fs::rename(relocated, original).unwrap();
        assert_eq!(tables, generate());
    }

    let probe = out.join("probe.rs");
    fs::write(
        &probe,
        r#"
include!("chat-assets.rs");
include!("bundled-skills.rs");
fn main() {
    assert_eq!(ASSETS, &[
        ("assets/app.js", &b"console.log('chat')"[..]),
        ("index.html", &b"<html>chat</html>"[..]),
    ]);
    assert_eq!(BUNDLED, &[
        ("example/SKILL.md", &b"example"[..]),
        ("example/resources/data.bin", &[0, 255][..]),
    ]);
    assert_eq!(BUNDLED_DIRS, &["example", "example/empty", "example/resources"]);
}
"#,
    )
    .unwrap();
    let executable = out.join(format!("probe{}", std::env::consts::EXE_SUFFIX));
    let compiled = Command::new("rustc")
        .env("CARGO_MANIFEST_DIR", temp.path())
        .arg(&probe)
        .arg("-o")
        .arg(&executable)
        .output()
        .unwrap();
    assert!(
        compiled.status.success(),
        "{}",
        String::from_utf8_lossy(&compiled.stderr)
    );

    fs::remove_file(temp.path().join("web/dist/assets/app.js")).unwrap();
    fs::remove_dir_all(skills).unwrap();
    let updated = generate();
    assert!(!String::from_utf8_lossy(&updated[0]).contains("assets/app.js"));
    assert!(!String::from_utf8_lossy(&updated[1]).contains("example"));
    assert!(!out.join("chat-assets/assets/app.js").exists());
    // The previously compiled probe still has the original files embedded.
    assert!(Command::new(executable).status().unwrap().success());
}
