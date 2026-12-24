"""Generate the extender function-map YAML (xNVSE, JIP LN, JohnnyGuitar, SUP, AnhNVSE) from the FusionPapyrus library.

usage: gen_nvse_map.py <library root> <out.yaml> <out_unmapped.tsv>
  <library root> = mods/fusion-papyrus-fo4 (or a copy of it): reads Scripts/Source/User/Fusion/
  {NVSE,JIP,JohnnyGuitar,SUP,Anh}.psc and docs/{nvse,jip,jg,sup,anh}_{functions.tsv,spec.txt}. Re-run it whenever the library
  gains natives.

Two sources per command, library first:
  1. a function the plugin's .psc declares -> a `Fusion:<Namespace>.<Name>(...)` call (`Name/N` entries for omitted
     optional arguments, `{self}` for the calling reference, format-string wrapping, array-handle returns);
  2. a command whose spec row says `fo4:` -> the translation in EQUIVALENTS below (Fallout 4 / F4SE / Fusion call).
Everything else lands in <out_unmapped.tsv> with the reason (the converter stubs those statements).
A name defined by an earlier plugin (xNVSE, JIP, JG, SUP, Anh order) wins.
"""
import csv, re, sys
from pathlib import Path

lib = Path(sys.argv[1])
out_yaml, out_unmapped = sys.argv[2:4]
# `anh`: add only that plugin's entries to the existing out_yaml (the other plugins' inputs are not re-read).
APPEND = sys.argv[4] if len(sys.argv) > 4 else None
PLUGINS = [  # (spec/tsv stem, psc namespace, tsv/spec file prefix)
    ('nvse', 'NVSE'), ('jip', 'JIP'), ('jg', 'JohnnyGuitar'), ('sup', 'SUP'), ('anh', 'Anh')]

ACTIVE = [p for p in PLUGINS if not APPEND or p[0] == APPEND]
KIND = {'Int': 'int', 'Float': 'float', 'Bool': 'bool', 'String': 'string', 'Var': 'var',
        'Form': 'formkey', 'ObjectReference': 'object_reference', 'Actor': 'object_reference',
        'Quest': 'quest', 'Faction': 'faction', 'ActorValue': 'actor_value'}
FORMLIKE = ('Form', 'ObjectReference', 'Actor', 'ActorBase')
SELF = {'Actor': '{self} as Actor', 'ActorBase': '({self} as Actor).GetActorBase()'}
NO_CAST = {'Form', 'ObjectReference', 'Quest', 'Faction', 'Int', 'Float', 'Bool', 'String', 'Var', 'ActorValue'}
RET = {None: 'void', 'Int': 'int', 'Float': 'float', 'Bool': 'bool', 'String': 'string', 'Form': 'formkey',
       'Ammo': 'formkey', 'Actor': 'actor'}
# NVSE commands whose Int result is an array handle (the tsv return type `Array` adds the rest).
ARRAY_RET = {'ar_construct', 'ar_sort', 'ar_sortalpha', 'ar_keys', 'ar_copy', 'ar_deepcopy', 'ar_null', 'ar_list',
             'ar_map', 'ar_range', 'ar_init', 'ar_unique', 'sv_split', 'getallmodlocaldata', 'getusertime',
             'getpressedkeys', 'getbasefactions', 'getbaseranks', 'getlistforms', 'ar_getarrayat', 'ar_assign'}
# Format-string commands: the script gives "fmt" + up to 20 args; the library takes the finished text.
FORMAT = {'printtoconsole', 'print', 'debugprint', 'printdebug', 'messageex', 'messageboxex', 'messageexalt', 'setuistringex',
          'insertnode', 'attachmodel'}
# Commands that edit a string_var in place: the converter assigns the result back to that argument.
ASSIGN_BACK = {'sv_erase': 0, 'sv_insert': 1, 'sv_replace': 1, 'sv_trim': 0}

DECL = re.compile(r'^(?:(\w+(?:\[\])?)\s+)?Function\s+(\w+)\((.*?)\)(.*)$', re.M)


def parse_psc(path):
    funcs = {}
    for m in DECL.finditer(path.read_text(encoding='utf-8')):
        ret, name, params = m.group(1), m.group(2), m.group(3)
        ps = []
        for p in [p.strip() for p in params.split(',') if p.strip()]:
            mm = re.match(r'(\w+(?:\[\])?)\s+(\w+)(\s*=\s*(.+))?$', p)
            ps.append((mm.group(1), mm.group(2), mm.group(4)))
        funcs[name.lower()] = (ret, name, ps)
    return funcs


