# 1. Put your title in WARNO

[All documentation](../README.md#beginner-course)

| Previous | You are here | Next |
| --- | --- | --- |
| [0. Meet your mod folder](00-warno-basics.md) | Learn · 1. Put your title in WARNO | [2. Change unit health](02-unit-health.md) |

**Goal:** Create a clean WARNO mod folder called `MyFirstMod`, install YMB inside it, and put your own custom title on WARNO's welcome screen. Keep this project — Lessons 2–7 build straight on top of it.

## Step 1: Create your WARNO mod folder

1. Open Steam → WARNO → **Browse local files** → open the `Mods/` folder.
2. Open PowerShell inside `Mods/` (click the address bar, type `powershell`, press Enter) and check Python 3:
   ```powershell
   python3 --version
   ```
   WARNO's own batch scripts require Python 3 (YMB doesn't need Python, WARNO's `CreateNewMod.bat` and `GenerateMod.bat` do).
3. Create `MyFirstMod`:
   ```powershell
   .\CreateNewMod.bat MyFirstMod
   ```

> [!TIP]
> **If `python3` opens the Microsoft Store or `CreateNewMod.bat` fails:** install Python 3 from [python.org](https://www.python.org/downloads/) (check **"Add python.exe to PATH"**), disable the Windows "App execution aliases" for `python.exe`/`python3.exe` in Settings if prompted, reopen PowerShell, and re-run `.\CreateNewMod.bat MyFirstMod`.

You should now have `WARNO/Mods/MyFirstMod/` containing `GameData/`, `CommonData/`, and `GenerateMod.bat`.

## Step 2: Drop YMB inside `MyFirstMod`

Download the Windows x64 ZIP from [YMB releases](https://github.com/Yokaiste/YMB/releases/latest) and extract it directly into `MyFirstMod/`. Because the ZIP already wraps a `YMB/` folder, your layout should look like this:

```text
MyFirstMod/
├── CommonData/
├── GameData/
├── GenerateMod.bat
└── YMB/
    ├── YMB.exe
    ├── ymb.config.yaml
    ├── docs/
    ├── sdk/
    └── mods/
```

No installer wizard, no Rust compiler, no runtime downloads needed.

## Step 3: Create your starter project (`first_mod`)

You have two ways to run YMB — pick whichever feels better:
- **Interactive menu (zero typing):** Double-click `YMB.exe`, use **↑ / ↓ + Enter** (or press a shortcut key like `9` for `init`, `1` for `build`, `2` for `sync`, `B` to pick mods with checkboxes, or `:` to type a full command).
- **PowerShell (copy-paste exact commands):** Open PowerShell inside `MyFirstMod/YMB/` and run the commands below. This course shows PowerShell commands so every step is exact and reproducible.

Inside `MyFirstMod/YMB/`, run:

```powershell
.\YMB.exe init --id first_mod --name "My First Mod"
.\YMB.exe doctor
```

Expected output:
- `init` creates `YMB/mods/first_mod/` with a working welcome-screen patch.
- `doctor` confirms `WARNO mod` points to `...\MyFirstMod` with `0 issues`.

| Name | What it is |
| --- | --- |
| `MyFirstMod` | WARNO's compiled mod folder (what you enable in-game) |
| `first_mod` | Your editable YMB project ID under `YMB/mods/` — keep this ID across the course |

## Step 4: Build a preview and rename your title

Run your first safe preview build (or press **`1`** in the `YMB.exe` menu):

```powershell
.\YMB.exe build --mod first_mod
```

Open the preview CSV YMB just generated:

```text
YMB/.ymb/build/output/GameData/Localisation/MyFirstMod/INTERFACE_OUTGAME.csv
```

You'll see a row containing `"My First Mod"` next to a short key like `A1B2C3D4_T` (from `titleToken` in `ymb.mod.yaml`). Keep those token keys intact — WARNO ties UI text to them.

Now open `YMB/mods/first_mod/config/ymb.mod.yaml` in your text editor and change `name`:

```yaml
name: My Very Serious Mod
```

Run `.\YMB.exe build --mod first_mod` again and check the same preview CSV. It now says `"My Very Serious Mod"` — and notice the token key didn't change!

## Step 5: Sync, compile, and see it in WARNO

Apply your preview to `MyFirstMod/` (YMB automatically backs up vanilla originals into `YMB/.ymb/state/` first):

```powershell
.\YMB.exe sync --mod first_mod --yes
```

Now switch to `MyFirstMod/` and run WARNO's compiler:

```powershell
cd ..
.\GenerateMod.bat
cd YMB
```

Launch WARNO, open the **Mods** menu, enable **MyFirstMod**, and restart if prompted. Your custom title **My Very Serious Mod** is now sitting right on the welcome screen!

> [!NOTE]
> If the title doesn't appear, check these 4 things in order: (1) preview CSV has the title, (2) `sync` succeeded, (3) `GenerateMod.bat` finished without errors, (4) `MyFirstMod` is enabled in-game. A `build` preview alone never touches WARNO.

## What `init` created for you

| File in `mods/first_mod/config/` | Job |
| --- | --- |
| `ymb.mod.yaml` | Mod ID, display name, description, and localisation tokens |
| `patch/welcome/ymb.patch.yaml` | Adds the welcome-screen title and hover tooltip |
| `replace/GameData/Localisation/${modRootName}/INTERFACE_OUTGAME.csv` | Text template (`${modRootName}` automatically becomes `MyFirstMod`) |

### Try it yourself

Change `name` in `ymb.mod.yaml` one more time, run `build --mod first_mod`, and check the preview CSV. Predict before looking: does the localisation token key change, or only the title text?

- [ ] Preview CSV shows your custom title
- [ ] `sync` and `GenerateMod.bat` both finished cleanly
- [ ] WARNO's welcome screen displays your title

*(If only box 1 is ticked, WARNO is still politely waiting for boxes 2 and 3.)*

Stuck? Check [Troubleshooting](../guides/troubleshooting.md) or ask in [YSM Community Discord](https://discord.gg/33Sqn6dTjf). Keep `YMB/.ymb/state/` untouched and head to Lesson 2!

| Previous | You are here | Next |
| --- | --- | --- |
| [0. Meet your mod folder](00-warno-basics.md) | Learn · 1. Put your title in WARNO | [2. Change unit health](02-unit-health.md) |
