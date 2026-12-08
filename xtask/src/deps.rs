//! Enforces the crate dependency rules from docs/architecture.md.

use anyhow::{Result, bail};
use serde_json::Value;

use crate::cargo;

/// (crate, forbidden dependency, why)
const RULES: &[(&str, &str, &str)] = &[
    (
        "zremote-host",
        "zremote-client",
        "host and client must not depend on each other",
    ),
    (
        "zremote-client",
        "zremote-host",
        "host and client must not depend on each other",
    ),
    (
        "zremote-client",
        "zremote-capture",
        "client must stay portable (iOS reuse)",
    ),
    (
        "zremote-client",
        "zremote-input",
        "client must stay portable (iOS reuse)",
    ),
];

/// Crates that must not pull UI toolkits (only zremote-app knows the UI).
const UI_CRATES: &[&str] = &["eframe", "egui", "glow", "winit"];

pub fn run() -> Result<()> {
    let out = cargo()
        .args(["metadata", "--format-version", "1", "--no-deps"])
        .output()?;
    let meta: Value = serde_json::from_slice(&out.stdout)?;
    let mut errors = Vec::new();

    for pkg in meta["packages"].as_array().into_iter().flatten() {
        let name = pkg["name"].as_str().unwrap_or_default();
        let deps: Vec<&str> = pkg["dependencies"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|d| d["name"].as_str())
            .collect();

        for (krate, forbidden, why) in RULES {
            if name == *krate && deps.contains(forbidden) {
                errors.push(format!("{name} → {forbidden}: {why}"));
            }
        }
        if name.starts_with("zremote-") && name != "zremote-app" {
            for ui in UI_CRATES.iter().filter(|ui| deps.contains(ui)) {
                errors.push(format!(
                    "{name} → {ui}: only zremote-app may use the UI toolkit"
                ));
            }
        }
        if name == "zremote-proto" {
            for d in deps.iter().filter(|d| d.starts_with("zremote-")) {
                errors.push(format!("zremote-proto → {d}: proto is the bottom layer"));
            }
            let has_target_deps = pkg["dependencies"]
                .as_array()
                .into_iter()
                .flatten()
                .any(|d| !d["target"].is_null());
            if has_target_deps {
                errors.push("zremote-proto has OS-specific dependencies".into());
            }
        }
    }

    if errors.is_empty() {
        println!("dependency rules: ok");
        Ok(())
    } else {
        for e in &errors {
            eprintln!("✗ {e}");
        }
        bail!("{} dependency rule(s) broken", errors.len())
    }
}