def read_tsv(path):
    rows = list(csv.reader(open(path, encoding='utf-8'), delimiter='\t'))[1:]
    # category, command, alias, ref, return, params (the JIP header names differ, the columns do not)
    return {r[1].lower(): {'name': r[1], 'alias': r[2], 'ref': r[3] == 'ref', 'ret': r[4],
                           'params': [p.strip() for p in r[5].split(', ') if p.strip()]}
            for r in rows if len(r) > 5}


def read_spec(path):
    spec = {}
    for block in re.split(r'^== ', path.read_text(encoding='utf-8'), flags=re.M)[1:]:
        head, _, body = block.partition('\n')
        names, _, status = head.partition(' | ')
        for n in names.split(', '):
            spec[n.strip().lower()] = (status.strip(), body.strip())
    return spec


out, unmapped = [], {}
defined = set()
generated = 0


# Names the GECK / verified-pair maps already define (an alias such as NVSE's SetValue must not shadow GECK's).
HERE = Path(__file__).resolve().parent.parent / 'src'
RESERVED = {m.group(1).lower() for f in (HERE / 'data/fnv_to_fo4_script_functions.yaml', HERE / 'function_map.rs')
            for m in re.finditer(r'^([A-Za-z_]\w*)(?:/\d+)?:\s*$', f.read_text(encoding='utf-8'), re.M)}
# Commands fnv_script's lower_construct always lowers itself (UDF/handler arguments, the script's own plugin): a map
# entry for them would never be used. The handler registrations are read from its JIP_HANDLERS / JOHNNY_HANDLERS tables.
LOWER_RS = (HERE.parent.parent / 'fnv_script/src/lower.rs').read_text(encoding='utf-8')
LOWER_RS = LOWER_RS[LOWER_RS.index('const JIP_HANDLERS'):LOWER_RS.index('fn udf_class_arg')]
RESERVED |= {m.group(1).lower() for m in re.finditer(r'^\s*\("(\w+)", ', LOWER_RS, re.M)}
RESERVED |= {'seteventhandler', 'removeeventhandler', 'setscript', 'setscriptdisabled', 'showtextinputmenu', 'getselfmodindex'}
shadowed = set()


def emit(key, template, kinds, ret, extra='', expansion=False):
    if key.lower() in defined:
        return False
    if key.lower().split('/')[0] in RESERVED:
        shadowed.add(key.lower().split('/')[0])
        return False
    defined.add(key.lower())
    if expansion:
        body = ''.join(f'    {line}\n' for line in template.splitlines())
        out.append(f'{key}:\n  expansion: |\n{body}  arg_kinds: [{", ".join(kinds)}]\n  return_kind: {ret}\n{extra}')
    else:
        out.append(f'{key}:\n  papyrus: "{template}"\n  arg_kinds: [{", ".join(kinds)}]\n  return_kind: {ret}\n{extra}')
    return True


