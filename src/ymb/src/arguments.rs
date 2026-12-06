use clap::{
    Arg, Command,
    error::{ContextKind, ContextValue, ErrorKind},
};
use std::ffi::OsString;
use ymb_core::{Diagnostic, Result};

pub fn split(input: &str) -> Result<Vec<String>> {
    let mut args = Vec::new();
    let mut word = String::new();
    let mut quote = None;
    let mut started = false;
    let mut chars = input.chars().peekable();
    while let Some(ch) = chars.next() {
        if quote == Some(ch) {
            if chars.peek() == Some(&ch) {
                word.push(chars.next().unwrap());
            } else {
                quote = None;
            }
        } else if quote.is_none() && matches!(ch, '\'' | '"') {
            quote = Some(ch);
            started = true;
        } else if quote.is_none() && ch.is_whitespace() {
            if started {
                args.push(std::mem::take(&mut word));
                started = false;
            }
        } else {
            word.push(ch);
            started = true;
        }
    }
    if quote.is_some() {
        return Err(Diagnostic::new(
            "CommandError",
            crate::messages::text("arguments.split.a_quoted_argument_is_not_closed"),
            crate::messages::text("arguments.split.close_the_matching_single_or_double_quote"),
        ));
    }
    if started {
        args.push(word);
    }
    Ok(args)
}

pub fn fuzzy_matches(
    input: &str,
    candidates: impl IntoIterator<Item = impl AsRef<str>>,
    min_query_len: usize,
    min_score: f64,
    match_suffix: bool,
) -> Vec<String> {
    let query = input.trim_start_matches('-').to_ascii_lowercase();
    if query.is_empty() {
        return Vec::new();
    }
    let query_chars = query.chars().count();
    let mut matches = Vec::new();
    for candidate in candidates {
        let candidate = candidate.as_ref();
        let name = candidate.trim_start_matches('-').to_ascii_lowercase();
        let short = if match_suffix {
            name.rsplit_once(':').map_or(name.as_str(), |(_, p)| p)
        } else {
            name.as_str()
        };
        let max_len = name.chars().count().max(short.chars().count());
        if query_chars > max_len.saturating_mul(2) {
            continue;
        }
        let mut score = strsim::normalized_damerau_levenshtein(&query, &name);
        if match_suffix && short != name {
            score = score.max(strsim::normalized_damerau_levenshtein(&query, short));
        }
        if name.contains(&query)
            || (match_suffix && short.contains(&query))
            || (query.len() >= min_query_len && score >= min_score)
        {
            let boost =
                f64::from(name.starts_with(&query) || (match_suffix && short.starts_with(&query)));
            matches.push((candidate.to_owned(), score + boost));
        }
    }
    matches.sort_by(|(a, left), (b, right)| right.total_cmp(left).then_with(|| a.cmp(b)));
    matches.dedup_by(|(a, _), (b, _)| a == b);
    matches.into_iter().map(|(name, _)| name).collect()
}

pub fn suggest(
    mut error: Box<Diagnostic>,
    input: &str,
    candidates: impl IntoIterator<Item = impl AsRef<str>>,
) -> Box<Diagnostic> {
    let suggestions = fuzzy_matches(input, candidates, 3, 0.5, false);
    if !suggestions.is_empty() {
        error.suggestion = crate::messages::format(
            "arguments.suggest.did_you_mean_arg0",
            &[(
                "ARG0",
                suggestions
                    .iter()
                    .map(|name| format!("'{name}'"))
                    .collect::<Vec<_>>()
                    .join(", "),
            )],
        );
    }
    error.with("input", input).with("suggestions", suggestions)
}

pub fn menu_parser(mut command: Command, choices: &[(&str, &str, &str)]) -> Command {
    command = command.disable_help_subcommand(true);
    for (key, name, _) in choices {
        if command.find_subcommand(name).is_none() {
            command = command.subcommand(Command::new(name.to_string()));
        }
        command = command.mut_subcommand(name, |subcommand| {
            let mut aliases = vec![
                key.to_ascii_lowercase(),
                key.to_string(),
                format!("[{key}]"),
                format!("[{}]", key.to_ascii_lowercase()),
                name.to_ascii_uppercase(),
            ];
            aliases.sort();
            aliases.dedup();
            subcommand.aliases(aliases)
        });
    }
    command
}

