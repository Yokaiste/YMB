use crate::resources::Catalog;
use std::sync::LazyLock;

static MESSAGES: LazyLock<Catalog> = LazyLock::new(|| {
    Catalog::new(include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../resources/messages/en/core.json"
    )))
});

pub fn text(key: &str) -> &'static str {
    MESSAGES.text(key)
}

pub fn format<S: AsRef<str>>(key: &str, values: &[(&str, S)]) -> String {
    MESSAGES.format(key, values)
}