def library_entries(ns, funcs, tsv):
    """Entries for every function the plugin's .psc declares."""
    for lname, (ret, name, ps) in sorted(funcs.items()):
        row = tsv.get(lname)
        is_ref = bool(row and row['ref'])
        if ret and ret.endswith('[]'):
            unmapped.setdefault(lname, (name, f'returns {ret}: the command writes the results into named script variables'))
            continue
        tsv_array = bool(row and row['ret'] == 'Array')
        rk = 'array' if lname in ARRAY_RET or tsv_array else RET.get(ret, 'formkey')
        nvse_params = row['params'] if row else None
        self_index = None
        if is_ref:
            self_index = next((i for i, p in enumerate(ps) if p[0] in ('ObjectReference', 'Actor')), None)
            if self_index is None:
                unmapped.setdefault(lname, (name, 'reference command without a reference parameter'))
                continue
        elif (ns == 'JIP' and nvse_params and nvse_params[0] in ('AnyForm', 'ObjectID') and ps and ps[-1][0] == 'String'
              and len([p for p in ps if p[2] is None]) == len(nvse_params) + 1):
            # JIP's table leaves out a trailing string argument (`InsertNode Player 1 "Target|Node"`,
            # `SetBipedModelPathAlt armor 0 "path"`): the form is the script's first argument, not the calling reference.
            pass
        elif nvse_params is not None and len([p for p in ps if p[2] is None]) > len(nvse_params):
            # `ref.IsReference`: the form the command reads from the calling reference.
            self_index = next((i for i, p in enumerate(ps) if p[0] in FORMLIKE), None)
        # `form?` / `ref?` parameters default to the calling reference (`ref.GetType`, JIP AuxiliaryVariable*,
        # RefMapArray*): the omitted arities pass `{self}` there.
        owner_index = None
        if (self_index is None and nvse_params and nvse_params[-1].endswith('?') and len(nvse_params) == len(ps)
                and ps[-1][0] in FORMLIKE and ps[-1][2] in (None, 'None')):
            owner_index = len(ps) - 1
        if lname == 'setzoneowner':  # an omitted owner is the player (the library default), not the calling reference
            owner_index = None
        args, kinds, required = [], [], 0
        for i, (ty, pname, default) in enumerate(ps):
            if i == self_index:
                args.append(SELF.get(ty, '{self}'))
                continue
            n = len(kinds)
            if lname in FORMAT and ty == 'String' and i == max(j for j, q in enumerate(ps) if q[0] == 'String'):
                kinds.append('format')
                args.append(f'{{arg{n}}}')
                if default is None:
                    required = len(kinds)
                continue
            kind = KIND.get(ty, 'formkey')
            if ty == 'Int' and pname.startswith('aiArray'):
                kind = 'array'
            kinds.append(kind)
            args.append(f'{{arg{n}}}' if ty in NO_CAST else f'{{arg{n}}} as {ty}')
            if default is None and i != owner_index:
                required = len(kinds)
        # `defaults[n]` = text for the n-th script argument when omitted but a later one is given.
        defaults, n = {}, 0
        for i, (ty, pname, default) in enumerate(ps):
            if i == self_index:
                continue
            defaults[n] = '{self}' if i == owner_index else default
            n += 1
        extra = f'  assign_back: {ASSIGN_BACK[lname]}\n' if lname in ASSIGN_BACK else ''

        def call(count):
            if owner_index is None:
                used, n = [], 0
                for a in args:
                    if '{arg' in a:
                        if n >= count:
                            break
                        n += 1
                    used.append(a)
                return f'Fusion:{ns}.{name}({", ".join(used)})'
            used, n = [], 0
            for i, a in enumerate(args):
                if '{arg' in a:
                    if n < count:
                        used.append(a)
                    elif i == owner_index:
                        used.append(SELF.get(ps[owner_index][0], '{self}'))
                    else:
                        used.append(str(defaults[n]))
                    n += 1
                else:
                    used.append(a)
            return f'Fusion:{ns}.{name}({", ".join(used)})'

        # An implicit owner (the last script argument) fills in at every shorter arity.
        counts = list(range(required, len(kinds)))
        if owner_index is not None:
            counts = [c for c in counts if all(defaults[k] is not None for k in range(c, len(kinds)))]
        names = [name] + ([row['alias']] if row and row['alias'] else [])
        for nm in names:
            emit(nm, call(len(kinds)), kinds, rk, extra)
            for count in counts:
                emit(f'{nm}/{count}', call(count), kinds[:count], rk, extra)
    return


# --------------------------------------------------------------------------------------------------------------------
# Fallout 4 / F4SE / Fusion equivalents: the argument translation per command (a `fo4:` row in the plugin's spec file).
# E(plugin, command, kinds, ret, template, optional=...) -- `kinds` are the script's arguments in order; `ignored`
# kinds are accepted and dropped. `optional` maps an argument index to the text used when the script omits it
# (None = that arity is not mapped); an omitted trailing argument ends the entry at that arity.
# --------------------------------------------------------------------------------------------------------------------
EQUIVALENTS = []


def E(plugin, command, kinds, ret, template, optional=None, required=None, expansion=False):
    EQUIVALENTS.append((plugin, command, kinds, ret, template, optional or {}, required, expansion))


# -- xNVSE ---------------------------------------------------------------------------------------------------------
# FO4 appends: the list cannot take an index, so it is accepted and dropped.
E('nvse', 'ListAddForm', ['formkey', 'formkey'], 'void', '({arg0} as FormList).AddForm({arg1})')
E('nvse', 'ListAddForm', ['formkey', 'formkey', 'ignored'], 'void', '({arg0} as FormList).AddForm({arg1})')
E('nvse', 'ListAddForm', ['formkey', 'formkey', 'ignored', 'int'], 'void',
  'If ({arg3}) == 0 || !({arg0} as FormList).HasForm({arg1})\n  ({arg0} as FormList).AddForm({arg1})\nEndIf',
  expansion=True)
E('nvse', 'IsModLoaded', ['string'], 'bool', 'Game.IsPluginInstalled({arg0})')
E('nvse', 'SetName', ['string', 'formkey'], 'void', '{arg1}.SetName({arg0})', required=2)
E('nvse', 'SetName', ['string'], 'void', '{self}.GetBaseObject().SetName({arg0})')


def weapon_setter(command, setter, kind, value='{arg0}'):
    """xNVSE `SetWeaponX value [weapon]`: the weapon form, else the calling actor's equipped weapon, else the calling
    reference's own base weapon (a weapon item script)."""
    E('nvse', command, [kind, 'formkey'], 'void',
      f'InstanceData.{setter}(({{arg1}} as Weapon).GetInstanceOwner(), {value})', required=2)
    E('nvse', command, [kind], 'void',
      'If {self} as Actor\n'
      f'  InstanceData.{setter}(({{self}} as Actor).GetInstanceOwner(41), {value})\n'
      'Else\n'
      f'  InstanceData.{setter}(({{self}}.GetBaseObject() as Weapon).GetInstanceOwner(), {value})\n'
      'EndIf', expansion=True)


