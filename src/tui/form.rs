//! Collect the catalog's supported text, pick-list and file inputs before
//! launching a task. The CLI resolver is still the authority on validity.
use super::clean;
use serde_json::{Value, json};
use std::collections::VecDeque;

struct Field {
    id: Option<String>,
    title: String,
    choices: Vec<String>,
    default: String,
}

pub(super) struct Inputs {
    pub task: String,
    pub text: String,
    pub params: Value,
    fields: VecDeque<Field>,
}

impl Inputs {
    pub fn from_task(task: &Value) -> Option<Self> {
        let mut fields = VecDeque::new();
        for spec in task["inputs"].as_array().into_iter().flatten() {
            let id = spec["id"].as_str()?;
            let choices = spec["options"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|o| {
                    o.as_str()
                        .or_else(|| o["value"].as_str())
                        .map(str::to_owned)
                })
                .collect::<Vec<_>>();
            let default = spec["default"]
                .as_str()
                .map(str::to_owned)
                .or_else(|| choices.first().cloned())
                .unwrap_or_default();
            fields.push_back(Field {
                id: Some(id.to_owned()),
                title: clean(spec["description"].as_str().unwrap_or(id)),
                choices,
                default,
            });
        }
        if task["needs_file"] == true {
            fields.push_back(Field {
                id: None,
                title: "File path · absolute or relative to project".into(),
                choices: Vec::new(),
                default: String::new(),
            });
        }
        Some(Self {
            task: task["name"].as_str()?.to_owned(),
            text: fields.front()?.default.clone(),
            params: json!({"inputs":{}}),
            fields,
        })
    }

    pub fn lines(&self) -> Vec<String> {
        let field = &self.fields[0];
        let mut lines = vec![clean(&self.task), field.title.clone()];
        if !field.choices.is_empty() {
            lines.push(format!("↑↓ choose · {} options", field.choices.len()));
        }
        lines.push(format!("› {}▏", clean(&self.text)));
        lines
    }
    pub fn is_choice(&self) -> bool {
        !self.fields[0].choices.is_empty()
    }
    pub fn cycle(&mut self, delta: isize) {
        let choices = &self.fields[0].choices;
        if choices.is_empty() {
            return;
        }
        let current = choices
            .iter()
            .position(|v| v == &self.text)
            .unwrap_or_default();
        let index = (current as isize + delta).rem_euclid(choices.len() as isize);
        self.text = choices[index as usize].clone();
    }
    pub fn finish_field(&mut self) -> bool {
        if self.fields[0].id.is_none() && self.text.trim().is_empty() {
            return false;
        }
        if let Some(id) = self.fields.pop_front().unwrap().id {
            self.params["inputs"][id] = json!(self.text);
        } else {
            self.params["file"] = json!(self.text);
        }
        if let Some(field) = self.fields.front() {
            self.text = field.default.clone();
            return false;
        }
        true
    }
}
