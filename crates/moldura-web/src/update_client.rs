use moldura_core::MolduraPaths;

#[derive(Debug, Clone)]
pub struct UpdateClient {
    _private: (),
}

impl UpdateClient {
    pub fn new(_paths: MolduraPaths) -> Self {
        Self { _private: () }
    }
}