weapon_setter('SetWeaponProjectile', 'SetProjectileOverride', 'formkey', '{arg0} as Projectile')
weapon_setter('SetAttackDamage', 'SetAttackDamage', 'int')
weapon_setter('SetWeaponFireRate', 'SetSpeed', 'float')
weapon_setter('SetWeaponClipRounds', 'SetAmmoCapacity', 'int')
# FNV weapons may take an ammo FormList; a Fallout 4 weapon takes one Ammo: the list's first entry.
E('nvse', 'SetWeaponAmmo', ['formkey', 'formkey'], 'void',
  'If {arg0} as FormList\n'
  '  InstanceData.SetAmmo(({arg1} as Weapon).GetInstanceOwner(), ({arg0} as FormList).GetAt(0) as Ammo)\n'
  'Else\n'
  '  InstanceData.SetAmmo(({arg1} as Weapon).GetInstanceOwner(), {arg0} as Ammo)\n'
  'EndIf', expansion=True)
E('nvse', 'GetWeaponAmmo', ['formkey'], 'formkey', 'InstanceData.GetAmmo(({arg0} as Weapon).GetInstanceOwner())')
E('nvse', 'GetWeaponAmmo', [], 'formkey', 'InstanceData.GetAmmo(({self} as Actor).GetInstanceOwner(41))')
E('nvse', 'AddSpellNS', ['formkey'], 'void', '({self} as Actor).AddSpell({arg0} as Spell, false)')
E('nvse', 'ListGetNthForm', ['formkey', 'int'], 'formkey', '({arg0} as FormList).GetAt({arg1})')
E('nvse', 'ListGetCount', ['formkey'], 'int', '({arg0} as FormList).GetSize()')
E('nvse', 'ListGetFormIndex', ['formkey', 'formkey'], 'int', '({arg0} as FormList).Find({arg1})',
  required=1, optional={1: '{self}'})
E('nvse', 'IsRefInList', ['formkey', 'formkey'], 'bool', '({arg0} as FormList).HasForm({arg1})',
  required=1, optional={1: '{self}'})
E('nvse', 'GetCurrentPackage', ['object_reference'], 'formkey', '({arg0} as Actor).GetCurrentPackage()',
  required=0, optional={0: '{self}'})
E('nvse', 'GetBaseObject', [], 'formkey', '{self}.GetBaseObject()')
E('nvse', 'GetName', ['formkey'], 'string', '{arg0}.GetName()', required=0, optional={0: '{self}.GetBaseObject()'})
E('nvse', 'GetWeight', ['formkey'], 'float', '{arg0}.GetWeight()', required=0, optional={0: '{self}.GetBaseObject()'})
E('jip', 'GetCurrentStablePackage', ['object_reference'], 'formkey', '({arg0} as Actor).GetCurrentPackage()',
  required=0, optional={0: '{self}'})
E('nvse', 'SetBaseItemValue', ['formkey', 'int'], 'void', '{arg0}.SetGoldValue({arg1})')
E('nvse', 'GetParentWorldspace', [], 'formkey', '{self}.GetWorldSpace()')
E('nvse', 'GetParentCell', [], 'formkey', '{self}.GetParentCell()')
E('nvse', 'IsPowerArmor', ['formkey'], 'bool',
  '{arg0}.HasKeyword(Game.GetFormFromFile(0x0004D8A1, \\"Fallout4.esm\\") as Keyword)',
  required=0, optional={0: '{self}.GetBaseObject()'})
E('nvse', 'SetModelPathEx', ['format', 'formkey'], 'void', '{arg1}.SetWorldModelPath({arg0})',
  required=1, optional={1: '{self}.GetBaseObject()'})
E('nvse', 'Pow', ['float', 'float'], 'float', 'Math.pow({arg0}, {arg1})')
E('nvse', 'LogicalAnd', ['int', 'int'], 'int', 'Math.LogicalAnd({arg0}, {arg1})')
E('nvse', 'Floor', ['float'], 'int', 'Math.Floor({arg0})')
# shortcut: a base NPC argument (not a reference) gives None; add a Fusion native if a script passes bases.
E('nvse', 'GetRace', ['object_reference'], 'formkey', '({arg0} as Actor).GetRace()', required=0, optional={0: '{self}'})
# Fallout 4 has no NPC height of its own: the reference scale stands for it (xNVSE reads the base's height).
E('nvse', 'GetNPCHeight', ['object_reference'], 'float', '{arg0}.GetScale()', required=0, optional={0: '{self}'})
E('nvse', 'SetNPCHeight', ['float', 'object_reference'], 'void', '{arg1}.SetScale({arg0})', required=1, optional={1: '{self}'})
E('nvse', 'GetRefVariable', ['string', 'formkey'], 'formkey', 'Fusion:NVSE.GetVariableForm({arg1}, {arg0})',
  required=1, optional={1: '{self}'})

