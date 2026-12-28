use std::process::Command;

#[test]
fn agent_crates_only_depend_on_their_lower_layers() {
    let output = Command::new(env!("CARGO"))
        .args(["metadata", "--format-version=1", "--locked", "--no-deps"])
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let metadata: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    let defaults = metadata["workspace_default_members"].as_array().unwrap();
    for package in metadata["packages"].as_array().unwrap() {
        let name = package["name"].as_str().unwrap();
        if name == "kodrik" {
            continue;
        }
        assert!(
            defaults.contains(&package["id"]),
            "{name} missing from default tests"
        );
        let allowed: &[&str] = match name {
            "minimal-agent" => &["agent-runtime", "agent-llm", "agent-tools", "agent-core"],
            "agent-protocol" | "agent-core" | "agent-llm" | "agent-realtime" => &[],
            "agent-runtime" => &["agent-core"],
            "live-engine" => &["agent-realtime"],
            "agent-messages" | "agent-tools" => &["agent-protocol"],
            "agent-context" => &["agent-messages"],
            "agent-session" => &["agent-messages", "agent-protocol"],
            _ => panic!("define the dependency boundary for {name}"),
        };
        for dep in package["dependencies"].as_array().unwrap() {
            if dep["kind"] == "dev" {
                continue;
            }
            let target = dep["name"].as_str().unwrap();
            if !dep["path"].is_null() || target.starts_with("agent-") || target == "kodrik" {
                assert!(
                    allowed.contains(&target),
                    "forbidden dependency: {name} -> {target}"
                );
            }
        }
    }
}
