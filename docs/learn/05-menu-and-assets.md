# 5. Finish the menu and own its assets

[All documentation](../README.md#beginner-course)

| Previous | You are here | Next |
| --- | --- | --- |
| [4. Calculate from current game values](04-calculations.md) | Learn · 5. Finish the menu and own its assets | [6. Add an optional training project](06-combine-projects.md) |

**Goal:** Polish your welcome screen (better tooltip + sleeker font size), move its localisation CSV under the `welcome_title` patch so the file toggles on/off with the feature, and test `add`, `remove`, and `copy` operations. Keep Lesson 4's two-tank health patch and `healthMultiplier: 1.5` untouched.

## How the welcome title reaches the screen

```mermaid
flowchart LR
    A["ymb.mod.yaml name + description"] --> B["INTERFACE_OUTGAME.csv"]
    B --> C["titleToken + detailToken"]
    C --> D["BUCKTextDescriptor"]
    D --> E["WARNO welcome screen"]
```

## Step 1: Give the title a useful hover tooltip

Open `mods/first_mod/config/ymb.mod.yaml` and update `description` (keep `id`, `name`, and your tokens):

```text
description: "Base training: M1A1 and M1IP gain 50% health."
```

*(Note the quotes — YAML requires quotes whenever a value contains `: `.)*

## Step 2: Resize the title in a dependent patch

Create `mods/first_mod/config/patch/ui/title-size/ymb.patch.yaml`:

```yaml
version: 3
id: ui.title_size
name: Smaller welcome title
scope: prod
dependsOn:
  - welcome_title
targets:
  - file: GameData/UserInterface/Use/OutGame/UISpecificOutGameWelcomeView.ndf
    operations:
      - op: modify
        selector:
          kind: field
          by: path
          value: UISpecificOutGameWelcomeDescriptor.Components.[ElementName="YmbTitlefirst_mod"].TextSize
        value:
          $string: '40'
```

Two important tricks here:
- `dependsOn: [welcome_title]` guarantees the title block exists *before* we resize it.
- `$string: '40'` forces quotes in NDF (`'40'`) because WARNO expects `TextSize` to be text, not a number.

Run `.\YMB.exe explain --mod first_mod` and `.\YMB.exe build --mod first_mod`. Check the preview `UISpecificOutGameWelcomeView.ndf` (`TextSize` is now `'40'`) and preview CSV (hover text updated).

## Step 3: Let the text asset follow the feature

Right now the CSV lives in `config/replace/`, which means it always ships even if someone disables `welcome_title`. Let's make `welcome_title` own it directly!

1. **Move** `mods/first_mod/config/replace/GameData/Localisation/${modRootName}/INTERFACE_OUTGAME.csv` into `mods/first_mod/config/patch/welcome/assets/INTERFACE_OUTGAME.csv` (delete the empty old folder under `replace/` — leaving both copies creates two owners fighting over one file).
2. Replace `mods/first_mod/config/patch/welcome/ymb.patch.yaml` with:

```yaml
version: 3
id: welcome_title
name: Welcome title
scope: prod
files:
  - op: copy
    source:
      root: patch
      path: assets/INTERFACE_OUTGAME.csv
    destination: GameData/Localisation/${modRootName}/INTERFACE_OUTGAME.csv
    expect:
      files: 1
targets:
  - file: GameData/UserInterface/Use/OutGame/UISpecificOutGameWelcomeView.ndf
    operations:
      - op: add
        selector:
          kind: collection
          by: path
          value: UISpecificOutGameWelcomeDescriptor.Components
        value:
          $raw: |
            BUCKTextDescriptor
            (
                ElementName = "YmbTitlefirst_mod"
                ComponentFrame = TUIFramePropertyRTTI
                (
                    MagnifiableWidthHeight = [1500.0, 90.0]
                    AlignementToAnchor = [0.5, 0.15]
                    AlignementToFather = [0.5, 0.15]
                )
                ParagraphStyle = TParagraphStyle
                (
                    VerticalAlignment = ~/UIText_VerticalCenter
                    Alignment = ~/UIText_Center
                )
                TextColor = "ListeExcel/Cartouche"
                TextSize = "50"
                TextStyle = "Default"
                TypefaceToken = "UIMainFont"
                TextDico = ~/LocalisationConstantes/dico_interface_outgame
                TextToken = "${titleToken}"
                Components = [
                    BUCKSpecificHintableArea
                    (
                        HintTitleToken = "${titleToken}"
                        HintBodyToken = "${detailToken}"
                        DicoToken = ~/LocalisationConstantes/dico_interface_outgame
                    ),
                ]
            )
```

Build again — the preview CSV lands at the exact same destination, now cleanly tied to `welcome_title`.

## Step 4: Quick lab — try `add`, `remove`, and `copy`

Try each snippet below by temporarily appending it at the bottom of `welcome/ymb.patch.yaml` (aligned at 6 spaces with `- op: add`), running `build`, inspecting the preview `UISpecificOutGameWelcomeView.ndf`, and then removing it before the next test.

### Add a field

```yaml
      - op: add
        selector:
          kind: field
          by: path
          value: UISpecificOutGameWelcomeDescriptor.Components.[ElementName="YmbTitlefirst_mod"].HorizontalFitStyle
        value: ~/FitStyle/FitToContent
```

Inserts `HorizontalFitStyle = ~/FitStyle/FitToContent` directly inside your title block.

### Remove the hover hint

```yaml
      - op: remove
        selector:
          kind: field
          by: path
          value: UISpecificOutGameWelcomeDescriptor.Components.[ElementName="YmbTitlefirst_mod"].Components.[BUCKSpecificHintableArea]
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
          value: FirstModWelcomeDescriptor.Components.[ElementName="YmbTitlefirst_mod"].TextSize
        value:
          $string: '60'
```

Clones the welcome container, wires `MainComponentDescriptor` to point at the copy (an unreferenced clone is just a well-formatted paperweight), and resizes the copy's title to `'60'`. Remove those 3 operations when done so your clean `'40'` title returns.

## Checkpoint

Your `mods/first_mod/config/patch/` folder now looks like this:

```text
config/patch/
├── gameplay/health/        Two-tank health multiplier
├── ui/title-size/          Depends on welcome_title (TextSize = '40')
└── welcome/
    ├── ymb.patch.yaml      Title + asset copy
    └── assets/INTERFACE_OUTGAME.csv
```

Run `sync --mod first_mod --yes` and `GenerateMod.bat` to see your sleeker title, hover tooltip, and 15-HP Abrams pair in WARNO!

### Try it yourself

Temporarily disable `welcome_title` in `.ymb/config.yaml` and run `.\YMB.exe explain --mod first_mod`. Watch YMB immediately catch that `ui.title_size` depends on the disabled patch instead of failing silently in-game. Re-enable `welcome_title`, then move to [Lesson 6](06-combine-projects.md).

| Previous | You are here | Next |
| --- | --- | --- |
| [4. Calculate from current game values](04-calculations.md) | Learn · 5. Finish the menu and own its assets | [6. Add an optional training project](06-combine-projects.md) |
