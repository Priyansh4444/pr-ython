//! What the formats of image files have in common.

use crate::py::value::Value;

/// `Image.info`.
#[derive(Debug, Clone, Default)]
pub struct Info {
    pub entries: Vec<(String, Value)>,
    /// Whether there is something in it that has no equivalent here.
    pub opaque: bool,
}

impl Info {
    pub fn set(&mut self, name: &str, value: Value) {
        match self.entries.iter_mut().find(|(known, _)| known == name) {
            Some((_, old)) => *old = value,
            None => self.entries.push((name.into(), value)),
        }
    }

    pub fn has(&self, name: &str) -> bool {
        self.entries.iter().any(|(known, _)| known == name)
    }
}

/// Why a file cannot be read here.
#[derive(Debug)]
pub enum Problem {
    /// It goes on after what was given.
    Short,
    /// It is broken, or needs what is not ported.
    Foreign,
}
