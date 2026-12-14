# 1. Put your title in WARNO

← [0. Meet your mod folder](00-warno-basics.md) · [Course index](../README.md#beginner-course) · Next: [2. Change unit health](02-unit-health.md) →

**Goal:** Create a clean WARNO mod folder called `MyFirstMod`, install YMB inside it, and put your own custom title on WARNO's welcome screen. Keep this project — Lessons 2–7 build straight on top of it.

## Step 1: Create your WARNO mod folder

1. Open Steam → WARNO → **Browse local files** → open the `Mods/` folder.
2. Open PowerShell inside `Mods/` (click the address bar, type `powershell`, press Enter) and check Python 3:
   ```powershell
   python3 --version
   ```
   WARNO's own batch scripts require Python 3 (YMB doesn't need Python; WARNO's `CreateNewMod.bat` and `GenerateMod.bat` do).
3. Create `MyFirstMod`:
   ```powershell
   .\CreateNewMod.bat MyFirstMod
   ```

> [!TIP]
> **If `python3` opens the Microsoft Store or `CreateNewMod.bat` fails:** install Python 3 from [python.org](https://www.python.org/downloads/) (check **"Add python.exe to PATH"**), disable the Windows "App execution aliases" for `python.exe`/`python3.exe` in Settings if prompted, reopen PowerShell, and re-run `.\CreateNewMod.bat MyFirstMod`.

You should now have `WARNO/Mods/MyFirstMod/` containing `GameData/`, `CommonData/`, and `GenerateMod.bat`.

## Step 2: Drop YMB inside `MyFirstMod`

Download `YMB.zip` from [YMB releases](https://github.com/Yokaiste/YMB/releases/latest) and extract it into `MyFirstMod/YMB/` so your layout looks like this:

```text
MyFirstMod/
├── CommonData/
├── GameData/
├── GenerateMod.bat
└── YMB/
    ├── YMB.exe
    ├── ymb.config.yaml
    ├── docs/
    ├── resources/
    ├── sdk/
    └── mods/
```

No installer wizard, no Rust compiler, no runtime downloads needed.

## Step 3: Create your starter project (`first_mod`)

You can run YMB two ways:
- **Menu:** Double-click `YMB.exe`. Use the arrow keys and **Enter**, or press a shortcut such as `9` (`init`), `1` (`build`), or `2` (`sync`). Press **`:`** to type any command.
- **PowerShell:** Open PowerShell inside `MyFirstMod/YMB/` and run the commands below. This course uses PowerShell so every step is exact.

Inside `MyFirstMod/YMB/`, run:

```powershell
.\YMB.exe init first_mod --name "My First Mod"
.\YMB.exe doctor
```

Expected output:
- `init` creates `YMB/mods/first_mod/` with a working welcome-screen title.
- `doctor` shows an **Installation** card where `WARNO mod` points to `...\MyFirstMod`, with `0 problems`.

| Name | What it is |
| --- | --- |
| `MyFirstMod` | WARNO's compiled mod folder (what you enable in-game) |
| `first_mod` | Your editable YMB project ID under `YMB/mods/` — keep this ID across the course |

## Step 4: Build a preview and rename your title

Run your first safe preview build (or press **`1`** in `YMB.exe`):

```powershell
.\YMB.exe build --mod first_mod
```

Open the preview CSV YMB just generated:

```text
YMB/.ymb/build/output/GameData/Localisation/MyFirstMod/INTERFACE_OUTGAME.csv
```

You'll see a row containing `"My First Mod"` next to a short 10-character key like `A1B2C3D4_T` (from `titleToken` in `ymb.mod.yaml`). Keep those token keys intact — WARNO ties UI text to them.

Now open `YMB/mods/first_mod/config/ymb.mod.yaml` in your text editor and change `name`:

```yaml
name: "My Very Serious Mod"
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

Launch WARNO, open **Mod Center**, enable **MyFirstMod**, and restart if prompted. Your title **My Very Serious Mod** now appears on the welcome screen.

> [!NOTE]
> If the title doesn't appear, check these 4 things in order: (1) the preview CSV has the title, (2) `sync` succeeded, (3) `GenerateMod.bat` finished without errors, (4) `MyFirstMod` is enabled in Mod Center. A `build` preview alone never touches WARNO.

## What `init` created for you

| File in `mods/first_mod/` | Job |
| --- | --- |
| `config/ymb.mod.yaml` | Mod ID, display name, description, and localisation tokens |
| `config/patch/welcome.patch.yaml` | Adds the welcome-screen title and hover tooltip, plus their `INTERFACE_OUTGAME.csv` rows (`${modRootName}` becomes `MyFirstMod`) |
| `README.md` | Short readme with build and sync commands |
| `.github/workflows/release.yml` | Optional GitHub release workflow used in [Lesson 7](07-maintain-and-share.md#step-4-share-your-mod) |

The CSV text lives inside `welcome.patch.yaml`, so disabling `welcome_title` removes **both** the UI block and its text.

### Try it yourself

Change `name` in `ymb.mod.yaml` one more time, run `build --mod first_mod`, and check the preview CSV. Predict before looking: does the localisation token key change, or only the title text?

- [ ] Preview CSV shows your custom title
- [ ] `sync` and `GenerateMod.bat` both finished cleanly
- [ ] WARNO's welcome screen displays your title

*(If only box 1 is ticked, WARNO is still politely waiting for boxes 2 and 3.)*

Stuck? Check [User Guide & Troubleshooting](../guide.md#troubleshooting) or ask in the [YSM Community Discord](https://discord.gg/33Sqn6dTjf). Leave `YMB/.ymb/state/` untouched and head to Lesson 2.

← [0. Meet your mod folder](00-warno-basics.md) · [Course index](../README.md#beginner-course) · Next: [2. Change unit health](02-unit-health.md) →
