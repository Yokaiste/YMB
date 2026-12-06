use std::sync::LazyLock;

static VERSION_LINE: LazyLock<regex::Regex> = LazyLock::new(|| {
    regex::Regex::new(r"(?m)^version:[ \t]*([0-9]+)([ \t]*(?:#[^\r\n]*)?)(\r?)$").unwrap()
});

pub fn migrate_config(source: &str, version: u64) -> String {
    VERSION_LINE
        .replace(source, |c: &regex::Captures| {
            if c[1].parse::<u64>().is_ok_and(|current| current < version) {
                format!("version: {version}{}{}", &c[2], &c[3])
            } else {
                c[0].to_owned()
            }
        })
        .into_owned()
}
