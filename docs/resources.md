# Further reading and help

| Previous | You are here | Next |
| --- | --- | --- |
| [Documentation](README.md) | Further reading and help | [0. Meet your mod folder](learn/00-warno-basics.md) |

Need a bit more background on WARNO's own tools, YAML, PowerShell, or Rust? Start here. You definitely do *not* need to read a language spec just to buff a tank — there are better ways to ruin a Friday night.

## WARNO's own manuals

In Steam, right-click WARNO → **Manage** → **Browse local files**, then open `Mods/`. Always check your own installed copies so the docs match your current patch.

| File in `WARNO/Mods/` | What's inside |
| --- | --- |
| `ReadMe.txt` | Tool overview and Python 3 setup |
| `modding_manual.pdf` | Creating, compiling, activating, updating, and uploading WARNO mods |
| `ndf_reference_manual.pdf` | NDF syntax, types, objects, lists, and `~/` references |

Whenever a WARNO manual tells you to edit a game file by hand, write that change as a YMB patch or asset instead, then `build`, `sync`, and run `GenerateMod.bat`. Before updating WARNO's mod data after a game patch, follow [After a WARNO update](guides/update-and-recover.md#after-a-warno-update).

## Helpful beginner links

| Resource | When it helps |
| --- | --- |
| [Microsoft: Getting started with PowerShell](https://learn.microsoft.com/en-us/powershell/scripting/learn/ps101/01-getting-started) | Opening a terminal and reading the current folder prompt — no scripting required. |
| [YAML language overview](https://yaml.org/spec/1.2.2/#chapter-2-language-overview) | Quick refresher on indentation, lists, and quoting (for YMB's exact keys, use [Configuration](references/configuration.md)). |
| [WARNO Steam Modding Forum](https://steamcommunity.com/app/1611600/discussions/1/) | Game-engine quirks and compiler errors (double-check dates — older posts may reference old paths). |
| [YSM Community Discord](https://discord.gg/33Sqn6dTjf) | YMB help, troubleshooting, and bug reports. Share your YMB version, command, and error code (strip personal paths first). |

## Optional Rust prep (advanced track only)

Only needed if you want to tackle the [optional Rust generator lesson](advanced/health-generator.md). The beginner course doesn't touch Rust at all.

| Official Rust guide | What you'll learn |
| --- | --- |
| [Install Rust](https://rust-lang.org/tools/install/) | Installing `rustup`, Cargo, and Windows C++ build tools |
| [Hello, Cargo](https://doc.rust-lang.org/book/ch01-03-hello-cargo.html) | `Cargo.toml`, `Cargo.lock`, and building a crate |
| [Common programming concepts](https://doc.rust-lang.org/book/ch03-00-common-programming-concepts.html) | Variables, functions, types, and control flow |
| [Error handling](https://doc.rust-lang.org/book/ch09-00-error-handling.html) | `Result` and the `?` operator used throughout `ymb-sdk` |
| [Writing tests](https://doc.rust-lang.org/book/ch11-01-writing-tests.html) | Unit-testing your rules on tiny synthetic fixtures |

Check your YMB download's `sdk/Cargo.toml` (or root `Cargo.toml` in source) for the minimum Rust version, and see [Generator SDK and execution](references/generators.md) for YMB's API.

| Previous | You are here | Next |
| --- | --- | --- |
| [Documentation](README.md) | Further reading and help | [0. Meet your mod folder](learn/00-warno-basics.md) |
