"""Write plugin<TAB>command lines (commands and aliases) from the extender TSVs.

usage: gen_extender_list.py <out> <label>=<tsv> ...
"""
import csv, sys
out = open(sys.argv[1], 'w', encoding='utf-8', newline='\n')
out.write('# Script-extender commands (name and alias) from the FusionPapyrus command tables (docs/*_functions.tsv).\n')
out.write('# A call to one with no function-map entry becomes a per-statement `B21 unconverted` stub, not a failed script.\n')
seen = set()
for spec in sys.argv[2:]:
    label, path = spec.split('=', 1)
    for row in csv.DictReader(open(path, encoding='utf-8'), delimiter='\t'):
        for name in (row['command'], row.get('alias') or ''):
            name = name.strip()
            if name and name.lower() not in seen:
                seen.add(name.lower())
                out.write(f'{label}\t{name}\n')
print(len(seen))
