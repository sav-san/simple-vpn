//! Local user choices. Never infer permission from a provider's label or address.
use serde_json::Value;
use std::collections::HashMap;

#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
pub enum Priority {
    Favorite,
    #[default]
    Normal,
    Blocked,
}

pub type Priorities = HashMap<String, Priority>;

impl Priority {
    pub fn parse(value: &Value) -> Result<Self, &'static str> {
        match value.as_str() {
            Some("favorite") => Ok(Self::Favorite),
            Some("normal") => Ok(Self::Normal),
            Some("blocked") => Ok(Self::Blocked),
            _ => Err("Неверный приоритет сервера."),
        }
    }

    pub fn of(server: &Value) -> Self {
        Self::parse(&server["priority"]).unwrap_or_default()
    }

    pub fn key(self) -> &'static str {
        match self {
            Self::Favorite => "favorite",
            Self::Normal => "normal",
            Self::Blocked => "blocked",
        }
    }
}