# -- JIP LN --------------------------------------------------------------------------------------------------------
# Long 15 names the global as a form reference (`SetGlobalValue ALMetMorton 1`): the converter binds it to a property.
E('jip', 'SetGlobalValue', ['formkey', 'float'], 'void', '({arg0} as GlobalVariable).SetValue({arg1})')
E('jip', 'SetGlobalVariable', ['formkey', 'float'], 'void', '({arg0} as GlobalVariable).SetValue({arg1})')
E('jip', 'SetValueAlt', ['formkey', 'int'], 'void', '{arg0}.SetGoldValue({arg1})')
E('jip', 'fCos', ['float'], 'float', 'Math.cos({arg0})')
E('jip', 'fSin', ['float'], 'float', 'Math.sin({arg0})')
E('jip', 'fTan', ['float'], 'float', 'Math.tan({arg0})')
E('jip', 'fSqrt', ['float'], 'float', 'Math.sqrt({arg0})')
E('jip', 'fAtan2', ['float', 'float'], 'float', 'Fusion:NVSE.dATan2({arg0}, {arg1})')
E('jip', 'LeveledListAddForm', ['formkey', 'formkey', 'int', 'int', 'ignored'], 'void',
  'If ({arg0} as LeveledItem)\n'
  '  ({arg0} as LeveledItem).AddForm({arg1}, {arg2}, {arg3})\n'
  'ElseIf ({arg0} as LeveledActor)\n'
  '  ({arg0} as LeveledActor).AddForm({arg1}, {arg2})\n'
  'EndIf', expansion=True)
# `{arg0}` may name a form list: AddItem takes one too. The condition argument has no FO4 meaning.
E('jip', 'AddItemAlt', ['formkey', 'int', 'ignored', 'ignored', 'ignored'], 'void',
  '{self}.AddItem({arg0}, {arg1}, true)', required=1, optional={1: '1'})
E('jip', 'SetSpeedMult', ['int'], 'void',
  '({self} as Actor).SetValue(Game.GetForm(0x000002DA) as ActorValue, {arg0})', required=0, optional={0: '100'})
E('jip', 'IsSpellTargetAlt', ['formkey'], 'bool', 'Fusion:Geck.IsSpellTarget({self} as Actor, {arg0})')
E('jip', 'SwapTextureEx', ['object_reference', 'string', 'string', 'ignored'], 'void',
  'Fusion:Geck.SwapTextureOnRef({arg0}, {arg1}, {arg2})', required=3)
E('jip', 'IsInCombatWith', ['object_reference'], 'bool', 'Fusion:Geck.IsCombatTarget({self} as Actor, {arg0} as Actor)')
E('jip', 'GetGameDaysPassed', [], 'float', 'Utility.GetCurrentGameTime()')
E('jip', 'GetDistance3D', ['object_reference'], 'float', '{self}.GetDistance({arg0})')
E('jip', 'SetLinkedReference', ['object_reference'], 'void', '{self}.SetLinkedRef({arg0}, None)',
  required=0, optional={0: 'None'})
E('jip', 'SetInteractionDisabled', ['bool'], 'void', '{self}.BlockActivation({arg0})')
E('jip', 'GetCurrentWeather', [], 'formkey', 'Weather.GetCurrentWeather()')
E('jip', 'SetPosEx', ['float', 'float', 'float', 'ignored'], 'void', '{self}.SetPosition({arg0}, {arg1}, {arg2})',
  required=3)
E('jip', 'SetAngleEx', ['float', 'float', 'float', 'ignored'], 'void', '{self}.SetAngle({arg0}, {arg1}, {arg2})',
  required=3)
E('jip', 'CastImmediate', ['formkey', 'object_reference'], 'void', '({arg0} as Spell).Cast({self}, {arg1})',
  required=1, optional={1: 'None'})
E('jip', 'EquipItemAlt', ['formkey', 'bool', 'bool'], 'void',
  '({self} as Actor).EquipItem({arg0}, {arg1}, {arg2})', required=1, optional={1: 'false', 2: 'false'})
E('jip', 'UnequipItemAlt', ['formkey', 'bool', 'bool'], 'void',
  '({self} as Actor).UnequipItem({arg0}, {arg1}, {arg2})', required=1, optional={1: 'false', 2: 'false'})
E('jip', 'PushObject', ['float', 'float', 'float', 'float', 'ignored'], 'void',
  '{self}.ApplyHavokImpulse({arg0}, {arg1}, {arg2}, {arg3})', required=4)
