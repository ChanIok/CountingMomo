use serde::{Deserialize, Serialize};
use std::fmt::Display;

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MessageArgument {
    pub value: String,
    pub is_key: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Message {
    pub key: String,
    pub args: Vec<MessageArgument>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Error {
    pub message: Message,
    pub detail: String,
    pub related: Vec<Error>,
}

impl Error {
    pub fn is_empty(&self) -> bool {
        self.message.key.is_empty()
    }
}

pub fn text_key(key: impl Into<String>) -> MessageArgument {
    MessageArgument {
        value: key.into(),
        is_key: true,
    }
}

pub fn arg(value: impl Display) -> MessageArgument {
    MessageArgument {
        value: value.to_string(),
        is_key: false,
    }
}

pub fn message(key: impl Into<String>) -> Message {
    Message {
        key: key.into(),
        args: Vec::new(),
    }
}

pub fn message_with(key: impl Into<String>, args: Vec<MessageArgument>) -> Message {
    Message {
        key: key.into(),
        args,
    }
}

pub fn error(key: impl Into<String>) -> Error {
    Error {
        message: message(key),
        detail: String::new(),
        related: Vec::new(),
    }
}

pub fn error_with(key: impl Into<String>, args: Vec<MessageArgument>) -> Error {
    Error {
        message: message_with(key, args),
        detail: String::new(),
        related: Vec::new(),
    }
}

pub fn with_detail(mut err: Error, detail: impl Into<String>) -> Error {
    err.detail = detail.into();
    err
}
