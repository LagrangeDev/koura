use std::fmt::{Display, Formatter};

/// 小黄脸表情
#[derive(Debug, Clone)]
pub struct QFace {
    pub face_id: u32,
    pub display: Option<String>,
}

impl QFace {
    pub fn new(face_id: u32) -> Self {
        Self {
            face_id,
            display: None,
        }
    }
}

impl Display for QFace {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        write!(f, "[face: {}]", self.face_id)
    }
}

/// 超级表情
#[derive(Debug, Clone)]
pub struct SuperFace {
    pub face_id: u32,
    /// 猜拳和掷骰子的值
    pub result_id: Option<String>,
    pub sticker_type: Option<i32>,
    pub display: Option<String>,
}

/// 猜拳
#[repr(u32)]
#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub enum Roshambo {
    /// 布
    Paper = 1,
    /// 剪刀
    Scissors = 2,
    /// 石头
    Rock = 3,
}

impl SuperFace {
    pub fn new(face_id: u32) -> Self {
        Self {
            face_id,
            sticker_type: Some(1),
            result_id: None,
            display: None,
        }
    }

    /// 掷骰子
    pub fn dice(value: u32) -> Self {
        let value = if (1..=6).contains(&value) {
            value
        } else {
            rand::random_range(1..=6)
        };
        Self {
            face_id: 358,
            sticker_type: Some(2),
            result_id: Some(value.to_string()),
            display: None,
        }
    }

    /// 猜拳
    pub fn roshambo(roshambo: Roshambo) -> Self {
        Self {
            face_id: 359,
            sticker_type: Some(2),
            result_id: Some((roshambo as u32).to_string()),
            display: None,
        }
    }
}

impl Display for SuperFace {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        write!(f, "[superface: {}]", self.face_id)
    }
}