fn long_arg<'a>(command: &'a Command, name: &str) -> Option<&'a Arg> {
    let mut matches = command
        .get_arguments()
        .filter(|arg| arg.get_long().is_some_and(|long| long.starts_with(name)));
    command
        .get_arguments()
        .find(|arg| arg.get_long() == Some(name))
        .or_else(|| {
            let first = matches.next()?;
            matches.next().is_none().then_some(first)
        })
}

fn find_subcommand<'a>(active: &'a Command, token: &str) -> Option<&'a Command> {
    let mut matches = active.get_subcommands().filter(|sub| {
        sub.get_name().starts_with(token)
            || sub.get_all_aliases().any(|alias| alias.starts_with(token))
    });
    active.find_subcommand(token).or_else(|| {
        let first = matches.next()?;
        matches.next().is_none().then_some(first)
    })
}

fn scan_args<'a>(
    root: &'a Command,
    args: &[OsString],
    watch_flag: Option<&str>,
) -> (&'a Command, bool) {
    let mut active = root;
    let mut found = false;
    let mut tokens = args.iter().skip(1);
    while let Some(token) = tokens.next() {
        if token == "--" {
            break;
        }
        let Some(token) = token.to_str() else {
            if watch_flag.is_none() {
                break;
            }
            continue;
        };
        if let Some(option) = token.strip_prefix("--") {
            let (name, has_inline_value) = match option.split_once('=') {
                Some((name, _)) => (name, true),
                None => (option, false),
            };
            // Check active subcommand first, then fall back to root global flags so `ymb help --json`
            // still detects `--json` cleanly.
            let arg = long_arg(active, name)
                .or_else(|| long_arg(root, name).filter(|arg| arg.is_global_set()));
            if let Some(arg) = arg {
                if arg.get_action().takes_values() {
                    if !has_inline_value {
                        tokens.next();
                    }
                } else if watch_flag.is_some_and(|id| arg.get_id() == id) {
                    found = true;
                }
            } else if watch_flag.is_none() {
                break;
            }
            continue;
        }
        if let Some(shorts) = token.strip_prefix('-').filter(|s| !s.is_empty()) {
            let mut shorts = shorts.chars().peekable();
            while let Some(short) = shorts.next() {
                let arg = active
                    .get_arguments()
                    .find(|arg| arg.get_short() == Some(short))
                    .or_else(|| {
                        root.get_arguments()
                            .find(|arg| arg.is_global_set() && arg.get_short() == Some(short))
                    });
                let Some(arg) = arg else {
                    if watch_flag.is_none() {
                        return (active, found);
                    }
                    break;
                };
                if arg.get_action().takes_values() {
                    if shorts.peek().is_none() {
                        tokens.next();
                    }
                    break;
                }
                if watch_flag.is_some_and(|id| arg.get_id() == id) {
                    found = true;
                }
            }
            continue;
        }
        if let Some(sub) = find_subcommand(active, token) {
            active = sub;
        } else if watch_flag.is_none() {
            break;
        }
    }
    (active, found)
}

pub fn flag_requested(mut command: Command, args: &[OsString], id: &str) -> bool {
    command.build();
    scan_args(&command, args, Some(id)).1
}

pub fn subcommand_index(mut command: Command, tokens: &[String]) -> Option<usize> {
    command.build();
    let mut idx = 0;
    while idx < tokens.len() {
        let token = tokens[idx].as_str();
        if token == "--" {
            return None;
        }
        if let Some(option) = token.strip_prefix("--") {
            let (name, has_inline_value) = match option.split_once('=') {
                Some((name, _)) => (name, true),
                None => (option, false),
            };
            let arg = long_arg(&command, name)?;
            idx += if arg.get_action().takes_values() && !has_inline_value {
                2
            } else {
                1
            };
            continue;
        }
        if let Some(shorts) = token.strip_prefix('-').filter(|s| !s.is_empty()) {
            let mut shorts = shorts.chars().peekable();
            let mut consumes_next = false;
            while let Some(short) = shorts.next() {
                let arg = command
                    .get_arguments()
                    .find(|arg| arg.get_short() == Some(short))?;
                if arg.get_action().takes_values() {
                    if shorts.peek().is_none() {
                        consumes_next = true;
                    }
                    break;
                }
            }
            idx += if consumes_next { 2 } else { 1 };
            continue;
        }
        return Some(idx);
    }
    None
}

