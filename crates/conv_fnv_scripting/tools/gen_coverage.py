"""NVSE_FUNCTION_COVERAGE.md from NVSE_FUNCTIONS.md (library table), the generated map YAML and the unmapped list.

usage: gen_coverage.py <NVSE_FUNCTIONS.md> <nvse_script_functions.yaml> <unmapped.tsv> <extender_commands.tsv> <out.md>
The JIP LN / JohnnyGuitar / SUP tables come from docs/{jip,jg,sup}_functions.tsv next to NVSE_FUNCTIONS.md.
"""
import csv, os, re, sys, collections

doc, yaml_path, unmapped_path, ext_path, out_path = sys.argv[1:6]
mapped = {}
for m in re.finditer(r'^([A-Za-z_][\w]*)(/\d+)?:\n  (papyrus|expansion|rewrite): "?([^"\n]*)"?', open(yaml_path, encoding='utf-8').read(), re.M):
    mapped.setdefault(m.group(1).lower(), (m.group(1), 'papyrus' if m.group(3) == 'expansion' else m.group(3),
                                           'statement block' if m.group(3) == 'expansion' else m.group(4)))
unmapped = dict(line.rstrip('\n').split('\t', 1) for line in open(unmapped_path, encoding='utf-8') if line.strip())
unmapped = {k.lower(): v for k, v in unmapped.items()}

SYNTAX = {
    'let': '`let x := v`, `let a[k] := v`, compound `+= -= *= /= ^= %=` -> assignment (arrays through ar_Assign / ar_SetAt)',
    'eval': '`eval` / `if eval (...)` -> the expression itself',
    'while': '`while ... loop` -> Papyrus `While`',
    'loop': 'closes `while` / `foreach`',
    'foreach': '`foreach e <- arr` -> While over ar_Keys with the {key, value} element map; `foreach c <- s` walks characters',
    'continue': 'Bool flag; the rest of the pass is guarded',
    'break': 'Bool flag in the loop condition; the rest of the pass is guarded',
    'tostring': '`$x` / `ToString x` -> `x as String`; forms -> sv_Construct("%n", x)',
    'typeof': '`TypeOf a[k]` -> ar_TypeAt(a, k)',
    'function': '`Begin Function {args}` -> `<T> Function Call(args) Global` on the UDF script',
    'call': '`call Udf args` -> `<UDF class>.Call(args)` (UDF bound from the SCRO SCPT); unresolved UDF -> stub',
    'setfunctionvalue': 'assigns the UDF result, returned at the end of `Call`',
}

rows = []
in_table = False
for line in open(doc, encoding='utf-8'):
    if line.startswith('| Command | NVSE signature'):
        in_table = True
        continue
    if in_table and line.startswith('|---'):
        continue
    if in_table and line.startswith('| '):
        cells = [c.strip() for c in line.strip().strip('|').split(' | ')]
        if len(cells) >= 5:
            rows.append(cells)
        continue
    in_table = False

counts = collections.Counter()
lines = []
for command, signature, kind, call, notes in [r[:5] for r in rows]:
    key = command.lower()
    if key in mapped:
        name, shape, template = mapped[key]
        status = 'mapped' if shape == 'papyrus' else 'dropped'
        target = f'`{template}`' if shape == 'papyrus' else 'comment (no-op in Papyrus)'
    elif key in SYNTAX:
        status, target = 'syntax', SYNTAX[key]
    elif key in unmapped:
        status, target = 'stub', unmapped[key]
    elif kind == 'Fallout 4 / F4SE equivalent':
        status, target = 'stub', f'not wired: FO4/F4SE equivalent ({call or notes})'.replace('|', '/')
    elif kind == 'not applicable in Fallout 4':
        status, target = 'stub', f'not applicable: {notes}'.replace('|', '/')
    elif kind == 'pending':
        status, target = 'stub', f'library pending: {notes}'.replace('|', '/')
    elif kind == 'converter construct':
        status, target = 'stub', f'converter construct not done: {notes}'.replace('|', '/')
    else:
        status, target = 'stub', f'not in the converter map ({kind})'
    counts[status] += 1
    lines.append(f'| {command} | {kind} | {status} | {target} |')

PLUGIN_TABLES = [('JIP LN', 'jip'), ('JohnnyGuitar', 'jg'), ('SUP', 'sup'), ('AnhNVSE', 'anh')]
plugin_rows, plugin_counts = {}, {}
for label, stem in PLUGIN_TABLES:
    path = os.path.join(os.path.dirname(doc), f'{stem}_functions.tsv')
    rows_, counts_ = [], collections.Counter()
    for r in list(csv.reader(open(path, encoding='utf-8'), delimiter='	'))[1:]:
        if len(r) < 6:
            continue
        name, alias = r[1], r[2]
        key = next((k for k in (name.lower(), alias.lower()) if k in mapped), None)
        if key:
            status, target = 'mapped', f'`{mapped[key][2]}`'
        else:
            status, target = 'stub', unmapped.get(name.lower(), 'not in the library spec')
        counts_[status] += 1
        rows_.append(f'| {name} | {status} | {target.replace("|", "/")} |')
    plugin_rows[label], plugin_counts[label] = rows_, counts_

ext = collections.Counter(line.split('\t')[0] for line in open(ext_path, encoding='utf-8') if not line.startswith('#') and line.strip())

