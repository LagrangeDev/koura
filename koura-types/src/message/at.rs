use std::fmt::{Display, Formatter};

#[derive(Debug, Clone)]
pub struct At {
    pub r#type: AtType,
    pub display: Option<String>,
}

#[derive(Debug, Clone)]
pub enum AtType {
    All,
    Specific(i64, String),
}

impl At {
    pub fn all() -> At {
        Self {
            r#type: AtType::All,
            display: Some(String::from("@全体成员")),
        }
    }

    pub fn specific(uin: i64, uid: String) -> Self {
        Self {
            r#type: AtType::Specific(uin, uid),
            display: None,
        }
    }

    pub fn display(mut self, display: impl Into<String>) -> At {
        self.display = Some(display.into());
        self
    }
}

impl Display for At {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.display.as_deref().unwrap_or(""))
    }
}
