Scriptname Fusion:NVSE Native Hidden
{xNVSE script functions for Fallout 4 (FusionPapyrus.dll), for converted Fallout: New Vegas scripts.
Functions keep their xNVSE name, parameter order and return value, with these Papyrus rules (docs/NVSE_FUNCTIONS.md):
- A reference-calling command (ref.Command) becomes a global taking the reference first.
- string_var is a plain Papyrus String. Commands that edit a string_var in place (sv_Erase, sv_Insert, sv_Replace,
  sv_Trim) return the edited string: s = Fusion:NVSE.sv_Erase(s, 0, 3).
- Format strings ("%g %n", var1..var20) are formatted by sv_Construct only; every other command that takes a format
  string takes the finished String (the converter wraps it: MessageEx(sv_Construct("%g caps", x))).
- array_var is an Int handle (0 = no array) into a store saved in the F4SE co-save. Element access
  (arr[key]) uses the Fusion extensions ar_SetAt / ar_Get*At; persistent variables hold arrays through ar_Assign.
- Commands returning an array key return Float; the *S variants return String keys of StringMaps.
Functions marked Native need FusionPapyrus.dll; the rest are plain Papyrus over Fallout 4 and F4SE.}

; =========================================================================================================
; NVSE version
; =========================================================================================================

Int Function GetNVSEVersion() Global
{The xNVSE version whose commands this script covers (6.4.9).}
    Return 6
EndFunction

Int Function GetNVSERevision() Global
    Return 4
EndFunction

Int Function GetNVSEBeta() Global
    Return 9
EndFunction

; xFOSE (Fallout 3) commands xNVSE dropped, for converted Fallout 3 scripts; the rest of xFOSE is xNVSE's under the same names.
Int Function GetFOSEVersion() Global
{The xFOSE version whose commands this script covers (1.3.2).}
    Return 1
EndFunction

Int Function GetFOSERevision() Global
    Return 3
EndFunction

Int Function GetFOSEBeta() Global
    Return 2
EndFunction

Quest Function GetCurrentQuest() Native Global
{xFOSE: the player's active quest. Fallout 4 tracks several: the first tracked quest that is running, None without one.}

Bool Function IsOffLimits(ObjectReference akSelf, Actor akActor) Native Global
{xFOSE IsOffLimits (IsIllegal): activating the reference is a crime for akActor. Fallout 4's ownership test (owner actor, owner faction and rank, then the cell's owner; it also excuses cheap items and key holders). An exterior door reads its linked door's ownership.}

Bool Function ModelPathIncludes(String asText, Form akItem = None) Native Global
{xFOSE: the item's world model path (a reference: its base's) contains asText, case-insensitively.}

Bool Function IsPluginInstalled(String asPluginName) Global
{True for the NVSE plugins GetPluginVersion reports; every other plugin name is absent.}
    Return GetPluginVersion(asPluginName) >= 0
EndFunction

Int Function GetPluginVersion(String asPluginName) Global
{Version of an NVSE plugin, -1 when absent. NVSE plugins do not run in Fallout 4: the plugins whose commands this
library or the converter emulate are reported present with version 9999, above every release, so converted
"requires the latest version of X" gates pass. Names are the ones xNVSE reports plus common aliases (Papyrus compares
strings case-insensitively): "NVSE" (6, as GetNVSEVersion); "JIP NVSE Plugin", "JIP LN NVSE", "JIP LN", "JIP" (JIP LN
57.x); "JohnnyGuitarNVSE", "JohnnyGuitar NVSE", "JohnnyGuitar", "JG" (5xx); "kNVSE", "kNVSE Animation Plugin";
"SUPNVSE", "SUP NVSE", "SUP"; "ShowOffNVSE Plugin", "ShowOffNVSE", "ShowOff xNVSE", "ShowOff" (1xx; its commands are NOT
emulated, only its presence gates pass); "AnhNVSE" (131, version 1.31; its commands are Fusion:Anh); "UI Organizer Plugin", "UIO" (2xx; a menu-file patcher with no script commands).
Plugins whose presence changes what a script does (PipBoyTweaks, ...) stay absent.}
    If asPluginName == "NVSE"
        Return 6
    ElseIf asPluginName == "hNVSE"
        Return 120
    ElseIf asPluginName == "JIP NVSE Plugin" || asPluginName == "JIP LN NVSE" || asPluginName == "JIP LN" || asPluginName == "JIP"
        Return 9999
    ElseIf asPluginName == "JohnnyGuitarNVSE" || asPluginName == "JohnnyGuitar NVSE" || asPluginName == "JohnnyGuitar" || asPluginName == "JG"
        Return 9999
    ElseIf asPluginName == "kNVSE" || asPluginName == "kNVSE Animation Plugin"
        Return 9999
    ElseIf asPluginName == "SUPNVSE" || asPluginName == "SUP NVSE" || asPluginName == "SUP"
        Return 9999
    ElseIf asPluginName == "ShowOffNVSE Plugin" || asPluginName == "ShowOffNVSE" || asPluginName == "ShowOff xNVSE" || asPluginName == "ShowOff"
        Return 9999
    ElseIf asPluginName == "AnhNVSE"
        Return 131
    ElseIf asPluginName == "UI Organizer Plugin" || asPluginName == "UIO"
        Return 9999
    EndIf
    Return -1
EndFunction

; =========================================================================================================
; Console and messages
; =========================================================================================================

Function PrintToConsole(String asText) Native Global
{Prints asText to the console (and FusionPapyrus.log).}

Function Print(String asText) Native Global
{Prints asText to the console.}

Function DebugPrint(String asText) Native Global
{Prints asText to the console while debug mode is on (SetDebugMode).}

Function PrintDebug(String asText) Native Global
{Prints asText to the console while debug mode is on (SetDebugMode).}

Function SetDebugMode(Bool abOn, Int aiModIndex = -1) Native Global
{Turns DebugPrint output on or off. Papyrus has no calling-mod index, so the mode is global; aiModIndex is ignored.}

Bool Function GetDebugMode(Int aiModIndex = -1) Native Global
{True while debug mode is on.}

Function MessageEx(String asText) Global
{Corner notification with the finished text.}
    Debug.Notification(asText)
EndFunction

Function MessageBoxEx(String asText) Global
{Message box with the finished text. "text|button|button": Fallout 4 has no scripted button list without a Message
form, so only the text before the first | is shown, with an OK button.}
    Int bar = sv_Find("|", asText)
    If bar >= 0
        asText = sv_SubString(asText, 0, bar)
    EndIf
    Debug.MessageBox(asText)
EndFunction

; =========================================================================================================
; Strings (string_var = String)
; =========================================================================================================

String Function sv_Construct(String asFormat, Var akVar1 = None, Var akVar2 = None, Var akVar3 = None, Var akVar4 = None, Var akVar5 = None, Var akVar6 = None, Var akVar7 = None, Var akVar8 = None, Var akVar9 = None, Var akVar10 = None, Var akVar11 = None, Var akVar12 = None, Var akVar13 = None, Var akVar14 = None, Var akVar15 = None, Var akVar16 = None, Var akVar17 = None, Var akVar18 = None, Var akVar19 = None, Var akVar20 = None) Native Global
{NVSE format string: %g %.2f %d (numbers), %z (string), %n (name), %i (FormID), %k (key name), %v (actor value),
%p[o|s|p] (pronoun), %a (char code), %x[width] (hex), %r (newline), %q ("), %e (empty), %(open-brace) ... %(close-brace) (text kept only when the
flag argument is non-zero), %% (percent).}

