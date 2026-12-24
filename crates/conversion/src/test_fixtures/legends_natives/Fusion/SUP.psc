Scriptname Fusion:SUP Native Hidden
{SUP NVSE plugin script functions for Fallout 4 (FusionPapyrus.dll), for converted Fallout: New Vegas scripts.
Functions keep their SUP name, parameter order and return value, with the Fusion:NVSE rules
(docs/SUP_FUNCTIONS.md, docs/NVSE_FUNCTIONS.md):
- A reference-calling command (ref.Command) becomes a global taking the reference first.
- string_var is a plain Papyrus String; array_var is an Int handle into the Fusion:NVSE array store.
- Output script variables (GetMousePosition x y, GetCalculatedPos x y, ...) become a returned Float array, in
  parameter order, and leave the parameter list.
- File names are relative to the game folder (where Fallout4.exe is); drives, roots and ".." are refused.
Functions marked Native need FusionPapyrus.dll; the rest are plain Papyrus over Fallout 4.}

Int Function GetSUPVersion() Global
{SUP version these functions follow (3.20). SUP 3.20 printed it and returned -1; scripts compare it as a version.}
    Return 320
EndFunction

; =========================================================================================================
; Math
; =========================================================================================================

Float Function Round(Float afValue) Global
{Nearest whole number, halves away from zero.}
    If afValue < 0.0
        Return -Math.Floor(-afValue + 0.5)
    EndIf
    Return Math.Floor(afValue + 0.5)
EndFunction

Float Function RoundAlt(Float afValue, Int aiPrecision = 0, Int aiRound = 0) Global
{afValue cut to aiPrecision decimals: truncated, or rounded half up when aiRound is 1.}
    Float mult = 1.0
    If aiPrecision > 0
        mult = Math.Pow(10.0, aiPrecision as Float)
    EndIf
    Float add = 0.0
    If aiRound == 1
        add = 0.5
    EndIf
    Return ((afValue * mult + add) as Int) as Float / mult
EndFunction

Bool Function IsNumberNAN(Float afValue) Global
{Whether afValue is NaN. (SUP returned NaN when called without an argument; Papyrus has no such call.)}
    Return afValue != afValue
EndFunction

Float Function GetDistanceBetweenPoints(Float afX1, Float afY1, Float afZ1, Float afX2, Float afY2, Float afZ2) Global
{Distance between two points.}
    Float dx = afX2 - afX1
    Float dy = afY2 - afY1
    Float dz = afZ2 - afZ1
    Return Math.Sqrt(dx * dx + dy * dy + dz * dz)
EndFunction

Float Function GetHeadingAngleBetweenPoints(Float afX, Float afY, Float afHeading, Float afTargetX, Float afTargetY) Native Global
{Angle (-180..180) from heading afHeading at (x, y) to the target point.}

