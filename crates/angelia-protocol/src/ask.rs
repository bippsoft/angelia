//! Questions an agent asks the user, which the chat surface of ADR 0026
//! renders as an inline form with the agent's recommended answer preselected.
//!
//! The daemon sends an `ask/request` with [`AskParams`] and waits for the
//! [`AskResponse`]. The thread records the questions and the answers in an
//! [`AskForm`](crate::session::AskForm) item.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::session::{ItemId, TurnId};

/// The params of `ask/request`, sent from the daemon to the client.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct AskParams {
    /// The turn the agent is in.
    pub turn: TurnId,
    /// The ask form item that records this request in the thread.
    pub item: ItemId,
    /// The questions in the agent's order.
    pub questions: Vec<Question>,
}

/// One question of an ask form.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Question {
    /// The id an [`Answer`] names, unique within the form.
    pub id: String,
    /// A short label for the question, when the agent gives one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub header: Option<String>,
    /// The question.
    pub text: String,
    /// The answers on offer, in the agent's order.
    #[serde(default)]
    pub choices: Vec<Choice>,
    /// Whether the user may pick more than one choice.
    #[serde(default)]
    pub multiple: bool,
    /// The ids of the choices the agent recommends, which the form
    /// preselects.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub recommended: Vec<String>,
    /// Whether the user may answer in their own words.
    #[serde(default)]
    pub free_text: bool,
}

/// One answer on offer for a [`Question`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Choice {
    /// The id an [`Answer`] names, unique within the question.
    pub id: String,
    /// The label the form shows.
    pub label: String,
    /// What choosing it means, when the agent says.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
}

/// The result of `ask/request`, sent from the client to the daemon.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct AskResponse {
    /// One answer for each question the user answered.
    pub answers: Vec<Answer>,
}

/// The user's answer to one [`Question`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Answer {
    /// The [`Question::id`] answered.
    pub question: String,
    /// The [`Choice::id`] values picked.
    #[serde(default)]
    pub choices: Vec<String>,
    /// The user's own words, when the question allows them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn request_and_response_round_trip() {
        let request = AskParams {
            turn: "tu-1".into(),
            item: "it-3".into(),
            questions: vec![Question {
                id: "q1".into(),
                header: None,
                text: "Name the branch?".into(),
                choices: Vec::new(),
                multiple: false,
                recommended: Vec::new(),
                free_text: true,
            }],
        };
        let wire = json!({
            "turn": "tu-1",
            "item": "it-3",
            "questions": [{"id": "q1", "text": "Name the branch?", "choices": [], "multiple": false, "free_text": true}],
        });
        assert_eq!(serde_json::to_value(&request).unwrap(), wire);
        assert_eq!(serde_json::from_value::<AskParams>(wire).unwrap(), request);

        let response = AskResponse {
            answers: vec![Answer {
                question: "q1".into(),
                choices: Vec::new(),
                text: Some("fix-imports".into()),
            }],
        };
        let wire = json!({"answers": [{"question": "q1", "choices": [], "text": "fix-imports"}]});
        assert_eq!(serde_json::to_value(&response).unwrap(), wire);
        assert_eq!(
            serde_json::from_value::<AskResponse>(wire).unwrap(),
            response
        );
    }

    #[test]
    fn omitted_members_take_defaults_and_unknown_members_are_ignored() {
        let question: Question =
            serde_json::from_value(json!({"id": "q1", "text": "Proceed?", "later": 1})).unwrap();
        assert!(question.choices.is_empty() && question.recommended.is_empty());
        assert!(!question.multiple && !question.free_text);
        let answer: Answer = serde_json::from_value(json!({"question": "q1"})).unwrap();
        assert!(answer.choices.is_empty() && answer.text.is_none());
    }
}
