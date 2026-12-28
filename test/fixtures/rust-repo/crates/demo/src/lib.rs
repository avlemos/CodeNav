//! Demo crate in a workspace layout.

/// A demo thing.
pub struct Thing {
    pub value: i32,
}

impl Thing {
    pub fn get(&self) -> i32 {
        self.value
    }
}
