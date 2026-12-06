use std::sync::LazyLock;
use ymb_core::resources::Catalog;

static MESSAGES: LazyLock<Catalog> = LazyLock::new(|| {
    Catalog::new(include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../resources/messages/en/sdk.json"
    )))
});

pub fn text(key: &str) -> &'static str {
    MESSAGES.text(key)
}

pub fn format<S: AsRef<str>>(key: &str, values: &[(&str, S)]) -> String {
    MESSAGES.format(key, values)
}