with open(out_path, 'w', encoding='utf-8', newline='\n') as f:
    f.write('# xNVSE function coverage (FNV -> FO4 Papyrus over Fusion:NVSE)\n\n')
    f.write('Every core xNVSE 6.4.9 command, how the FNV/FO3 script converter lowers it, and the plugin commands it stubs.\n')
    f.write('Companion of `GECK_FUNCTION_COVERAGE.md`.\n\n')
    f.write('- **Library**: `mods/fusion-papyrus-fo4` `Scripts/Source/User/Fusion/NVSE.psc` (fixture copy:\n')
    f.write('  `crates/conversion/src/test_fixtures/legends_natives/Fusion/NVSE.psc`); command table and kinds from its\n')
    f.write('  `docs/NVSE_FUNCTIONS.md` / `docs/nvse_functions.tsv`.\n')
    f.write('- **Map**: `src/data/nvse_script_functions.yaml`, generated from NVSE.psc + nvse_functions.tsv: one entry per declared\n')
    f.write('  function plus `Name/N` entries for omitted optional arguments; reference commands pass `{self}`; format-string\n')
    f.write('  commands (`PrintToConsole "%g" x`) wrap their text in `sv_Construct`; in-place string commands (`sv_Erase s 0 3`)\n')
    f.write('  assign back (`s = Fusion:NVSE.sv_Erase(s, 0, 3)`).\n')
    f.write('- **Stub**: `src/data/extender_commands.tsv` lists every xNVSE, JIP LN, JohnnyGuitar, SUP and AnhNVSE command. A call to one\n')
    f.write('  with no map entry (or an arity the library does not take) turns only its own statement into\n')
    f.write('  `; B21 unconverted: script translation stub: <plugin> command \'<name>\' ...` (counted as a loss), even in strict\n')
    f.write('  object scripts. Everything else in the script still converts.\n')
    f.write('- **Status**: `mapped` (Fusion:NVSE call), `syntax` (lowered by the parser/lowering, no runtime function),\n')
    f.write('  `dropped` (statement becomes a comment), `stub` (per-statement stub, reason given).\n')
    f.write('- Tests: `function_map::tests::nvse_syntax_lowers_and_compiles`, `unprovided_extender_calls_become_per_statement_stubs`,\n')
    f.write('  `nvse_user_defined_functions_lower_and_compile`, `nvse_map_entries_name_declared_library_functions`,\n')
    f.write('  `extender_map_entries_lower_and_compile` (every entry of every plugin, every arity).\n')
    f.write('- Regenerate: `uv run python tools/gen_nvse_map.py <library root> src/data/nvse_script_functions.yaml <unmapped.tsv>`, then\n')
    f.write('  `uv run python tools/gen_coverage.py <library root>/docs/NVSE_FUNCTIONS.md src/data/nvse_script_functions.yaml <unmapped.tsv> src/data/extender_commands.tsv NVSE_FUNCTION_COVERAGE.md`.\n\n')
    f.write('## Summary\n\n')
    f.write(f'Core xNVSE commands: {sum(counts.values())}. mapped {counts["mapped"]}, syntax {counts["syntax"]}, '
            f'dropped {counts["dropped"]}, stub {counts["stub"]}.\n\n')
    f.write('Fusion:NVSE functions declared in NVSE.psc and mapped (incl. the 15 Fusion extensions used by the syntax lowering): '
            f'{len({v[2].split("(")[0] for v in mapped.values() if v[1] == "papyrus" and v[2].startswith("Fusion:NVSE.")})}.\n\n')
    f.write('Plugin commands (JIP LN, JohnnyGuitar, SUP and AnhNVSE are post-1.0 plugins): `Fusion:JIP` / `Fusion:JohnnyGuitar` / `Fusion:SUP` / `Fusion:Anh`\n')
    f.write('natives and the commands with a Fallout 4 / F4SE / Fusion equivalent are mapped like xNVSE; the rest is stubbed per statement: '
            + '; '.join(f'{label} {sum(c.values())} commands, mapped {c["mapped"]}, stub {c["stub"]}' for label, c in plugin_counts.items()) + '.\n\n')
    f.write('NVSE syntax supported: `array_var`, `string_var`, `let` / `:=` / compound assignment, `a[k]` / `a->k` reads and\n')
    f.write('writes, `ar_Erase a[lo:hi]` slices, `[...]` array and `{k::v}` map literals, `k::v` pair arguments, `$x` / `ToString`,\n')
    f.write('`^`, `eval` / `if eval`, `while`/`loop`, `foreach x <- arr|string`, `break` / `continue`, `Begin Function {args}`,\n')
    f.write('`SetFunctionValue`, `call`, inline `int x := expr`.\n\n')
    f.write('Not supported (statement becomes a stub/`B21 unconverted` comment in lenient scripts, fails a strict one):\n')
    f.write('`foreach` over a container reference, slices outside `ar_Erase`, inline lambdas (`Begin Function` inside an\n')
    f.write('expression), UDF-taking commands (`ar_Filter`, `ForEachInList`, `CallAfterSeconds`, event handlers), `Label`/`Goto`.\n\n')
    f.write('## Core xNVSE commands\n\n| Command | Library kind | Status | Target / reason |\n|---|---|---|---|\n')
    f.write('\n'.join(lines) + '\n')
    for label, rows_ in plugin_rows.items():
        f.write(f'\n## {label} commands\n\n| Command | Status | Target / reason |\n|---|---|---|\n')
        f.write('\n'.join(rows_) + '\n')
print(counts, {k: dict(v) for k, v in plugin_counts.items()})
