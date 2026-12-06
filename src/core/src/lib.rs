pub mod diagnostic;
pub mod generated;
pub mod layout;
pub mod messages;
pub mod ndf;
pub mod parallel;
pub mod paths;
pub mod resources;
pub mod storage;
pub mod templates;
pub mod terminal;
pub mod text;

pub mod metadata {
    include!(concat!(env!("OUT_DIR"), "/metadata.rs"));
    pub const VERSION: &str = env!("CARGO_PKG_VERSION");
    pub const RUST_VERSION: &str = env!("CARGO_PKG_RUST_VERSION");
}

pub use diagnostic::{Diagnostic, Result};

pub fn hex(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &byte in bytes {
        out.push(DIGITS[(byte >> 4) as usize] as char);
        out.push(DIGITS[(byte & 0x0f) as usize] as char);
    }
    out
}

pub fn hash(bytes: impl AsRef<[u8]>) -> String {
    use sha2::{Digest, Sha256};
    hex(&Sha256::digest(bytes.as_ref()))
}

pub struct HashingWriter<W> {
    writer: W,
    hasher: sha2::Sha256,
    bytes: u64,
}

impl<W: std::io::Write> HashingWriter<W> {
    pub fn new(writer: W) -> Self {
        use sha2::Digest;
        Self {
            writer,
            hasher: sha2::Sha256::new(),
            bytes: 0,
        }
    }

    pub fn into_inner(self) -> (W, u64, String) {
        use sha2::Digest;
        (self.writer, self.bytes, hex(&self.hasher.finalize()))
    }
}

impl<W: std::io::Write> std::io::Write for HashingWriter<W> {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        use sha2::Digest;
        let written = self.writer.write(buf)?;
        self.hasher.update(&buf[..written]);
        self.bytes = self.bytes.saturating_add(written as u64);
        Ok(written)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        self.writer.flush()
    }
}