E('jip', 'SetFullNameAlt', ['string', 'formkey'], 'void', '{arg1}.SetName({arg0})', required=2)
E('jip', 'SetFullNameAlt', ['string'], 'void', '{self}.GetBaseObject().SetName({arg0})')
E('jip', 'LNSetName', ['string', 'formkey'], 'void', '{arg1}.SetName({arg0})', required=2)
E('jip', 'LNSetName', ['string'], 'void', '{self}.GetBaseObject().SetName({arg0})')
E('jip', 'LNGetName', ['formkey'], 'string', '{arg0}.GetName()', required=0, optional={0: '{self}.GetBaseObject()'})
E('jip', 'MoveToEditorPosition', ['ignored'], 'void', '{self}.MoveToMyEditorLocation()', required=0)
E('jip', 'RemoveItemTarget', ['formkey', 'object_reference', 'int', 'bool'], 'void',
  '{self}.RemoveItem({arg0}, {arg2}, {arg3}, {arg1})', required=2, optional={2: '1', 3: 'false'})
E('jip', 'ToggleFirstPerson', ['int'], 'void',
  'If ({arg0}) != 0\n  Game.ForceFirstPerson()\nElse\n  Game.ForceThirdPerson()\nEndIf', expansion=True)
E('jip', 'ToggleImmortalMode', ['bool'], 'void', 'Debug.SetGodMode({arg0})', required=1)
E('jip', 'MoveToNode', ['object_reference', 'string', 'ignored', 'ignored', 'ignored'], 'void',
  '{self}.MoveToNode({arg0}, {arg1})', required=2)
E('jip', 'SetGameHour', ['float'], 'void', '(Game.GetForm(0x00000038) as GlobalVariable).SetValue({arg0})')
E('jip', 'SetActorVoiceType', ['formkey'], 'void', '({self} as Actor).SetOverrideVoiceType({arg0} as VoiceType)')
E('jip', 'GetActorVoiceType', [], 'formkey', '{self}.GetVoiceType()')
E('jip', 'ActorHasEffect', ['formkey'], 'bool', '({self} as Actor).HasMagicEffect({arg0} as MagicEffect)')
E('jip', 'GetKiller', [], 'actor', '({self} as Actor).GetKiller()')
E('jip', 'GetGameDifficulty', [], 'int', 'Game.GetDifficulty()')
E('jip', 'Console', ['format'], 'void', 'Fusion:Geck.Run(None, {arg0})')
E('jip', 'GetPCUsingIronSights', [], 'bool', 'Game.GetPlayer().IsInIronSights()')
E('jip', 'GetPCUsingScope', [], 'bool', 'Fusion:Actors.IsSighted(Game.GetPlayer())')
E('jip', 'TravelToRef', ['object_reference', 'ignored'], 'bool',
  '({self} as Actor).PathToReference({arg0}, 1.0)', required=1)
E('jip', 'DropAlt', ['formkey', 'int', 'ignored'], 'void', '{self}.DropObject({arg0}, {arg1})',
  required=1, optional={1: '1'})
E('jip', 'PlayIdleEx', ['formkey'], 'void', '({self} as Actor).PlayIdle({arg0} as Idle)')
E('jip', 'GetCurrentAmmoRounds', [], 'int', 'Fusion:Weapons.GetAmmoInClip({self} as Actor)')
E('jip', 'AttachAshPileEx', ['formkey'], 'void', '({self} as Actor).AttachAshPile({arg0})')
E('jip', 'IsInAir', [], 'bool', 'Fusion:FO76.IsInAir({self} as Actor)')
# FO4 Papyrus has no way to holster or hide a marker again: only the draw / show direction is mapped.
E('jip', 'SetWeaponOut', ['int'], 'void', 'If ({arg0}) != 0\n  ({self} as Actor).DrawWeapon()\nEndIf', expansion=True)
E('jip', 'SetMapMarkerVisible', ['int'], 'void', 'If ({arg0}) != 0\n  {self}.AddToMap(false)\nEndIf', expansion=True)

# -- JohnnyGuitar --------------------------------------------------------------------------------------------------
E('jg', 'SetCameraShake', ['float', 'float'], 'void', 'Game.ShakeCamera(None, {arg0}, {arg1})')
# Fallout 4's camera shake moves no HUD, so the no-shudder variant is the same call.
E('jg', 'SetCameraShakeNoHUDShudder', ['float', 'float'], 'void', 'Game.ShakeCamera(None, {arg0}, {arg1})')

