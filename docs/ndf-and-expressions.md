# NDF Patches & Expressions Reference

[All documentation](README.md)

Every NDF file YMB writes is parsed again and syntax-checked before it is saved. Invalid NDF or a broken selector stops the build and shows the file, line, column, and a source excerpt with a `^` marker.

## Target structure

```yaml
targets:
  - file: GameData/Generated/Gameplay/TacticalUnits.ndf
    expect:
      referenced: [MyNewDescriptor]   # optional: fail unless an output NDF file references these names
    operations:
      - ...
```

## Selectors

| `kind` | `by` | Example |
| --- | --- | --- |
| `object` | `name` | `value: Descriptor_Unit_M1A1_Abrams_US` |
| `object` | `index` | `value: 0` (0-based top-level object index) |
| `object` | `match` | `where: { Name: "'Tank'" }` |
| `field` | `path` | `value: Descriptor_Unit_M1A1_Abrams_US.ModulesDescriptors.[TBaseDamageModuleDescriptor].MaxPhysicalDamages` |
| `collection` | `path` | `value: UISpecificOutGameWelcomeDescriptor.Components` |

A path can start with `@type:<Type>` instead of an object name to select the only top-level object of that type, such as `@type:TInitialisationGameDistanceUnits.LBUToGRUConversionFactor`. This also works in `readValues` paths.

### Path syntax for list entries

Inside a field or collection path, wrap list-entry selectors in `[...]`:

| Segment | Matches |
| --- | --- |
| `[TBaseDamageModuleDescriptor]` | The entry of type `TBaseDamageModuleDescriptor` |
| `[ElementName="MyTitle"]` | The entry whose `ElementName` field equals `"MyTitle"` |
| `[ElementName~="MyTitle"]` | Same, but ignores differences in whitespace and quote style |
| `[value=$/GFX/Weapon/MyWeapon]` | The entry whose whole value is `$/GFX/Weapon/MyWeapon` (for lists of references or plain values) |
| `[0]` | The entry at 0-based index `0` |
| `[TWeaponDescriptor#1]` | The second matching entry (occurrences start at `#0`) |

*(Quote YAML strings that contain `[` inside flow maps `{ ... }`.)*

## Single operations

| `op` | Purpose | Key fields |
| --- | --- | --- |
| `modify` | Change one field (`value`) or several fields of an object (`changes: { Field: Val }`) | `selector`, `value` or `changes`, `leadingComment`, `allowNoChange` |
| `add` | Add a top-level block (no `selector`), a missing object field (`kind: field`), or collection entries (`kind: collection`) | `selector?`, `value`, `position: { mode, anchor? }`, `leadingComment`, `allowNoChange` |
| `remove` | Remove a top-level block, an object field, or a collection entry | `selector`, `leadingComment`, `allowNoChange` |
| `copy` | Clone a named top-level block under a new name | `selector`, `destination: { name }`, `reidentify: true` (stable new `GUID:{...}` values), `leadingComment`, `allowNoChange` |

### Special values

- `{"$raw": "TMyType( Foo = 1 )"}` writes literal NDF instead of a quoted string.
- `{"$string": "40"}` writes a quoted NDF string (`'40'`) where YAML would read a number.
- `position: { mode: start | end | before | after, anchor: "ExistingName" }` controls where a top-level or collection `add` inserts. `anchor` is only for `before` and `after`.
- `allowNoChange: "Reason"` accepts an edit that changes nothing, reporting `I4` instead of the `W8` warning.

## `bulk` operations

Find and edit many NDF blocks in one pass:

