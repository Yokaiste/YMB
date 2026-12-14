pub mod context;
pub mod diagnostic;
pub mod ndf;
pub mod parallel;
pub mod paths;
pub mod protocol;
pub mod templates;
pub mod text;

#[cfg(feature = "regex")]
pub use context::assert_text_matches;
pub use context::{
    Context, GeneratorEntry, GeneratorFn, TestEntry, TestFn, assert_all, assert_text_includes,
    assert_text_present, ensure, failure, run, values,
};
pub use diagnostic::{Diagnostic, Result};
pub use protocol::{ContentKind, GeneratedFile, TestResult};
pub use text::{generated, localisation};

pub mod metadata {
    include!(concat!(env!("OUT_DIR"), "/metadata.rs"));
    pub const VERSION: &str = env!("CARGO_PKG_VERSION");
    pub const RUST_VERSION: &str = env!("CARGO_PKG_RUST_VERSION");
}

pub mod i18n {
    include!(concat!(env!("OUT_DIR"), "/i18n.rs"));
    use std::sync::atomic::{AtomicUsize, Ordering};

    const UNSET: usize = usize::MAX;
    static ACTIVE: AtomicUsize = AtomicUsize::new(UNSET);

    /// Match `pt-BR.UTF-8` to `pt_br`, falling back to its primary subtag `pt`.
    fn resolve(raw: &str) -> Option<usize> {
        let tag = raw
            .split(['.', '@'])
            .next()
            .unwrap_or("")
            .trim()
            .to_ascii_lowercase()
            .replace('-', "_");
        let primary = tag.split('_').next().unwrap_or("");
        let find = |name: &str| LOCALES.iter().position(|l| *l == name);
        find(&tag).or_else(|| find(primary))
    }

    fn active() -> usize {
        match ACTIVE.load(Ordering::Relaxed) {
            UNSET => {
                let detected = ["YMB_LANG", "LC_ALL", "LANG"]
                    .into_iter()
                    .find_map(|var| resolve(&std::env::var(var).ok()?))
                    .unwrap_or(EN);
                ACTIVE.store(detected, Ordering::Relaxed);
                detected
            }
            index => index,
        }
    }

    pub fn locale() -> &'static str {
        LOCALES[active()]
    }

    pub fn text(key: Key) -> &'static str {
        lookup(active(), key)
    }

    /// Substitute `{name}` placeholders; `{{`/`}}` escape braces, and any other
    /// brace is kept literally.
    pub fn format(key: Key, args: &[(&str, &dyn std::fmt::Display)]) -> String {
        use std::fmt::Write;
        let template = text(key);
        let mut out = String::with_capacity(template.len() + 32);
        let mut rest = template;
        while let Some(at) = rest.find(['{', '}']) {
            out.push_str(&rest[..at]);
            let tail = &rest[at..];
            if tail.starts_with("{{") || tail.starts_with("}}") {
                out.push_str(&tail[..1]);
                rest = &tail[2..];
                continue;
            }
            if let Some(body) = tail.strip_prefix('{') {
                let len = body
                    .bytes()
                    .take_while(|b| b.is_ascii_alphanumeric() || *b == b'_')
                    .count();
                if len > 0 && body.as_bytes().get(len) == Some(&b'}') {
                    match args.iter().find(|(k, _)| *k == &body[..len]) {
                        Some((_, val)) => {
                            let _ = write!(out, "{val}");
                        }
                        None => out.push_str(&tail[..len + 2]),
                    }
                    rest = &body[len + 1..];
                    continue;
                }
            }
            out.push_str(&tail[..1]);
            rest = &tail[1..];
        }
        out.push_str(rest);
        out
    }
}

#[macro_export]
macro_rules! t {
    ($key:ident) => {
        $crate::i18n::text($crate::i18n::Key::$key)
    };
    ($key:ident, $($name:ident = $val:expr),+ $(,)?) => {
        $crate::i18n::format(
            $crate::i18n::Key::$key,
            &[$((stringify!($name), &$val as &dyn ::std::fmt::Display)),+],
        )
    };
}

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

pub fn is_sha256_hex(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

pub fn unique_id() -> String {
    use std::sync::atomic::{AtomicU64, Ordering};
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let seq = COUNTER.fetch_add(1, Ordering::Relaxed);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos() as u64);
    format!("{:08x}-{:016x}-{:08x}", std::process::id(), nanos, seq)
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

#[cfg(test)]
mod tests;