# Commands whose FO4 equivalent exists but cannot be expressed as a call here; the reason goes to the unmapped list.
BLOCKED = {
    'IsButtonPressed': 'JIP passes an XInput button bitmask; F4SE Input.IsKeyPressed takes its own gamepad key codes: needs a Fusion:JIP native that decodes the mask',
    'StopSound': 'Sound.StopInstance needs the instance id Sound.Play returned: needs a Fusion:JIP native keyed by sound + reference',
    'DismemberLimb': 'FNV limb ids (0 torso .. 14 weapon) are not FO4 body part names: needs a Fusion:JIP native with the limb table',
    'SetWeaponCritDamage': 'FNV crit damage is a flat bonus, FO4 crit is a multiplier (SetCritMultiplier): no value-preserving conversion',
    'GetCurrentHealth': 'FNV item condition: FO4 items have no condition (GetItemHealthPercent is armor-instance state, not FNV health)',
    'GetEquippedCurrentHealth': 'FNV item condition: FO4 items have no condition',
    'GetHealth': 'FNV item condition: FO4 items have no condition',
    'SetHealth': 'FNV item condition: FO4 items have no condition',
    'GetEquippedWeaponModFlags': 'FNV three weapon-mod slots; FO4 uses OMODs: needs a per-weapon mod mapping',
    'SetEquippedWeaponModFlags': 'FNV three weapon-mod slots; FO4 uses OMODs: needs a per-weapon mod mapping',
    'GetWeaponSkill': 'returns an FO4 ActorValue form, not the FNV skill code the script compares against',
    'SetVariable': 'needs the converted script object of the calling reference: converter (lowering) work, not a library call',
    'GetVariable': 'needs the converted script object of the calling reference: converter (lowering) work, not a library call',
    'HasVariable': 'needs the converted script object of the calling reference: converter (lowering) work, not a library call',
    'GetRefs': 'returns an array of references by form type over a cell grid: needs a Fusion:NVSE native (spec: pending)',
    'GetRefsInCell': 'returns an array of references by form type over a cell: needs a Fusion:NVSE native (spec: pending)',
    'GetFirstRef': 'FNV cell iteration by form type: needs a Fusion:NVSE native (spec: pending)',
    'GetNextRef': 'FNV cell iteration by form type: needs a Fusion:NVSE native (spec: pending)',
    'GetInGrid': 'FNV cell iteration by form type: needs a Fusion:NVSE native (spec: pending)',
    'CallAfterSeconds': 'takes a user-defined function: converter (lowering) work (StartTimer + OnTimer)',
    'GetArrayValue': 'the return type depends on the element type (ar_GetFloatAt / GetStringAt / GetFormAt): converter (lowering) work',
    'GetLinkedChildren': 'returns an array handle; ObjectReference.GetRefsLinkedToMe returns an ObjectReference[]: needs a Fusion:JIP native',
    'GetTeammates': 'returns an array handle; Game.GetPlayerFollowers returns an Actor[]: needs a Fusion:JIP native',
    'GetEquippedEx': 'fills a form list from the equipped items: needs a Fusion:JIP native over Fusion:Actors.GetEquippedItems',
    'PushActorAwayAlt': 'JIP takes a direction vector and force; ObjectReference.PushActorAway takes the actor and a knockback force',
    'ModLogPrint': 'the JIP table lists one Integer parameter; the real (format string, log level) shape is not known: needs the library spec',
    'IsPlayerSwimming': 'Actor.IsSwimming is not in the FO4 / F4SE headers: needs a Fusion:NVSE native',
}


def check_equivalents(tsvs, specs, funcs_by_plugin):
    """Group the table by (plugin, command) and emit the entries; every command must be a `fo4:` spec row."""
    groups = {}
    for plugin, command, kinds, ret, template, optional, required, expansion in EQUIVALENTS:
        groups.setdefault((plugin, command.lower()), []).append((command, kinds, ret, template, optional, required, expansion))
    for (plugin, lname), variants in sorted(groups.items()):
        if lname in funcs_by_plugin[plugin]:
            continue  # the library declares it: the Fusion call wins
        status, body = specs[plugin].get(lname, (None, ''))
        assert status == 'fo4', f'{plugin} {lname}: the spec row is {status!r}, not fo4'
        assert lname in tsvs[plugin], f'{plugin} {lname}: not in the command table'
        alias = tsvs[plugin][lname]['alias']
        full = max(len(v[1]) for v in variants)
        for command, kinds, ret, template, optional, required, expansion in variants:
            required = len(kinds) if required is None else required
            for nm in [command] + ([alias] if alias else []):
                for count in range(required, len(kinds) + 1):
                    text = template
                    skip = False
                    for idx in range(len(kinds)):
                        if idx >= count:
                            if idx in optional and f'{{arg{idx}}}' in text:
                                text = text.replace(f'{{arg{idx}}}', optional[idx])
                            elif f'{{arg{idx}}}' in text:
                                skip = True
                    if skip:
                        continue
                    key = nm if count == full else f'{nm}/{count}'
                    emit(key, text, kinds[:count], ret, expansion=expansion)
    return groups