Float Function GetHeadingAngleAlt(Float afX, Float afY, Float afHeading, ObjectReference akTarget) Native Global
{GetHeadingAngleBetweenPoints to akTarget's position.}

Float[] Function GetCalculatedPos(ObjectReference akRef, Float afAngle, Float afDistance) Global
{[X, Y] afDistance from akRef along game angle afAngle (degrees, 0 = north).}
    Float[] out = new Float[2]
    out[0] = akRef.GetPositionX() + afDistance * Math.Sin(afAngle)
    out[1] = akRef.GetPositionY() + afDistance * Math.Cos(afAngle)
    Return out
EndFunction

Float[] Function GetCalculatedPosAlt(Float afAngle, Float afDistance, Float afX, Float afY) Global
{[X, Y] afDistance from (afX, afY) along game angle afAngle (degrees).}
    Float[] out = new Float[2]
    out[0] = afX + afDistance * Math.Sin(afAngle)
    out[1] = afY + afDistance * Math.Cos(afAngle)
    Return out
EndFunction

Float[] Function GetCalculatedPosFrame(Float afX, Float afY, Float afZ, Float afEndX, Float afEndY, Float afEndZ, Float afFrames) Global
{[X, Y, Z] one step of afFrames from the start point toward the end point.}
    Float[] out = new Float[3]
    out[0] = afX + (afEndX - afX) / afFrames
    out[1] = afY + (afEndY - afY) / afFrames
    out[2] = afZ + (afEndZ - afZ) / afFrames
    Return out
EndFunction

; =========================================================================================================
; Files and INI
; =========================================================================================================

Int Function GetFileSize(String asPath) Native Global
{Size in bytes of a file under the game folder, -1 when missing or refused.}

Float Function ReadINIFloatFromFile(String asPath, String asSection, String asKey) Native Global
{Number at [asSection] asKey of an INI file under the game folder, 0 when missing.}

Float Function ReadINIFloatFromFileAlt(String asPath, String asSection, String asKey) Native Global
{ReadINIFloatFromFile, but NaN when the file, key or number is missing (test with IsNumberNAN).}

String Function ReadINIStringFromFile(String asPath, String asSection, String asKey) Native Global
{Text at [asSection] asKey of an INI file under the game folder, "" when missing.}

Int Function ReadINISectionsFromFile(String asPath) Native Global
{Array of the INI file's section names, in file order.}

Int Function ReadINISectionKeysFromFile(String asPath, String asSection) Native Global
{Array of the key names in [asSection], in file order.}

Int Function GetFileTime(String asPath, Int aiWhich) Native Global
{StringMap Year, Month, Day, Hour, Minute (zero-padded strings, local time) of the file's creation (0), last
access (1) or last write (other); empty when missing.}

String Function GetFileTimeSTR(String asPath, Int aiWhich, Int aiFormat = 0) Native Global
{The same time as text: aiFormat 1 = "MM/DD/YYYY  hh:mm", else "DD/MM/YYYY  hh:mm".}

; =========================================================================================================
; System
; =========================================================================================================

Function StringToClipboard(String asText) Native Global
{Puts the text on the Windows clipboard.}

String Function ClipboardToString() Native Global
{Text on the Windows clipboard, "" when none.}

Bool Function IsProgramRunning(String asExeName) Native Global
{Whether a process with that executable name ("notepad.exe") is running.}

Float[] Function GetMousePosition() Native Global
{[X, Y] of the Windows cursor in screen pixels.}

Function DumpLoadOrder() Native Global
{Writes the load order to the FusionPapyrus log.}

String Function GetModTraitSTR(Int aiModIndex, Int aiTrait) Native Global
{Author (aiTrait 0) or description (1) from the header of the plugin at that load-order index.}

; =========================================================================================================
; Actors
; =========================================================================================================

Actor Function FindClosestActor(Float afX, Float afY, Float afZ, Bool abIncludeDead = False, Bool abIncludeTeammates = False, Float afMaxDistance = 0.0) Native Global
{Closest high-process actor to the point (not the player); dead actors and player teammates only when asked;
afMaxDistance 0 = no limit.}

Actor Function FindClosestActorFromRef(ObjectReference akRef, Bool abIncludeDead = False, Bool abIncludeTeammates = False, Float afMaxDistance = 0.0) Native Global
{FindClosestActor around akRef, excluding akRef.}

Actor Function FindRandomActor(Float afX, Float afY, Float afZ, Bool abIncludeDead = False, Bool abIncludeTeammates = False, Float afMaxDistance = 0.0) Native Global
{A random actor among those FindClosestActor would consider.}

Actor Function FindRandomActorFromRef(ObjectReference akRef, Bool abIncludeDead = False, Bool abIncludeTeammates = False, Float afMaxDistance = 0.0) Native Global
{FindRandomActor around akRef, excluding akRef.}

; =========================================================================================================
; array_var (Fusion:NVSE array store)
; =========================================================================================================

Int Function Ar_GetRandomKey(Int aiArray) Native Global
{Random index 0..size-1 of the array, 0 when empty.}

String Function Ar_GetRandomKeyMap(Int aiArray) Native Global
{A random key of a map as text (numeric keys as "%f"), "" when empty.}

Bool Function Ar_HasInvalidRefs(Int aiArray, Int aiNestedIndex = -1) Native Global
{Whether a form element no longer resolves; with aiNestedIndex, checks the array stored at that index instead.}

Float[] Function Ar_SetFloatsFrom(Int aiArray) Native Global
{The array's first 10 elements as numbers (non-numbers 0): the values SUP copied into its 10 output variables.}
