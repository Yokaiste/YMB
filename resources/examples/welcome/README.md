# @PROJECT_NAME@

@PROJECT_DESCRIPTION@

- **Project ID:** `@PROJECT_ID@`
- **Edit settings:** `config/ymb.mod.yaml` (keep `id`, `titleToken`, and `detailToken` stable once shared)
- **Add patches:** drop new `ymb.patch.yaml` files under `config/patch/`

## Build & play

From the `YMB/` folder:

```powershell
.\YMB.exe build --mod @PROJECT_ID@
.\YMB.exe sync --mod @PROJECT_ID@ --yes
```

Then run `GenerateMod.bat` in your WARNO mod folder and enable the mod in-game.

Built with [YMB](@REPOSITORY@) · [Beginner Course & Docs](@REPOSITORY@/blob/master/docs/README.md) · [Discord](https://discord.gg/33Sqn6dTjf)