Int Function sv_Compare(String asText, String asStringVar, Bool abCaseSensitive = False) Native Global
{Compares asText with asStringVar: -1, 0 or 1.}

Int Function sv_Length(String asStringVar) Native Global

String Function sv_Erase(String asStringVar, Int aiStartPos = 0, Int aiHowMany = -1) Native Global
{asStringVar with aiHowMany characters (-1 = rest) removed from aiStartPos.}

String Function sv_SubString(String asStringVar, Int aiStartPos = 0, Int aiHowMany = -1) Native Global

Float Function sv_ToNumeric(String asStringVar, Int aiStartPos = 0) Native Global
{Number at the start of the text from aiStartPos (0 when none).}

String Function sv_Insert(String asText, String asStringVar, Int aiInsertionPos = 0) Native Global
{asStringVar with asText inserted at aiInsertionPos.}

Int Function sv_Count(String asText, String asStringVar, Int aiStartPos = 0, Int aiEndPos = -1, Bool abCaseSensitive = False) Native Global
{Occurrences of asText inside the given character span of asStringVar (aiEndPos is a character count, -1 = rest).}

Int Function sv_Find(String asText, String asStringVar, Int aiStartPos = 0, Int aiEndPos = -1, Bool abCaseSensitive = False) Native Global
{Position of asText in asStringVar, or -1.}

String Function sv_Replace(String asFindAndReplace, String asStringVar, Int aiStartPos = 0, Int aiEndPos = -1, Bool abCaseSensitive = False, Int aiHowMany = -1) Native Global
{asStringVar with "toFind|replaceWith" applied (aiHowMany -1 = all). NVSE returns the count instead; use sv_Count first when it is needed.}

Int Function sv_GetChar(String asStringVar, Int aiPos) Native Global
{Character code at aiPos, or -1.}

Int Function sv_Split(String asText, String asDelimiters, Bool abSingleDelimiter = False) Native Global
{Array of the pieces of asText split at any character of asDelimiters (empty pieces dropped), or at the whole
asDelimiters string when abSingleDelimiter.}

String Function sv_Percentify(String asText) Native Global
{asText with every % doubled.}

String Function sv_ToUpper(String asText) Native Global
{Upper-case copy. Papyrus strings share one case-insensitive pool: if a differently-cased copy of the result already
exists in the game, that copy is what scripts see.}

String Function sv_ToLower(String asText) Native Global
{Lower-case copy (same string-pool caveat as sv_ToUpper).}

String Function sv_Trim(String asStringVar) Native Global
{asStringVar without leading and trailing white space.}

Bool Function IsLetter(Int aiChar) Native Global
Bool Function IsDigit(Int aiChar) Native Global
Bool Function IsPrintable(Int aiChar) Native Global
Bool Function IsPunctuation(Int aiChar) Native Global
Bool Function IsUpperCase(Int aiChar) Native Global

Int Function CharToAscii(String asChar) Native Global
{Code of the first character, or -1.}

Int Function ToUpper(Int aiChar) Native Global
Int Function ToLower(Int aiChar) Native Global

String Function AsciiToChar(Int aiChar) Native Global

String Function NumToHex(Int aiNum, Int aiWidth = 8, Bool abAddPrefix = False) Native Global
{aiNum in upper-case hex, zero-padded to aiWidth (max 8), with 0x when abAddPrefix.}

String Function NumToHex_OLD(Int aiNum, Int aiWidth = 8) Native Global

String Function IntToBin(Int aiNum, Int aiWidth = 32, Bool abAddPrefix = False) Native Global

Float Function ToNumber(String asText, Bool abHex = False, Bool abReportError = False) Native Global
{Number in asText (hex when abHex or prefixed 0x); 0 when it is not a number (logged when abReportError).}