NS = {'nvse': 'NVSE', 'jip': 'JIP', 'jg': 'JohnnyGuitar', 'sup': 'SUP', 'anh': 'Anh'}
tsvs, specs, funcs_by_plugin = {}, {}, {}
base = lib / 'Scripts/Source/User/Fusion'
for stem, ns in ACTIVE:
    tsvs[stem] = read_tsv(lib / f'docs/{stem}_functions.tsv')
    specs[stem] = read_spec(lib / f'docs/{stem}_spec.txt')
    funcs_by_plugin[stem] = parse_psc(base / f'{ns}.psc')

for stem, ns in ACTIVE:
    library_entries(ns, funcs_by_plugin[stem], tsvs[stem])
library_count = len(out)
if not APPEND:
    check_equivalents(tsvs, specs, funcs_by_plugin)


def emit_dropped(stem):
    """Spec rows `na` of a plugin whose commands the library lists as having no Fallout 4 effect: the statement becomes
    a `; <name> dropped: <reason>` comment (rewrite: comment_out), not a per-statement stub."""
    kind = {'Float': 'float', 'Integer': 'int', 'ObjectID': 'formkey', 'AnyForm': 'formkey', 'String': 'string'}
    for lname, row in tsvs[stem].items():
        status, body = specs[stem].get(lname, (None, ''))
        if status != 'na' or lname in defined:
            continue
        params = [(kind[p.split(' ')[0]], p.endswith('?')) for p in row['params']]
        required = sum(1 for _, optional in params if not optional)
        reason = body.split('\n')[0].replace('"', "'")
        for count in range(required, len(params) + 1):
            key = row['name'] if count == len(params) else f"{row['name']}/{count}"
            kinds = ', '.join(k for k, _ in params[:count])
            out.append(f'{key}:\n  rewrite: comment_out\n  reason: "{reason}"\n  arg_kinds: [{kinds}]\n  return_kind: void\n')
            defined.add(key.lower())


emit_dropped('anh')

mapped = {e.split(':', 1)[0].split('/')[0].lower() for e in out}
for plugin, _ in ACTIVE:
    for lname, row in tsvs[plugin].items():
        if lname in mapped or (row['alias'] and row['alias'].lower() in mapped):
            continue
        status, body = specs[plugin].get(lname, (None, ''))
        reason = BLOCKED.get(row['name'])
        if reason is None and lname in funcs_by_plugin[plugin] and lname in unmapped:
            reason = unmapped[lname][1]
        if reason is None:
            first = body.split('\n')[0] if body else ''
            reason = {'fo4': f'FO4 equivalent not translated yet ({first})', 'pending': f'library pending: {first}',
                      'na': f'not applicable in Fallout 4: {first}', 'lower': f'converter lowering: {first}'}.get(
                status, 'not in the library spec' if status is None else f'{status}: {first}')
        unmapped.setdefault(lname, (row['name'], reason.replace('\t', ' ')))

if APPEND:
    text = Path(out_yaml).read_text(encoding='utf-8').replace('\r\n', '\n')
    defined_before = {m.group(1).lower() for m in re.finditer(r'^([^\s#][^\n]*):$', text, re.M)}
    out = [e for e in out if e.split(':', 1)[0].lower() not in defined_before]
    Path(out_yaml).write_text(text.rstrip('\n') + '\n\n' + '\n'.join(out), encoding='utf-8', newline='\n')
    print(len(out), 'entries appended;', len(unmapped), 'unmapped:', sorted(n for n, _ in unmapped.values()))
    sys.exit(0)
with open(out_yaml, 'w', encoding='utf-8', newline='\n') as f:
    f.write('# Generated by tools/gen_nvse_map.py from the FusionPapyrus library (Fusion:NVSE, Fusion:JIP, Fusion:JohnnyGuitar,\n')
    f.write('# Fusion:SUP, Fusion:Anh .psc + docs/*_functions.tsv + docs/*_spec.txt). Library natives and Papyrus emulations under their\n')
    f.write('# command names, then the Fallout 4 / F4SE / Fusion equivalents; `Name/N` entries call with the first N arguments.\n')
    f.write('\n'.join(out))
    f.write('sv_Destruct:\n  rewrite: comment_out\n  reason: "Papyrus strings need no destruction"\n')
with open(out_unmapped, 'w', encoding='utf-8', newline='\n') as f:
    for lname, (name, why) in sorted(unmapped.items()):
        f.write(f'{name}\t{why}\n')
print('left to the GECK map:', ', '.join(sorted(shadowed)))
print(library_count, 'library entries,', len(out) - library_count, 'equivalent entries,', len(unmapped), 'unmapped')
