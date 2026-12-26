use anyhow::Result;

#[derive(Debug)]
pub struct MdnsResponder {
    _private: (),
}

impl MdnsResponder {
    pub fn start(_hostname: &str, _port: u16) -> Result<Self> {
        todo!("implemented in issue 012")
    }

    pub fn shutdown(self) {}
}