Bool Function ValidateRegex(String asRegex) Native Global
{True when asRegex is a valid (ECMAScript) regular expression. NVSE's optional error-message output variable is dropped.}

String Function GetKeyName(Int aiKeyCode) Native Global
{Name of a DirectInput scan code (256+ = mouse buttons).}

String Function GetFormIDString(Form akForm) Native Global
{FormID as eight hex digits.}

String Function GetRawFormIDString(Form akForm) Native Global

String Function GetFalloutDirectory() Native Global
{Game folder, with a trailing backslash.}

; =========================================================================================================
; Math (Exp, LeftShift, RightShift, LogicalAnd/Or/Xor/Not: F4SE Math; Floor, Ceil, Pow, dSin..dATan: Math)
; =========================================================================================================

Float Function Log10(Float afValue) Native Global
Float Function Fmod(Float afX, Float afN, Float afOffset = 0.0) Native Global
{x modulo n with a floored result in [offset, offset + n).}

Float Function Rand(Float afMin, Float afMax) Global
    Return Utility.RandomFloat(afMin, afMax)
EndFunction

Int Function ClearBit(Int aiValue, Int aiBit) Native Global
Int Function SetBit(Int aiValue, Int aiBit, Bool abSet = True) Native Global
Int Function GetBit(Int aiValue, Int aiBit) Native Global
Float Function ATan2(Float afY, Float afX) Native Global
{Radians.}
Float Function Sinh(Float afValue) Native Global
Float Function Cosh(Float afValue) Native Global
Float Function Tanh(Float afValue) Native Global
Float Function dATan2(Float afY, Float afX) Native Global
{Degrees.}
Float Function dSinh(Float afDegrees) Native Global
Float Function dCosh(Float afDegrees) Native Global
Float Function dTanh(Float afDegrees) Native Global

; Algohol vectors/quaternions. NVSE writes the results into script variables named by the leading parameters;
; Papyrus cannot, so those parameters are dropped and the result comes back as an array (x,y,z / w,x,y,z /
; elevation,bank,heading). The *Ex variants take the same arguments.

Float Function V3Length(Float afX, Float afY, Float afZ) Native Global
Float[] Function V3Normalize(Float afX, Float afY, Float afZ) Native Global
Float[] Function V3Crossproduct(Float afAX, Float afAY, Float afAZ, Float afBX, Float afBY, Float afBZ) Native Global
Float[] Function QFromEuler(Float afElevation, Float afBank, Float afHeading, Bool abActor = False) Native Global
Float[] Function QFromAxisAngle(Float afAxisX, Float afAxisY, Float afAxisZ, Float afAngle) Native Global
Float[] Function QNormalize(Float afW, Float afX, Float afY, Float afZ) Native Global
Float[] Function QMultQuatQuat(Float afAW, Float afAX, Float afAY, Float afAZ, Float afBW, Float afBX, Float afBY, Float afBZ) Native Global
Float[] Function QMultQuatVector3(Float afW, Float afX, Float afY, Float afZ, Float afVX, Float afVY, Float afVZ) Native Global
Float[] Function QToEuler(Float afW, Float afX, Float afY, Float afZ, Bool abActor = False) Native Global
Float[] Function QInterpolate(Float afAW, Float afAX, Float afAY, Float afAZ, Float afBW, Float afBX, Float afBY, Float afBZ, Float afRatio, Bool abSlerp = False) Native Global
Float[] Function V3NormalizeEx(Float afX, Float afY, Float afZ) Native Global
Float[] Function V3CrossproductEx(Float afAX, Float afAY, Float afAZ, Float afBX, Float afBY, Float afBZ) Native Global
Float[] Function QFromEulerEx(Float afElevation, Float afBank, Float afHeading, Bool abActor = False) Native Global
Float[] Function QFromAxisAngleEx(Float afAxisX, Float afAxisY, Float afAxisZ, Float afAngle) Native Global
Float[] Function QNormalizeEx(Float afW, Float afX, Float afY, Float afZ) Native Global
Float[] Function QMultQuatQuatEx(Float afAW, Float afAX, Float afAY, Float afAZ, Float afBW, Float afBX, Float afBY, Float afBZ) Native Global
Float[] Function QMultQuatVector3Ex(Float afW, Float afX, Float afY, Float afZ, Float afVX, Float afVY, Float afVZ) Native Global
Float[] Function QToEulerEx(Float afW, Float afX, Float afY, Float afZ, Bool abActor = False) Native Global
Float[] Function QInterpolateEx(Float afAW, Float afAX, Float afAY, Float afAZ, Float afBW, Float afBX, Float afBY, Float afBZ, Float afRatio, Bool abSlerp = False) Native Global

; =========================================================================================================
; Arrays (array_var = Int handle)
; =========================================================================================================

Int Function ar_Construct(String asType) Native Global
{New empty "array" (keys 0..n-1), "map" (numeric keys) or "stringmap" (string keys).}

Int Function ar_Size(Int aiArray) Native Global
{Element count, or -1 when aiArray is not an array.}

Int Function ar_Box(Int aiArray) Native Global
{xNVSE's box operator `&array`: a new StringMap whose "value" is aiArray (`*boxed` reads it back).}

Function ar_Dump(Int aiArray) Native Global
{Prints the array to the console and FusionPapyrus.log.}

Function ar_DumpID(Int aiArray) Native Global

Int Function ar_Erase(Int aiArray, Var akKey = None, Var akHighKey = None) Native Global
{Erases everything (no key), one key, or the inclusive key range [akKey, akHighKey] (NVSE slice arr[a:b]).
Returns the number erased, -1 on error.}

Int Function ar_Sort(Int aiArray, Bool abDescending = False) Native Global
{New array of the values sorted; values must all be numbers, all strings or all forms, else empty.}

Int Function ar_SortAlpha(Int aiArray, Bool abDescending = False) Native Global
{New array of the values sorted by their text (forms by name).}

Float Function ar_Find(Var akValue, Int aiArray, Var akLowKey = None, Var akHighKey = None) Native Global
{Key of the first element equal to akValue, or ar_BadNumericIndex.}
String Function ar_FindS(Var akValue, Int aiArray) Native Global
{ar_Find for StringMaps: key, or "".}

Float Function ar_First(Int aiArray) Native Global
Float Function ar_Last(Int aiArray) Native Global
Float Function ar_Next(Int aiArray, Var akKey) Native Global
Float Function ar_Prev(Int aiArray, Var akKey) Native Global
String Function ar_FirstS(Int aiArray) Native Global
String Function ar_LastS(Int aiArray) Native Global
String Function ar_NextS(Int aiArray, Var akKey) Native Global
String Function ar_PrevS(Int aiArray, Var akKey) Native Global

Int Function ar_Keys(Int aiArray) Native Global
{New array of the keys.}

Bool Function ar_HasKey(Int aiArray, Var akKey) Native Global

String Function ar_BadStringIndex() Global
    Return ""
EndFunction

Float Function ar_BadNumericIndex() Global
    Return -99999.0
EndFunction

Int Function ar_Copy(Int aiArray) Native Global
Int Function ar_DeepCopy(Int aiArray) Native Global

Int Function ar_Null() Global
    Return 0
EndFunction

Bool Function ar_Resize(Int aiArray, Int aiNewSize, Var akPadding = None) Native Global
Bool Function ar_Insert(Int aiArray, Int aiIndex, Var akValue) Native Global
Bool Function ar_InsertRange(Int aiArray, Int aiIndex, Int aiRange) Native Global
Bool Function ar_Append(Int aiArray, Var akValue) Native Global

Int Function ar_List(Var akE1 = None, Var akE2 = None, Var akE3 = None, Var akE4 = None, Var akE5 = None, Var akE6 = None, Var akE7 = None, Var akE8 = None, Var akE9 = None, Var akE10 = None, Var akE11 = None, Var akE12 = None, Var akE13 = None, Var akE14 = None, Var akE15 = None, Var akE16 = None, Var akE17 = None, Var akE18 = None, Var akE19 = None, Var akE20 = None) Native Global
{New array of the given values (up to the last one that is not None).}

Int Function ar_Map(Var akKey1, Var akValue1, Var akKey2 = None, Var akValue2 = None, Var akKey3 = None, Var akValue3 = None, Var akKey4 = None, Var akValue4 = None, Var akKey5 = None, Var akValue5 = None, Var akKey6 = None, Var akValue6 = None, Var akKey7 = None, Var akValue7 = None, Var akKey8 = None, Var akValue8 = None, Var akKey9 = None, Var akValue9 = None, Var akKey10 = None, Var akValue10 = None) Native Global
{New Map (numeric keys) or StringMap (string first key) from key/value pairs (NVSE "key"::value pairs; first 10).}

Int Function ar_Range(Float afStart, Float afEnd, Float afStep = 1.0) Native Global
Bool Function ar_Packed(Int aiArray) Native Global
Int Function ar_Init(Int aiSize, Var akValue) Native Global
Bool Function ar_DeepEquals(Int aiArray, Int aiOther) Native Global
Int Function ar_Unique(Int aiArray) Native Global
Bool Function ar_Exists(Int aiArray, Var akToFind) Native Global
{Packed arrays: the value exists; maps: the key exists.}
Int Function ar_Count(Int aiArray, Var akValue) Native Global
Float Function ar_GetNth(Int aiArray, Int aiIndex) Native Global
{Numeric value of the nth element (in key order); other types through ar_Get*At(ar_Keys).}
Bool Function ar_Cat(Int aiArray, Int aiOther, Bool abOverwrite = False) Native Global
{Appends aiOther to aiArray (packed) or merges its keys (maps; existing keys kept unless abOverwrite).}

; Fusion extensions for NVSE array syntax (arr[key], let, foreach): the converter lowers to these.

Bool Function ar_SetAt(Int aiArray, Var akKey, Var akValue) Native Global
{arr[key] := value for numbers, strings and forms. Packed arrays take keys 0..size (size appends).}
Bool Function ar_SetArrayAt(Int aiArray, Var akKey, Int aiChild) Native Global
{arr[key] := another array.}
Float Function ar_GetFloatAt(Int aiArray, Var akKey) Native Global
Int Function ar_GetIntAt(Int aiArray, Var akKey) Native Global
String Function ar_GetStringAt(Int aiArray, Var akKey) Native Global
Form Function ar_GetFormAt(Int aiArray, Var akKey) Native Global
Int Function ar_GetArrayAt(Int aiArray, Var akKey) Native Global
String Function ar_TypeAt(Int aiArray, Var akKey) Native Global
{NVSE TypeOf of the element: "Number", "String", "Form", "Array", "Map", "StringMap", or "" when missing.}
Int Function ar_Assign(Int aiOld, Int aiNew) Native Global
{Assignment to a persistent array variable: var = ar_Assign(var, newArray). Keeps aiNew alive in the co-save
and lets aiOld be collected once nothing else holds it.}
Function ar_Release(Int aiArray) Native Global
{A persistent array variable stops holding aiArray.}

; =========================================================================================================
; Mod local data (session only, as in NVSE). Keys are global: prefix them with the mod name.
; =========================================================================================================

Bool Function SetModLocalData(String asKey, Var akValue) Native Global
Float Function GetModLocalData(String asKey) Native Global
{Numeric value; strings and forms through ar_GetStringAt/ar_GetFormAt(GetAllModLocalData(), key).}
Bool Function ModLocalDataExists(String asKey) Native Global
Bool Function RemoveModLocalData(String asKey) Native Global
Int Function GetAllModLocalData() Native Global
{StringMap copy of all mod local data.}

Int Function GetUserTime() Native Global
{StringMap of the local real-world time: Year, Month, DayOfWeek, Day, Hour, Minute, Second, Millisecond.}

; =========================================================================================================
; Game, mods, settings
; =========================================================================================================

Int Function GetModIndex(String asModName) Native Global
{Load-order index of a plugin (254 for light plugins), or 255 when not loaded.}

Int Function GetNumLoadedMods() Native Global
{Number of full (non-light) plugins loaded.}

String Function GetNthModName(Int aiModIndex) Native Global

Int Function GetSourceModIndex(Form akForm) Native Global
{Mod index of the plugin akForm comes from (254 for light plugins, 255 for created forms).}

Int Function GetLocalRefIndex(Form akForm) Native Global
{FormID without its mod index (light plugins: the low 12 bits).}

Form Function BuildRef(Int aiModIndex, Int aiLocalID) Native Global
{The form with that mod index and local ID, or None.}

Float Function GetNumericGameSetting(String asName) Native Global
Function SetNumericGameSetting(String asName, Float afValue) Native Global
{Integer, unsigned and bool settings take the value converted.}
String Function GetStringGameSetting(String asName) Native Global

Float Function GetNumericIniSetting(String asName) Native Global
{asName is "fSetting:Section".}
Function SetNumericIniSetting(String asName, Float afValue) Native Global
String Function GetStringIniSetting(String asName) Native Global
Function SetStringIniSetting(String asName, String asValue) Native Global

Int Function GetGridsToLoad() Global
    Return GetNumericIniSetting("uGridsToLoad:General") as Int
EndFunction

; =========================================================================================================
; Input. Key codes are DirectInput scan codes (256 left mouse, 257 right, 258 middle, 259-263 extra buttons).
; =========================================================================================================

Bool Function IsKeyPressed(Int aiKeyCode, Int aiFlags = 0) Native Global
{True while the key or mouse button is held and the game window has focus.}
Int Function GetNumKeysPressed() Native Global
Int Function GetKeyPress(Int aiIndex) Native Global
{Code of the nth key held, or -1.}
Int Function GetNumMouseButtonsPressed() Native Global
Int Function GetMouseButtonPress(Int aiIndex) Native Global
Int Function GetPressedKeys() Native Global
{Array of the codes of every key held.}
Function TapKey(Int aiKeyCode) Native Global
{Sends a key (or mouse button) press and release to the game.}
Function HoldKey(Int aiKeyCode) Native Global
Function ReleaseKey(Int aiKeyCode) Native Global
Function MenuTapKey(Int aiKeyCode) Native Global
Function MenuHoldKey(Int aiKeyCode) Native Global
Function MenuReleaseKey(Int aiKeyCode) Native Global

Int Function GetControl(Int aiControl) Native Global
{Key bound to an NVSE control code (0 Forward ... 27 Grab, mapped to the Fallout 4 control), or 255.}
Int Function GetAltControl(Int aiControl) Native Global
{Mouse button bound to the control (256+), or 255.}

Bool Function IsControlPressed(Int aiControl, Int aiFlags = 0) Global
    Int bound = GetControl(aiControl)
    If bound != 255 && IsKeyPressed(bound)
        Return True
    EndIf
    bound = GetAltControl(aiControl)
    Return bound != 255 && IsKeyPressed(bound)
EndFunction

Function TapControl(Int aiControl) Global
    Int bound = GetControl(aiControl)
    If bound == 255
        bound = GetAltControl(aiControl)
    EndIf
    If bound != 255
        TapKey(bound)
    EndIf
EndFunction

; =========================================================================================================
; Forms and references
; =========================================================================================================

Int Function GetType(Form akForm) Native Global
{Fallout: New Vegas form type code of the matching record type (40 = weapon, 24 = armor, 42 = NPC ...).
Fallout 4-only types return 1000 + the Fallout 4 form type.}

Bool Function IsFormValid(Form akForm) Global
    Return akForm != None
EndFunction

Bool Function IsReference(Form akForm) Global
    Return (akForm as ObjectReference) != None
EndFunction

Bool Function CompareNames(Form akTarget, Form akObject) Native Global

Form Function GetOwner(ObjectReference akRef) Global
{Owning actor base or faction of the reference.}
    Form owner = akRef.GetActorOwner()
    If !owner
        owner = akRef.GetFactionOwner()
    EndIf
    Return owner
EndFunction

Form Function GetParentCellOwner(ObjectReference akRef) Global
    Cell parentCell = akRef.GetParentCell()
    If !parentCell
        Return None
    EndIf
    Form owner = parentCell.GetActorOwner()
    If !owner
        owner = parentCell.GetFactionOwner()
    EndIf
    Return owner
EndFunction

String Function GetRaceName(Actor akActor) Native Global

String Function GetNameOfClass(ActorBase akBase) Native Global

Int Function GetPerkRank(Perk akPerk, Actor akActor) Native Global
{Fallout 4 ranks are a chain of Perk forms (next-rank links): the number of ranks the actor has, or -1.}

Int Function GetAltPerkRank(Perk akPerk, Actor akActor) Global
{Fallout 4 has no separate companion (alt) perk list: same as GetPerkRank.}
    Return GetPerkRank(akPerk, akActor)
EndFunction

Int Function GetBaseNumFactions(ActorBase akBase) Native Global
Form Function GetBaseNthFaction(Int aiIndex, ActorBase akBase) Native Global
Int Function GetBaseNthRank(Int aiIndex, ActorBase akBase) Native Global
Int Function GetBaseFactions(ActorBase akBase) Native Global
{Array of the base's factions.}
Int Function GetBaseRanks(ActorBase akBase) Native Global
{Array of the base's faction ranks (same order as GetBaseFactions).}

; =========================================================================================================
; Lists
; =========================================================================================================

Int Function GetListForms(FormList akList) Global
{Array of the list's forms.}
    Int out = ar_Construct("array")
    Int i = 0
    Int count = akList.GetSize()
    While i < count
        ar_Append(out, akList.GetAt(i))
        i += 1
    EndWhile
    Return out
EndFunction

Function ListAddReference(FormList akList, ObjectReference akRef, Int aiIndex = -1, Bool abCheckForDuplicates = False) Global
{Adds the calling reference. Fallout 4 appends; aiIndex is ignored.}
    If !abCheckForDuplicates || !akList.HasForm(akRef)
        akList.AddForm(akRef)
    EndIf
EndFunction

Form Function ListRemoveNthForm(FormList akList, Int aiIndex = -1) Global
{Removes the nth form (-1 = last). Fallout 4 can only remove forms that scripts added (RemoveAddedForm).}
    If aiIndex < 0
        aiIndex = akList.GetSize() - 1
    EndIf
    Form item = akList.GetAt(aiIndex)
    If item
        akList.RemoveAddedForm(item)
    EndIf
    Return item
EndFunction

; =========================================================================================================
; Inventory and equipment
; =========================================================================================================

Int Function GetNumItems(ObjectReference akContainer) Native Global
{Number of distinct item types held.}

Form Function GetInventoryObject(ObjectReference akContainer, Int aiIndex) Native Global

Form Function GetEquippedObject(Actor akActor, Int aiSlot) Native Global
{Item in a Fallout: New Vegas equip slot, read from the nearest Fallout 4 biped slot: 0 head/10 hat -> 30,
1 hair -> 31, 2 upper body -> 33, 3/4 hands -> 34/35, 5 weapon -> weapon, 6 Pip-Boy -> Pip-Boy, 8 necklace/
15 choker -> 50, 9 headband/14 mask -> 46, 11 eyeglasses -> 47, 16 mouth -> 49, 17-19 body addons -> 54-56.
Backpack, nose ring and earrings have no Fallout 4 slot: None.}

Ammo Function GetPlayerCurrentAmmo() Global
    Weapon equipped = Game.GetPlayer().GetEquippedWeapon()
    If equipped
        Return equipped.GetAmmo()
    EndIf
    Return None
EndFunction

Bool Function GetWeaponCanUseAmmo(Ammo akAmmo, Weapon akWeapon) Global
{Fallout 4 weapons fire one ammo type.}
    Return akWeapon && akWeapon.GetAmmo() == akAmmo
EndFunction

Bool Function HasAmmoEquipped(Actor akActor, Ammo akAmmo) Global
    Return GetWeaponCanUseAmmo(akAmmo, akActor.GetEquippedWeapon())
EndFunction

Bool Function GetEquippedWeaponCanUseAmmo(Actor akActor, Ammo akAmmo) Global
    Return GetWeaponCanUseAmmo(akAmmo, akActor.GetEquippedWeapon())
EndFunction

Bool Function IsEquippedAmmoInList(Actor akActor, FormList akList) Global
    Weapon equipped = akActor.GetEquippedWeapon()
    Return equipped && akList.HasForm(equipped.GetAmmo())
EndFunction

Bool Function GetEquippedWeaponUsesAmmoList(Actor akActor, FormList akList) Global
    Return IsEquippedAmmoInList(akActor, akList)
EndFunction

Form Function PickOneOf(ObjectReference akContainer, FormList akList) Global
{A random form from akList that akContainer holds, or None.}
    Form[] held = new Form[0]
    Int i = 0
    Int count = akList.GetSize()
    While i < count
        Form item = akList.GetAt(i)
        If item && akContainer.GetItemCount(item) > 0
            held.Add(item)
        EndIf
        i += 1
    EndWhile
    If held.Length == 0
        Return None
    EndIf
    Return held[Utility.RandomInt(0, held.Length - 1)]
EndFunction

; =========================================================================================================
; Fallout: New Vegas systems in Fallout 4 (FNV-gap commands). An item argument takes a base form or a reference
; (its base); for weapon commands an actor means its equipped weapon.
; =========================================================================================================

Bool Function IsPlayable(Form akItem = None) Native Global
{Whether the item is playable (armor / weapon / ... not flagged Non-Playable).}

Bool Function IsEquipped(ObjectReference akItem) Global
{Whether the item reference is worn by the actor whose inventory holds it.}
    Actor owner = None
    If akItem
        owner = akItem.GetContainer() as Actor
    EndIf
    Return owner && owner.IsEquipped(akItem.GetBaseObject())
EndFunction

Int Function GetWeaponType(Form akItem = None) Native Global
{FNV weapon type 0-13 (0-2 melee, 3/4 pistol / energy pistol, 5 rifle, 6 automatic, 7 energy rifle, 8 heavy,
9 launcher, 10 grenade, 11 mine), from Fallout 4's weapon type, WeaponType* keywords and automatic flag.}

Int Function GetWeaponAmmoUse(Form akItem = None) Native Global
{Rounds each shot uses (1 unless SetWeaponAmmoUse changed it).}

Bool Function SetWeaponAmmoUse(Int aiUse, Form akItem = None) Native Global
{Rounds each shot of the weapon uses (0 = none), applied where Fallout 4 spends ammo (Actor::UseAmmo). Saved.}

Float Function GetWeaponAnimShotsPerSec(Form akItem = None) Native Global
{Shots per second of the weapon: attack speed over its fire seconds (else its attack delay).}

Bool Function SetCurrentHealth(ObjectReference akItem, Float afHealth) Native Global
{Item condition: FNV's absolute health over the armor's full health (weapons: a percentage) as Fallout 4's item
health (ObjectReference.GetItemHealthPercent).}

Bool Function SetEquippedCurrentHealth(Actor akActor, Float afHealth, Int aiSlot) Native Global
{Condition of the item the actor wears in an FNV equipment slot (2 upper body, 0 head, 5 weapon, ...), as SetCurrentHealth.}

Int Function GetPlayerCurrentAmmoRounds() Global
{Rounds in the player's magazine.}
    Return Fusion:Weapons.GetAmmoInClip(Game.GetPlayer())
EndFunction

Bool Function SetPlayerCurrentAmmoRounds(Int aiRounds) Global
{Rounds in the player's magazine (inventory ammo unchanged).}
    Return Fusion:Weapons.SetAmmoInClip(Game.GetPlayer(), aiRounds)
EndFunction

Bool Function SetOpenKey(ObjectReference akLock, Key akKey) Native Global
{The key that opens the locked reference. Saved (co-save), redone after each load.}

Bool Function SetRefCount(ObjectReference akRef, Int aiCount) Native Global
{Count of a stacked reference (1-32767).}

Bool Function SetFlagsLow(Int aiFlags, Form akForm = None) Native Global
{Low 16 form flags of the form or reference.}

Int Function GetActorBaseFlagsHigh(ActorBase akBase = None) Global
{FNV's high ACBS flags (0x400 No Knockdowns, 0x800 Not Pushable, ...). Fallout 4's ACBS has none of them, so they
are what SetActorBaseFlagsHigh set (saved).}
    Return Fusion:Store.GetInt("FNVFormData", akBase, "ActorBaseFlagsHigh")
EndFunction

Bool Function SetActorBaseFlagsHigh(Int aiFlags, ActorBase akBase = None) Global
    Return akBase && Fusion:Store.SetInt("FNVFormData", akBase, "ActorBaseFlagsHigh", aiFlags)
EndFunction

ObjectReference Function GetCrosshairRef() Native Global
{The reference under the crosshair that the player would activate, None when there is none.}

Int Function RemoveAllPackages(Form akActor = None) Native Global
{Clears the AI package list of the actor's base (or the ActorBase); returns how many were removed. Saved
(co-save), redone after each load.}

Bool Function IsScripted(Form akForm = None) Native Global
{Whether a Papyrus script is attached to the form or reference.}

String Function GetScript(Form akForm = None) Native Global
{Name of the (first) Papyrus script attached to the form or reference, "" when none (FNV returns the SCPT form;
Fallout 4 scripts are named types, not forms).}

String Function RemoveScript(Form akForm = None) Native Global
{Detaches every Papyrus script from the form or reference (no further events); returns the first one's name.}

Bool Function SetScript(String asScript, Form akForm = None) Native Global
{Replaces the scripts attached to the form or reference by a new instance of asScript (properties unset).}

Bool Function SetWeaponLimbDamageMult(Float afMult, Form akItem = None) Native Global
{Multiplies the limb (crippling) damage the weapon's hits do, where Fallout 4 computes it for the hit
(HitData::SetTargetedLimb). Saved.}
; 3D and effect shaders (src/NVSERender.cpp)
; =========================================================================================================

Function Update3D(ObjectReference akRef) Native Global
{Reloads the reference's 3D: Actor::Reset3D for actors, Disable then Enable for other references.}
Bool Function HasEffectShader(ObjectReference akRef, EffectShader akShader) Native Global
{Whether the effect shader is playing on the reference.}
; UI: FNV menu tiles. Paths are FNV's ("HUDMainMenu\TFSSTimer\visible", '/' or '\'). Fusion HUD loads the menu XML a
; mod ships (InjectUIXML, UIO prefabs) and draws it; without Fusion HUD the setters do nothing and GetUIFloat is 0.
; =========================================================================================================

Function SetUIFloat(String asPath, Float afValue) Native Global
{Sets a tile trait (FusionHUD's FNV menu bridge). A path to a tile that is not loaded keeps the value for GetUIFloat.}
Function SetUIString(String asPath, String asValue) Native Global
{Sets a string tile trait (FusionHUD's FNV menu bridge).}
Function SetUIStringEx(String asPath, String asText) Native Global
{SetUIString with a format string; the converter passes sv_Construct(format, vars...).}
Float Function GetUIFloat(String asPath) Native Global
{A tile trait's current value (operators evaluated); 0 for an unknown path or without Fusion HUD.}
Function SetUIFloatAlt(String asPath, Float afValue) Global
{xNVSE SetUIFloatAlt: SetUIFloat without tile re-evaluation, which the bridge does not do either. A tile of another mod's HUD (EFOV's "HUDMainMenu\EFOVScope\EFOVIcon\alpha") that no loaded menu XML defines keeps only the value.}
  SetUIFloat(asPath, afValue)
EndFunction
Function con_SetGameSetting(String asSetting, String asValue) Native Global
{The console's SetGameSetting. FNV string settings (sInventoryCaps, sNotEnoughCaps, sMerchantNoGold) relabel Fusion HUD's
barter window instead: Fallout 4 has no such settings and converted mods never change Fallout 4's own. Numeric
settings are set as SetNumericGameSetting does (fBarterBuyBase / fBarterSellBase scale this barter's prices).}
Int Function ReadFromJSON(String asPath, String asPointer = "", Int aiCache = 0, Int aiFlags = 0) Native Global
{JSON NVSE's ReadFromJSON: the JSON file (game-folder relative, "data/x.json") as array_vars, from the JSON pointer
asPointer ("" the root, "/a/0" deeper): objects are StringMaps, lists Arrays; strings and numbers are elements, true and
false 1 and 0. 0 when the file or pointer is missing or the value there is not an object or list. The cache flags
change nothing.}
; FNVX lane F: The Frontier's xNVSE commands (src/NVSELaneF.cpp)
; Reference walks: aiFormType 0 any, 200 any actor, 201 inventory item, else the FNV form type of the base (GetType:
; 24 armor, 40 weapon, 46 key, 51 projectile, ...). aiCellDepth 0 the cell, n the loaded cells within n grid steps, -1
; every loaded cell (interiors: the cell). Deleted (taken) references count only with abIncludeTaken. afMaxDistance
; and afMaxAngle (degrees off the player's heading) > 0 limit to what is near / in front of the player.
; =========================================================================================================

Int Function GetRefs(Int aiFormType = 0, Int aiCellDepth = 0, Bool abIncludeTaken = False, Float afMaxDistance = 0.0, Float afMaxAngle = 0.0, Form akBase = None) Native Global
{array_var of the references around the player's cell that pass the filters.}
Int Function GetRefsInCell(Cell akCell, Int aiFormType = 0, Int aiCellDepth = 0, Bool abIncludeTaken = False, Float afMaxDistance = 0.0, Float afMaxAngle = 0.0, Form akBase = None) Native Global
{GetRefs around akCell.}
ObjectReference Function GetFirstRef(Int aiFormType = 0, Int aiCellDepth = 0, Bool abIncludeTaken = False) Native Global
{Starts a walk over the references around the player's cell (one walk at a time, as xNVSE) and returns the first.}
ObjectReference Function GetNextRef() Native Global
{The next reference of the walk GetFirstRef started, None at the end.}
Bool Function GetInGrid(ObjectReference akRef, Int aiCellDepth = 0, Bool abIncludeTaken = False) Native Global
{True when akRef is in the player's cell or a loaded cell within aiCellDepth of it.}
Bool Function IsPlayerSwimming() Native Global

; Item condition: Fallout 4 keeps a fraction (ObjectReference.GetItemHealthPercent); FNV's absolute health is that
; fraction times the item's full health: armor its own, weapons (no Fallout 4 health) 100, so a percentage.
Float Function GetHealth(Form akForm) Native Global
{Full health of an item (or a reference's base): armor its health, weapons 100. Actors and NPC bases: base Health.}
Bool Function SetHealth(Int aiHealth, Form akForm) Native Global
{Sets an armor's full health, or an actor's (an NPC base's) base Health. Fallout 4 weapons have no health: False.}
Float Function GetCurrentHealth(ObjectReference akRef) Native Global
{Condition of an item reference in absolute health (see GetHealth); an actor's current Health.}
Float Function GetEquippedCurrentHealth(Actor akActor, Int aiSlot) Native Global
{Condition of the item worn in an FNV equipment slot (2 upper body, 0 head, 5 weapon, ...), as GetCurrentHealth;
0 when the slot is empty.}

; Weapon mods: the converter gives each FNV mod slot 1-3 an attach point on the WEAP (in slot order) and an OMOD
; there whose loose mod is the mod item. Flag bit N-1 = slot N's OMOD attached to the equipped weapon.
Int Function GetEquippedWeaponModFlags(Actor akActor) Native Global
Bool Function SetEquippedWeaponModFlags(Actor akActor, Int aiFlags) Native Global
{Attaches / removes the slot OMODs to match aiFlags and re-equips the weapon (queued, next frame). A removed slot
stays empty: the stock part comes back at a weapon workbench.}

Bool Function SetWeaponCritDamage(Int aiDamage, Form akItem) Native Global
{FNV adds aiDamage on a critical hit; Fallout 4 adds (critical damage mult - 1) x the hit's damage. Sets the
weapon's critical damage mult to 1 + aiDamage / its attack damage (1 when that is 0), the same total for a hit of
the weapon's damage; set the attack damage first. akItem: a weapon, a reference (its base) or an actor (its weapon).}
Int Function GetWeaponSkill(Form akItem) Native Global
{FNV skill actor value of the weapon (34 Energy Weapons, 38 Melee Weapons, 41 Guns, 45 Unarmed, ...), from the
converter's LegacySkills catalog; Fallout 4 weapons: Unarmed / Melee Weapons / Explosives / Energy Weapons / Guns by
weapon type and keywords.}
; =========================================================================================================
; Armor and weapon data (FNVX lane T, src/NVSETitans.cpp). FNV values Fallout 4 records lack come from the converter's
; catalog Data\F4SE\Plugins\FusionPapyrus\FNVFormData\<plugin>.json.
; =========================================================================================================

String Function GetBipedModelPath(Int aiPath, Form akItem = None) Native Global
{0/1 male/female biped model of the armor's own addon, 2/3 male/female ground model, in FNV spelling (the converter's fnv\ folder dropped).}
Form Function GetObjectEffect(Form akItem = None) Native Global
{xNVSE GetObjectEffect: the object effect (enchantment) of an armor or weapon (a reference: its base), None when it has none.}
Float Function GetArmorDT(Form akItem = None) Native Global
{FNV damage threshold = the armor's Fallout 4 physical damage resistance (dtPhysical), point for point as the converter writes it.}
Function SetArmorDT(Float afDT, Form akItem = None) Native Global
{Sets that physical damage resistance to round(afDT). Runtime only, as xNVSE.}
Int Function GetEquipType(Form akItem = None) Native Global
{xNVSE GetEquipType: the FNV equipment type code of an armor or weapon (0 big guns, 1 energy, 2 small guns, 3 melee, 4 unarmed, 5 thrown, 6 mine, 7 body wear, 8 head wear, 9 hand wear, 10 chems, 11 stimpack, 12 food, 13 alcohol), from the converter's catalog; -1 (none) without one.}
Int Function GetEquipmentSlotsMask(Form akItem = None) Native Global
{xNVSE GetEquipmentSlotsMask (GetESM): the FNV biped slot bitmask of an armor or armor addon (bit 2 upper body, 3 / 4 hands, 17-19 body add-ons, ...), from the catalog or SetEquipmentSlotsMask; 0 without one. Fallout 4's slots are numbered differently and are not touched.}
Function SetEquipmentSlotsMask(Int aiMask, Form akItem = None) Native Global
{xNVSE SetEquipmentSlotsMask (SetESM): keeps the FNV slot bitmask GetEquipmentSlotsMask returns (saved in the co-save). Does not change which Fallout 4 slots the armor covers.}
Int Function GetEquipmentBipedMask(Form akItem = None) Native Global
{xNVSE GetEquipmentBipedMask (GetEBM): the FNV armor general flags (4 has backpack, 8 medium, 32 power armor, 64 non-playable, 128 heavy), from the catalog or SetEquipmentBipedMask; 0 without one.}
Function SetEquipmentBipedMask(Int aiMask, Form akItem = None) Native Global
{xNVSE SetEquipmentBipedMask (SetEBM): keeps the FNV general flags GetEquipmentBipedMask returns (saved in the co-save).}
Int Function GetArmorAR(Form akItem = None) Native Global
{xNVSE GetArmorAR (GetArmorArmorRating): the FNV armor rating in hundredths (scripts multiply by 0.01), from the catalog or SetArmorAR; 0 without one. Fallout 4 armor has no armor rating: damage resistance is GetArmorDT.}
Function SetArmorAR(Int aiRating, Form akItem = None) Native Global
{xNVSE SetArmorAR (SetArmorArmorRating): keeps the FNV armor rating GetArmorAR returns (saved in the co-save).}
Int Function GetWeaponFlags1(Form akItem = None) Native Global
{xNVSE GetWeaponFlags1: the FNV DNAM Flags1 byte (1 ignores normal weapon resistance, 2 automatic, 4 has scope, 8 can't drop, 16 hide backpack, 32 embedded, 64 don't use 1st person IS anims, 128 non-playable) - the Fallout 4 flag where Fallout 4 has one, else the catalog's value or what SetWeaponFlags1 / SetWeaponFlag kept. An actor means its weapon.}
Int Function GetWeaponFlags2(Form akItem = None) Native Global
{xNVSE GetWeaponFlags2: the FNV DNAM Flags2 word (bits as FNV: 0 player only .. 12 scope has night vision, 13 scope from mod), read as GetWeaponFlags1.}
Function SetWeaponFlags1(Int aiFlags, Form akItem = None) Native Global
{Keeps aiFlags as the weapon's FNV Flags1 and writes the bits Fallout 4 has a weapon flag for to the Fallout 4 weapon. Session and co-save; instances made earlier keep their own flags.}
Function SetWeaponFlags2(Int aiFlags, Form akItem = None) Native Global
{As SetWeaponFlags1, for Flags2.}
Function SetWeaponFlag(Int aiFlag, Int aiValue, Form akItem) Native Global
{ShowOff SetWeaponFlag: sets (non-zero) or clears one FNV weapon flag - 0-7 Flags1 bits, 8+ Flags2 bits (as WeaponHasFlag), through SetWeaponFlags1 / 2.}
Float Function GetExplosionHitDamage() Native Global
{ShowOff GetExplosionHitDamage: the damage of the latest explosion hit, for a SetEventHandler "ShowOff:OnExplosionHit" handler (hit actor, source).}
Function SetExplosionHitDamage(Float afDamage) Native Global
{ShowOff SetExplosionHitDamage: changes that hit's damage. Fallout 4 reports the hit after applying it, so the difference is restored to (or taken from) the target's health when the handler runs. Without a living target it only changes what GetExplosionHitDamage returns.}
Float Function StewieGetValue(String asKey) Global
{Stewie's Tweaks StewieGetValue("Key:Section"): the setting's value. Stewie's Tweaks is a Fallout New Vegas plugin with no Fallout 4 counterpart, so every setting reads 0 (off), as when the plugin is not installed; converted scripts take the vanilla path.}
  Return 0.0
EndFunction
Int Function GetWeaponReloadAnim(Form akItem = None) Native Global
{FNV reload animation 0-22 (A-S, W, X, Y, Z) from the catalog; 0 without one. An actor means its weapon.}
Int Function GetWeaponAttackAnimation(Form akItem = None) Native Global
{xNVSE's attack animation index (0 default, 1-6 Attack3-8, 7 left, 8 loop, 9 right, ...) of the catalog's FNV value; 0 without one.}
Float Function GetWeaponSightFOV(Form akItem = None) Native Global
{FNV sight FOV in degrees: the catalog's, or the weapon zoom's FOV multiplier x fDefaultWorldFOV once set.}
Function SetWeaponSightFOV(Float afFOV, Form akItem = None) Native Global
{Gives the weapon its own zoom data with FOV multiplier afFOV / fDefaultWorldFOV. Session only; weapon instances made earlier keep theirs.}
String Function GetScopeModelPath(Form akItem = None) Native Global
{The weapon's FNV scope model: the set one, else the catalog's. Fallout 4 scopes are zoom overlays (ScopeMenu), so the path is data for scripts and HUD code.}
Function SetScopeModelPath(String asPath, Form akItem = None) Native Global
{Session only.}
String Function CompileScript(String asPath) Native Global
{The converted UDF script of a script file under Data\nvse\plugins\scripts\ ("EFOV\EFOV_SC2.txt" -> "FNVUDF:EFOV_EFOV_SC2"); "" when the converter made none. Call on it runs that script's Call.}
; Game load state and event handlers (src/NVSEEvents.cpp)
; =========================================================================================================

Int Function GetGameLoaded(String asScript) Native Global
{1 the first time asScript (the converted script's name) asks after each game load or new game, else 0.}

Int Function GetGameRestarted(String asScript) Native Global
{1 the first time asScript (the converted script's name) asks in this game session, else 0.}

Bool Function SetEventHandler(String asEvent, String asUdf, Form akFirst = None, Form akSecond = None) Native Global
{Runs the converted UDF script asUdf's Global Call() on each asEvent: OnHit (target, attacker), OnDeath (killed, killer), OnActorUnequip (actor, item), LoadGame (save name), OnCellEnter (cell), OnControlDown:<code> / OnControlUp:<code> (FNV control code). akFirst/akSecond keep only events whose first/second argument is that form. Session only, as in xNVSE.}

Bool Function RemoveEventHandler(String asEvent, String asUdf, Form akFirst = None, Form akSecond = None) Native Global
{Removes asUdf's asEvent handlers; with filters, only the handlers registered with those filters.}

Float Function GetInventoryItemHealth(ObjectReference akContainer, Form akItem) Native Global
{FNV current health of akItem in akContainer (the converted `foreach item <- container` item): the worn stack, else the first, as its health fraction times the armor's full health (100 for other items).}

Bool Function SetInventoryItemHealth(ObjectReference akContainer, Form akItem, Float afHealth) Native Global
{Sets the worn stacks of akItem in akContainer (else its first stack) to FNV health afHealth, as GetInventoryItemHealth reads it.}

Float Function GetVariable(Form akForm, String asName) Native Global
{xNVSE GetVariable: the numeric variable asName of a script on akForm (a reference or quest), 0 when it has none. Converted scripts keep the FNV variable names.}

Bool Function SetVariable(Form akForm, String asName, Float afValue) Native Global
{xNVSE SetVariable: sets the numeric variable asName of a script on akForm; False when it has none.}

Bool Function HasVariable(Form akForm, String asName) Native Global
{xNVSE HasVariable: whether a script on akForm declares a variable asName.}

Form Function GetVariableForm(Form akForm, String asName) Native Global
{xNVSE GetRefVariable: the reference/form variable asName of a script on akForm, None when it has none or it is unset.}

Bool Function SetVariableForm(Form akForm, String asName, Form akValue) Native Global
{Sets the reference/form variable asName of a script on akForm; False when it has none or akValue is not of the variable's declared type. None clears it.}

Function DispatchEventAlt(String asEvent) Native Global
{xNVSE DispatchEventAlt: runs the handlers SetEventHandler registered for the mod-defined event asEvent, without arguments.}

Int Function WeaponHasFlag(Int aiFlag, Form akWeapon) Native Global
{ShowOff NVSE WeaponHasFlag: whether akWeapon (a reference: its base) has FNV weapon flag aiFlag (0-7 DNAM Flags1, 8+ Flags2), read from the Fallout 4 flag of the same meaning. Flags Fallout 4 lacks (Don't Use 1st/3rd Person IS Animations, Override - Action Points / Damage to Weapon Mult, Short/Long Burst, Rumble Alternate, Scope has NightVision, Scope from Mod) return 0.}

Float Function GetINIFloatOrDefault_Cached(String asSectionKey, String asFile = "", Float afDefault = 0.0) Native Global
{ShowOff NVSE: the number at asSectionKey ("Section:Key") in Data\config\<asFile> (".ini" added when it has no extension), afDefault when the file or key is missing. Files are read when called, not cached.}
Float Function GetINIFloat_Cached(String asSectionKey, String asFile = "", Float afDefault = 0.0) Native Global
{ShowOff's alias of GetINIFloatOrDefault_Cached.}
String Function GetINIStringOrDefault_Cached(String asSectionKey, String asFile = "", String asDefault = "") Native Global
{ShowOff NVSE: the text at asSectionKey in Data\config\<asFile>, asDefault when the file or key is missing.}
String Function GetINIString_Cached(String asSectionKey, String asFile = "", String asDefault = "") Native Global
{ShowOff's alias of GetINIStringOrDefault_Cached.}
Bool Function ClearFileCacheShowOff(String asFile, Int aiMode) Native Global
{ShowOff NVSE: drops a cached INI (aiMode 0) or JSON (1) file. Fusion caches neither, so the next read already sees the file; returns whether the INI file exists.}

; =========================================================================================================
; Another Millenia's weapon and list commands (FNVX lane AM, src/LaneAM.cpp). Repair lists and weapon skills are
; Fusion:Store values (mod "FNVFormData", owner = the base item) that B21_CND and B21_LegendsOfTheWasteland read.
; =========================================================================================================
Bool Function SetRepairList(FormList akList, Form akItem) Native Global
{xNVSE SetRepairList: akItem (a reference: its base; an actor: its weapon) is repaired with the forms of akList, replacing the FNV repair list the converter recorded. B21_CND reads it through FusionPapyrus_GetRepairList.}

Bool Function SetWeaponSkill(Int aiSkill, Form akItem) Native Global
{xNVSE SetWeaponSkill: the FNV skill actor value (32 Barter .. 45 Unarmed) of akItem (a reference: its base; an actor: its weapon). GetWeaponSkill returns it; B21_LegendsOfTheWasteland reads it through FusionPapyrus_GetWeaponSkill.}

Bool Function SetWeaponRequiredSkill(Int aiSkill, Form akItem) Native Global
{xNVSE SetWeaponRequiredSkill: the skill requirement of akItem (a reference: its base; an actor: its weapon). B21_LegendsOfTheWasteland reads it through FusionPapyrus_GetWeaponRequiredSkill.}

Int Function ListRemoveForm(FormList akList, Form akForm) Global
{xNVSE ListRemoveForm: removes akForm from akList, a record entry or a script-added one; the index it had, -1 when absent.}
  If !akList || !akForm
    Return -1
  EndIf
  Int index = akList.Find(akForm)
  If index >= 0
    akList.RemoveAddedForm(akForm)
    ListRemoveBaseForm(akList, akForm)
  EndIf
  Return index
EndFunction

Bool Function ListRemoveBaseForm(FormList akList, Form akForm) Native Global
{Removes akForm from akList's record entries (FormList.RemoveAddedForm only drops script-added forms).}