```yaml
- op: bulk
  recursive: false              # true also matches objects nested inside top-level blocks
  match:
    mode: all                   # all (AND) | any (OR)
    conditions:
      - on: type                # name | type | text | field
        is: equals              # equals | contains | startsWith | endsWith | notEquals | notContains | hasEntry | lacksEntry
        value: TEntityDescriptor
      - on: name
        is: startsWith
        value:                  # a list matches if any value matches
          - Descriptor_Unit_M1A1_
          - Descriptor_Unit_M1IP_
      - on: field
        field: Nationalite
        is: equals
        value: ECoalition/NATO
    exclude:                    # optional: skip a block if ANY of these match
      - on: name
        is: contains
        value: _CMD_
  expect:
    minBlocks: 2                # fail if fewer blocks match (default 1)
  edits:
    - field: MaxPhysicalDamages
      multiply: 1.5
      minChanges: 2
    - mapEntry: EVisionRange/Standard
      set: 5000.0
      minChanges: 1
    - list: ModulesDescriptors
      insert:
        value: { $raw: "~/MyExtraModule" }
        position: end           # start | end
      minChanges: 1
  allowAlreadySatisfied: false  # true accepts targets that already hold the requested value
  strictNoChange: false         # true fails (instead of warning) when an edit changes nothing
```

`exclude` is most useful with `mode: any`, where every condition is an alternative but some blocks must still be left alone.

Edit targets: `field`, `mapEntry`, `list`.
Edit actions:
- `set`: set a field or map entry
- `multiply`: multiply a plain number (integers stay integers, decimals stay decimals)
- `insert: { value, position: start | end }`: add an entry to a `list`
- `removeEntry: "expr"`: remove the matching entry from a `list` (ignores differences in whitespace and quote style)
- `setEntry: { index, value }`: replace the entry at a 0-based `index` in a `list` (negative indexes count from the end, so `-1` is the last entry)
- `trailingComment`: add a comment after the edited value

## `forEach` loops

Repeat operations for each item in a list:

```yaml
- forEach: ${units}
  as: unit
  do:
    - op: modify
      selector:
        kind: field
        by: path
        value: '${unit.descriptor}.ModulesDescriptors.[TBaseDamageModuleDescriptor].MaxPhysicalDamages'
      value: ${round(unit.baseHealth * healthMultiplier)}
```

Inside `do`, `${<as>}` holds the current item and `${<as>Index}` holds its 0-based index.

## `${...}` expressions & built-in helpers

Expressions work across config keys (except `configVersion` and `id`), paths, `localisation:`, and NDF edits. Use them inside YAML strings (`"${a} units"`) or as a whole YAML value (`value: ${round(hp * 1.5)}`), where they keep their type (number, boolean, list, or object).

- **Operators:** `+ - * / %`, `== != < <= > >=`, `&& || !`, `cond ? a : b`, `obj.key`, `list[0]`.
- `a || b` returns `a` if it is truthy, otherwise `b`. Use it for fallbacks such as `${mod.description || 'Built with YMB.'}`. `a && b` returns `a` if it is falsy, otherwise `b`.

| Helper | Description |
| --- | --- |
| `round(x)` | Round to the nearest integer, with ties toward positive infinity (`round(12.5)` → `13`, `round(-1.5)` → `-1`) |
| `decimal(x)` | Format a number as a decimal float |
| `len(x)` | Length of a string, array, or object |
| `majorMinor(ver)` | Trim a version string to `major.minor` (`majorMinor("2.9.1")` → `"2.9"`, `majorMinor("v2.9.1-beta.1")` → `"2.9"`) |
| `split(text, sep)` | Split a string by `sep` into an array of strings (empty `sep` splits into individual characters) |
| `slice(val, start, end?)` | Slice a string or array by character or element index (supports negative indexes; `end` defaults to the length) |
| `replace(text, from, to)` | Replace every occurrence of `from` with `to` in `text` |
| `trim(text)` / `lower(text)` / `upper(text)` | Trim surrounding whitespace or convert string case |
| `join(list, sep)` / `concat(a, b, ...)` | Join string lists or concatenate arrays |
| `repeat(val, count)` | Repeat `val` `count` times into an array |
| `sum(list)` | Sum numeric values in a list |
| `numbers(list)` / `integers(list)` / `nonNegativeNumbers(list)` | Validate & coerce numeric lists |
| `csv(s)` | Escape and double-quote a string for WARNO semicolon CSV rows |
| `range(stop)` / `range(start, stop, step?)` | Generate integer sequences |
| `pluck(objects, key)` | Extract one field from each object in a list |
| `cartesian(left, right, template?)` | Cartesian product of two lists (with optional template expression) |
