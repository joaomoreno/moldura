use moldura_core::PhotoId;

#[derive(Debug)]
pub struct ShuffleDeck {
    _private: (),
}

impl ShuffleDeck {
    pub fn new(_seed: u64) -> Self {
        Self { _private: () }
    }

    pub fn set_photos(&mut self, _ids: &[PhotoId]) {
        todo!("implemented in issue 005")
    }

    pub fn current(&self) -> Option<&PhotoId> {
        todo!("implemented in issue 005")
    }

    pub fn advance(&mut self) -> Option<&PhotoId> {
        todo!("implemented in issue 005")
    }
}
