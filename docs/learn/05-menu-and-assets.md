# 5. Finish the menu and own its assets

← [4. Calculate from current game values](04-calculations.md) · [Course index](../README.md#beginner-course) · Next: [6. Add an optional training project](06-combine-projects.md) →

**Goal:** Polish your welcome screen (better tooltip + sleeker font size), see how YMB's native `localisation:` and `files:` tie assets cleanly to a patch, and practice `add`, `remove`, and `copy` (including `reidentify: true`). Keep Lesson 4's two-tank health patch and `healthMultiplier: 1.5` untouched.

## How the welcome title reaches the screen

```mermaid
flowchart LR
    A["mod.yaml name + description"] --> B["welcome.patch.yaml localisation:"]
    B --> C["INTERFACE_OUTGAME.csv (titleToken + detailToken)"]
    C --> D["BUCKTextDescriptor"]
    D --> E["WARNO welcome screen"]
```

## Step 1: Give the title a useful hover tooltip

Open `mods/first_mod/config/mod.yaml` and update `description` (keep `id`, `name`, and your tokens):

```yaml
description: "Base training: M1A1 and M1IP gain 50% health."
```

*(Note the quotes — YAML requires quotes whenever a value contains `: `.)*

## Step 2: Resize the title in a dependent patch

Create `mods/first_mod/config/patch/title-size.patch.yaml`:

```yaml
configVersion: 4

id: ui.title_size
name: Smaller welcome title

scope: prod
buildAfter:
  - welcome_title

targets:
  - file: GameData/UserInterface/Use/OutGame/UISpecificOutGameWelcomeView.ndf
    operations:
      - op: modify
        selector:
          kind: field
          by: path
          value: 'UISpecificOutGameWelcomeDescriptor.Components.[ElementName="YmbTitlefirst_mod"].TextSize'
        value:
          $string: '40'
```

Two important tricks here:
- `buildAfter: [welcome_title]` guarantees the title block exists *before* we resize it.
- `$string: '40'` forces quotes in NDF (`'40'`) because WARNO expects `TextSize` to be text, not a number.

Run `.\YMB.exe explain --mod first_mod` and `.\YMB.exe build --mod first_mod`. Check the preview `UISpecificOutGameWelcomeView.ndf` (`TextSize` is now `'40'`) and preview CSV (hover text now reads `"Base training: M1A1 and M1IP gain 50% health."`).

## Step 3: Keep assets and text with their feature

`welcome.patch.yaml` already declares its CSV rows in a `localisation:` block. The rows appear when `welcome_title` is enabled and disappear when it is disabled:

```yaml
localisation:
  - file: GameData/Localisation/${mod.folder}/INTERFACE_OUTGAME.csv
    createIfMissing: true
    rows:
      "${titleToken}": "${mod.name}"
      "${detailToken}": "${mod.description || 'Built with YMB.'}"
```

When a feature ships icons, textures, sounds, or custom `.ndf` files, add a `files:` block to its patch. Use `root: mod` for shared files under `config/assets/`, or `root: patch` for files beside a nested patch:

```yaml
files:
  - op: copy              # add | copy | replace | remove
    source:
      root: mod           # patch | mod | game | exampleAssets
      path: assets/my_icon.tgv
    destination: GameData/Assets/2D/Interface/Common/my_icon.tgv
    expect:
      files: 1
```

Because the patch owns both its `files:` and `localisation:`, turning the patch off removes everything it installed.

## Step 4: Quick lab — try `add`, `remove`, and `copy`

Try each snippet below by temporarily appending it at the bottom of `config/patch/welcome.patch.yaml` (aligned at 6 spaces with `- op: add`), running `.\YMB.exe build --mod first_mod`, inspecting the preview `UISpecificOutGameWelcomeView.ndf`, and then removing it before the next test.

### Add a field

```yaml
      - op: add
        selector:
          kind: field
          by: path
          value: 'UISpecificOutGameWelcomeDescriptor.Components.[ElementName="YmbTitlefirst_mod"].HorizontalFitStyle'
        value: ~/FitStyle/FitToContent
```

Inserts `HorizontalFitStyle = ~/FitStyle/FitToContent` directly inside your title block.

### Remove the hover hint

```yaml
      - op: remove
        selector:
          kind: field
          by: path
          value: 'UISpecificOutGameWelcomeDescriptor.Components.[ElementName="YmbTitlefirst_mod"].Components.[BUCKSpecificHintableArea]'
```

Removes the `BUCKSpecificHintableArea` entry from `Components` while keeping the title intact.

### Copy a block and hook it up

```yaml
      - op: copy
        selector:
          kind: object
          by: name
          value: UISpecificOutGameWelcomeDescriptor
        destination:
          name: FirstModWelcomeDescriptor
      - op: modify
        selector:
          kind: field
          by: path
          value: UISpecificOutGameWelcomeViewDescriptor.MainComponentDescriptor
        value: ~/FirstModWelcomeDescriptor
      - op: modify
        selector:
          kind: field
          by: path
          value: 'FirstModWelcomeDescriptor.Components.[ElementName="YmbTitlefirst_mod"].TextSize'
        value:
          $string: '60'
```

Clones the welcome container, points `MainComponentDescriptor` at the copy (an unreferenced clone is just a well-formatted paperweight), and resizes the copy's title to `'60'`. When you copy unit or weapon descriptors that carry `DescriptorId = GUID:{...}`, add `reidentify: true` to `op: copy` so YMB generates a new, stable GUID. Remove those 3 operations when done so your `'40'` title returns.

## Checkpoint

Your `mods/first_mod/config/patch/` folder now looks like this:

```text
config/patch/
├── health.patch.yaml      Two-tank health multiplier (15 HP with local 1.5× override)
├── title-size.patch.yaml  Depends on welcome_title (TextSize = '40')
└── welcome.patch.yaml     Welcome title + hover tooltip + native localisation
```

Run `.\YMB.exe sync --mod first_mod --yes` and `GenerateMod.bat` to see your sleeker title, hover tooltip, and 15-HP Abrams pair in WARNO!

### Try it yourself

Temporarily disable `welcome_title` in `.ymb/config.yaml` and run `.\YMB.exe explain --mod first_mod` (or `build --mod first_mod`). Watch YMB immediately catch that `ui.title_size` depends on the disabled patch instead of failing silently in-game. Re-enable `welcome_title`, then move to [Lesson 6](06-combine-projects.md).

← [4. Calculate from current game values](04-calculations.md) · [Course index](../README.md#beginner-course) · Next: [6. Add an optional training project](06-combine-projects.md) →