fn scope<'a>(command: &'a Command, args: &[OsString]) -> &'a Command {
    scan_args(command, args, None).0
}

pub fn diagnostic(error: &clap::Error, mut command: Command, args: &[OsString]) -> Box<Diagnostic> {
    let text = error.to_string();
    let diagnostic = Diagnostic::new(
        "CommandError",
        text.lines()
            .next()
            .unwrap_or(crate::messages::text(
                "arguments.diagnostic.invalid_command_arguments",
            ))
            .trim_start_matches("error: "),
        crate::messages::format(
            "arguments.diagnostic.run_arg0_help_for_available_commands_and",
            &[("ARG0", command.get_name().to_string())],
        ),
    )
    .detail(&text);
    command.build();
    let active = scope(&command, args);
    let (input, candidates) = match error.kind() {
        ErrorKind::InvalidSubcommand => (
            error.get(ContextKind::InvalidSubcommand),
            active
                .get_subcommands()
                .filter(|sub| !sub.is_hide_set())
                .map(|sub| sub.get_name().to_owned())
                .collect::<Vec<_>>(),
        ),
        ErrorKind::UnknownArgument => (
            error.get(ContextKind::InvalidArg),
            active
                .get_arguments()
                .filter(|arg| !arg.is_hide_set())
                .flat_map(|arg| {
                    arg.get_long()
                        .map(|long| format!("--{long}"))
                        .into_iter()
                        .chain(arg.get_short().map(|short| format!("-{short}")))
                })
                .collect(),
        ),
        ErrorKind::InvalidValue => (
            error.get(ContextKind::InvalidValue),
            match error.get(ContextKind::ValidValue) {
                Some(ContextValue::Strings(values)) => values.clone(),
                _ => Vec::new(),
            },
        ),
        _ => (None, Vec::new()),
    };
    match input {
        Some(ContextValue::String(input)) => suggest(diagnostic, input, candidates),
        _ => diagnostic,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prompt_arguments_preserve_quotes_empty_values_and_windows_paths() {
        assert_eq!(
            split(r#"init --name "My mod" --description '' --id='a b' --ymb-path "D:\My mods\""#)
                .unwrap(),
            [
                "init",
                "--name",
                "My mod",
                "--description",
                "",
                "--id=a b",
                "--ymb-path",
                "D:\\My mods\\"
            ]
        );
        assert_eq!(
            split("--name 'Bob''s mod'").unwrap(),
            ["--name", "Bob's mod"]
        );
        assert!(split("build --mod 'unfinished").is_err());
    }

    #[test]
    fn suggestions_are_ranked_deduplicated_and_exclude_unrelated_names() {
        let error = suggest(
            Diagnostic::new("CommandError", "Invalid", "Use help."),
            "buil",
            ["rebuild", "build", "doctor", "builder", "build"],
        );
        assert_eq!(
            error.context["suggestions"],
            serde_json::json!(["build", "builder", "rebuild"])
        );
        assert!(error.suggestion.starts_with("Did you mean"));
        let error = suggest(error, "zzzz", ["build", "doctor"]);
        assert_eq!(error.context["suggestions"], serde_json::json!([]));
        let error = suggest(error, &"x".repeat(100_000), ["build", "doctor"]);
        assert_eq!(error.context["suggestions"], serde_json::json!([]));
    }

    #[test]
    fn flag_requested_skips_option_values_and_tracks_subcommands() {
        let command = || {
            Command::new("ymb")
                .arg(
                    Arg::new("json")
                        .long("json")
                        .global(true)
                        .action(clap::ArgAction::SetTrue),
                )
                .subcommand(Command::new("find").arg(Arg::new("name").long("name")))
        };
        let to_os = |items: &[&str]| items.iter().map(OsString::from).collect::<Vec<_>>();
        assert!(!flag_requested(
            command(),
            &to_os(&["ymb", "find", "--name", "--json"]),
            "json"
        ));
        assert!(flag_requested(
            command(),
            &to_os(&["ymb", "find", "--name", "tank", "--json"]),
            "json"
        ));
        assert!(flag_requested(
            command(),
            &to_os(&["ymb", "find", "--name=--json", "--json"]),
            "json"
        ));
        assert!(!flag_requested(
            command(),
            &to_os(&["ymb", "find", "--", "--json"]),
            "json"
        ));
    }
}
