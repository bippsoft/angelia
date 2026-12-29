//! The harnesses a daemon offers, which `harness/list` reports under
//! ADR 0060.
//!
//! A harness is one agent the daemon can run, such as Claude Code or Codex.
//! For each one the daemon reports whether it is ready, the models the
//! harness lists, the thinking levels each model advertises, and the modes
//! the harness takes. The composer shows a control only when the harness
//! reports it, and a client sends `model`, `thinking` or `mode` in
//! `turn/start` only to a daemon that reported them.
//!
//! Angelia defines no models and no thinking levels of its own. Each id is
//! the harness's own, and a client sends it back unchanged.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::session::Mode;

/// The params of `harness/list`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct HarnessListParams {}

/// The result of `harness/list`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct HarnessListResult {
    /// Every harness the daemon offers, ready or not.
    pub harnesses: Vec<Harness>,
}

/// One agent the daemon can run.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Harness {
    /// The agent name the first `turn/start` of a task names, such as
    /// `claude` or `codex`.
    pub agent: String,
    /// The name the client shows, such as `Codex`.
    pub name: String,
    /// Whether the daemon can start the harness and read what it offers.
    pub ready: bool,
    /// Why the harness is not ready, present only when `ready` is false.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// The models `turn/start` takes as `model`, in the harness's order.
    /// Empty when the harness takes no `model`.
    #[serde(default)]
    pub models: Vec<HarnessModel>,
    /// The values `turn/start` takes as `mode`. Empty when the harness takes
    /// no `mode`, and the agent then runs in its default approval mode.
    #[serde(default)]
    pub modes: Vec<Mode>,
}

/// A model a harness lists.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct HarnessModel {
    /// The harness's id for the model, which `turn/start` takes as `model`
    /// and `thread/read` reports as the model of a turn.
    pub id: String,
    /// The name the client shows.
    pub name: String,
    /// What the harness says about the model.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// Whether the harness runs this model when a task names none.
    #[serde(default)]
    pub default: bool,
    /// Whether the harness hides the model from its own picker. The composer
    /// leaves a hidden model out unless the user chose it.
    #[serde(default)]
    pub hidden: bool,
    /// The thinking levels the model advertises, which `turn/start` takes
    /// as `thinking`. Empty when the model advertises none, and the
    /// composer then shows no thinking control.
    #[serde(default)]
    pub levels: Vec<ThinkingLevel>,
    /// The id of the level the model uses when a turn names none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_level: Option<String>,
}

/// A thinking or reasoning level a model advertises.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ThinkingLevel {
    /// The harness's id for the level.
    pub id: String,
    /// The name the client shows.
    pub name: String,
    /// What the harness says about the level.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn a_harness_without_controls_reports_empty_lists() {
        let harness = Harness {
            agent: "claude".into(),
            name: "Claude Code".into(),
            ready: false,
            error: Some("no binary".into()),
            models: Vec::new(),
            modes: Vec::new(),
        };
        assert_eq!(
            serde_json::to_value(&harness).unwrap(),
            json!({"agent": "claude", "name": "Claude Code", "ready": false, "error": "no binary", "models": [], "modes": []})
        );
        let read: Harness = serde_json::from_value(
            json!({"agent": "claude", "name": "Claude Code", "ready": true}),
        )
        .unwrap();
        assert!(read.models.is_empty() && read.modes.is_empty());
    }

    #[test]
    fn a_model_names_its_levels_and_its_default() {
        let model = HarnessModel {
            id: "gpt-5.5-codex".into(),
            name: "GPT-5.5 Codex".into(),
            description: None,
            default: true,
            hidden: false,
            levels: vec![ThinkingLevel {
                id: "high".into(),
                name: "high".into(),
                description: Some("Deeper reasoning".into()),
            }],
            default_level: Some("high".into()),
        };
        assert_eq!(
            serde_json::to_value(&model).unwrap(),
            json!({"id": "gpt-5.5-codex", "name": "GPT-5.5 Codex", "default": true, "hidden": false,
                "levels": [{"id": "high", "name": "high", "description": "Deeper reasoning"}], "default_level": "high"})
        );
        assert_eq!(serde_json::to_value(Mode::Plan).unwrap(), json!("plan"));
    }
}
