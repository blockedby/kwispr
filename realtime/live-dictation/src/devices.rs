//! Microphones the sound server knows, with their human descriptions.

use std::process::{Command, Stdio};

use serde::Deserialize;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Device {
    pub name: String,
    pub description: String,
}

#[derive(Deserialize)]
struct Source {
    name: String,
    #[serde(default)]
    description: String,
    #[serde(default)]
    properties: std::collections::HashMap<String, serde_json::Value>,
}

/// The monitors of the outputs are not microphones.
fn parse(json: &[u8]) -> Result<Vec<Device>, serde_json::Error> {
    let sources: Vec<Source> = serde_json::from_slice(json)?;
    Ok(sources
        .into_iter()
        .filter(|s| {
            !s.name.ends_with(".monitor")
                && s.properties.get("device.class").and_then(|v| v.as_str()) != Some("monitor")
        })
        .map(|s| Device {
            description: if s.description.is_empty() {
                s.name.clone()
            } else {
                s.description
            },
            name: s.name,
        })
        .collect())
}

/// Blocks for as long as `pactl` does.
pub fn list() -> Result<Vec<Device>, String> {
    let output = Command::new("pactl")
        .args(["--format=json", "list", "sources"])
        // Some locales put decimal commas into the JSON.
        .env("LC_NUMERIC", "C")
        .stderr(Stdio::null())
        .output()
        .map_err(|e| format!("pactl: {e}"))?;
    if !output.status.success() {
        return Err(format!("pactl: {}", output.status));
    }
    parse(&output.stdout).map_err(|e| format!("pactl: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn monitors_are_left_out() {
        let json = r#"[
            {"name":"alsa_input.usb","description":"USB Mic","properties":{"device.class":"sound"}},
            {"name":"alsa_output.hdmi.monitor","description":"Monitor of HDMI"},
            {"name":"odd","description":"x","properties":{"device.class":"monitor"}},
            {"name":"virtual"}
        ]"#;
        let names: Vec<_> = parse(json.as_bytes())
            .unwrap()
            .into_iter()
            .map(|d| (d.name, d.description))
            .collect();
        assert_eq!(
            names,
            [
                ("alsa_input.usb".to_string(), "USB Mic".to_string()),
                ("virtual".to_string(), "virtual".to_string())
            ]
        );
    }
}
