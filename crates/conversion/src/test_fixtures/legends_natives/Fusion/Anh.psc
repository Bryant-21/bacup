Scriptname Fusion:Anh Native Hidden
{AnhNVSE plugin script functions for Fallout 4 (FusionPapyrus.dll), for converted Fallout: New Vegas scripts.
Functions keep their AnhNVSE name, parameter order and return value, with the Fusion:NVSE rules
(docs/ANH_FUNCTIONS.md, docs/NVSE_FUNCTIONS.md):
- string_var is a plain Papyrus String; array_var is an Int handle into the Fusion:NVSE array store.
- Item arguments (ObjectID item?) take a base form or a reference (its base); omitted, the calling reference's base
  (the converter passes the calling reference). For the weapon commands an actor means its equipped weapon.
- Sinh, Cosh and Tanh are Fusion:NVSE's (xNVSE has the same commands).
Functions marked Native need FusionPapyrus.dll; the rest are plain Papyrus over Fusion:NVSE.}

; =========================================================================================================
; Math
; =========================================================================================================

Float Function DegToRad(Float afDegrees) Global
{afDegrees in radians.}
    Return afDegrees * 0.0174532925
EndFunction

Float Function RadToDeg(Float afRadians) Global
{afRadians in degrees.}
    Return afRadians * 57.2957795131
EndFunction

Int Function GetAngleQuadrant(Float afAngle) Global
{Quadrant 1-4 of the angle: it is rounded up to a whole number and taken modulo 360 as degrees (AnhNVSE's
description says radians, its code does not convert).}
    Int whole = Math.Ceiling(afAngle)
    whole = whole % 360
    If whole < 0
        whole += 360
    EndIf
    Return (whole / 90) % 4 + 1
EndFunction

; Vectors are Fusion:NVSE arrays of 3 numbers (any other size reads as 0, 0, 0). Quaternions are read from arrays
; [x, y, z, w] and returned as arrays [w, x, y, z]: AnhNVSE's own (asymmetric) layout.

Int Function V3NormalizeAlt(Int aiVector) Global
{New array: the vector at norm 1 (0, 0, 0 for a zero vector).}
    Return Fusion:AnhSupport.AnhVector3Array(Fusion:AnhSupport.AnhNormalized3(Fusion:AnhSupport.AnhReadVector3(aiVector)))
EndFunction

Int Function V3CrossproductAlt(Int aiA, Int aiB) Global
{New array: AnhNVSE's cross product, whose sign is that of b x a.}
    Float[] a = Fusion:AnhSupport.AnhReadVector3(aiA)
    Float[] b = Fusion:AnhSupport.AnhReadVector3(aiB)
    Float[] out = new Float[3]
    out[0] = b[1] * a[2] - b[2] * a[1]
    out[1] = b[2] * a[0] - b[0] * a[2]
    out[2] = b[0] * a[1] - b[1] * a[0]
    Return Fusion:AnhSupport.AnhVector3Array(out)
EndFunction

Float Function V3Dotproduct(Int aiA, Int aiB) Global
{Dot product of the two vectors.}
    Float[] a = Fusion:AnhSupport.AnhReadVector3(aiA)
    Float[] b = Fusion:AnhSupport.AnhReadVector3(aiB)
    Return a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
EndFunction

Int Function V3Lerp(Int aiA, Int aiB, Float afT) Global
{New array: aiA * (1 - afT) + aiB * afT.}
    Return Fusion:AnhSupport.AnhVector3Array(Fusion:AnhSupport.AnhLerp3(Fusion:AnhSupport.AnhReadVector3(aiA), Fusion:AnhSupport.AnhReadVector3(aiB), afT))
EndFunction

Int Function GenerateBezierPoint(Int aiA, Int aiB, Int aiC, Float afT) Global
{New array: the point at afT of the quadratic Bezier curve through the three control points.}
    Float[] a = Fusion:AnhSupport.AnhReadVector3(aiA)
    Float[] b = Fusion:AnhSupport.AnhReadVector3(aiB)
    Float[] c = Fusion:AnhSupport.AnhReadVector3(aiC)
    Return Fusion:AnhSupport.AnhVector3Array(Fusion:AnhSupport.AnhLerp3(Fusion:AnhSupport.AnhLerp3(a, b, afT), Fusion:AnhSupport.AnhLerp3(b, c, afT), afT))
EndFunction

Int Function V3Mult(Int aiA, Int aiB) Global
{New array: the component-wise product.}
    Float[] a = Fusion:AnhSupport.AnhReadVector3(aiA)
    Float[] b = Fusion:AnhSupport.AnhReadVector3(aiB)
    Float[] out = new Float[3]
    out[0] = a[0] * b[0]
    out[1] = a[1] * b[1]
    out[2] = a[2] * b[2]
    Return Fusion:AnhSupport.AnhVector3Array(out)
EndFunction

Int Function V3MultByScalar(Int aiVector, Float afScalar) Global
{New array: the vector times afScalar.}
    Float[] a = Fusion:AnhSupport.AnhReadVector3(aiVector)
    Float[] out = new Float[3]
    out[0] = a[0] * afScalar
    out[1] = a[1] * afScalar
    out[2] = a[2] * afScalar
    Return Fusion:AnhSupport.AnhVector3Array(out)
EndFunction

Int Function QNormalizeAlt(Int aiQuat) Global
{New array [w, x, y, z]: the quaternion at norm 1 (zeros for a zero quaternion).}
    Return Fusion:AnhSupport.AnhQuatArray(Fusion:AnhSupport.AnhNormalized4(Fusion:AnhSupport.AnhReadQuat(aiQuat)))
EndFunction

Int Function QMultQuatQuatAlt(Int aiA, Int aiB) Global
{New array [w, x, y, z]: the Hamilton product a * b.}
    Float[] a = Fusion:AnhSupport.AnhReadQuat(aiA)
    Float[] b = Fusion:AnhSupport.AnhReadQuat(aiB)
    Float[] out = new Float[4]
    out[0] = a[0] * b[0] - a[1] * b[1] - a[2] * b[2] - a[3] * b[3]
    out[1] = a[0] * b[1] + a[1] * b[0] - a[2] * b[3] + a[3] * b[2]
    out[2] = a[0] * b[2] + a[1] * b[3] + a[2] * b[0] - a[3] * b[1]
    out[3] = a[0] * b[3] - a[1] * b[2] + a[2] * b[1] + a[3] * b[0]
    Return Fusion:AnhSupport.AnhQuatArray(out)
EndFunction

Int Function QMultQuatVector3Alt(Int aiQuat, Int aiVector) Global
{New array [x, y, z]: the vector rotated by the quaternion.}
    Float[] q = Fusion:AnhSupport.AnhReadQuat(aiQuat)
    Float[] v = Fusion:AnhSupport.AnhReadVector3(aiVector)
    Float t2 = q[0] * q[1]
    Float t3 = q[0] * q[2]
    Float t4 = q[0] * q[3]
    Float t5 = -q[1] * q[1]
    Float t6 = q[1] * q[2]
    Float t7 = q[1] * q[3]
    Float t8 = -q[2] * q[2]
    Float t9 = q[2] * q[3]
    Float t10 = -q[3] * q[3]
    Float[] out = new Float[3]
    out[0] = 2.0 * ((t8 + t10) * v[0] + (t6 + t4) * v[1] + (t7 - t3) * v[2]) + v[0]
    out[1] = 2.0 * ((t6 - t4) * v[0] + (t5 + t10) * v[1] + (t9 + t2) * v[2]) + v[1]
    out[2] = 2.0 * ((t7 + t3) * v[0] + (t9 - t2) * v[1] + (t5 + t8) * v[2]) + v[2]
    Return Fusion:AnhSupport.AnhVector3Array(out)
EndFunction

Int Function QFromAxisAngleAlt(Int aiAxis, Float afAngle) Global
{New array [w, x, y, z]: the rotation of afAngle degrees around the axis.}
    Float[] axis = Fusion:AnhSupport.AnhNormalized3(Fusion:AnhSupport.AnhReadVector3(aiAxis))
    Float half = afAngle / 2.0
    Float s = Math.Sin(half)
    Float[] out = new Float[4]
    out[0] = Math.Cos(half)
    out[1] = axis[0] * s
    out[2] = axis[1] * s
    out[3] = axis[2] * s
    Return Fusion:AnhSupport.AnhQuatArray(out)
EndFunction

Int Function QInterpolateAlt(Int aiA, Int aiB, Float afT, Int aiSlerp) Global
{New array [w, x, y, z] between the quaternions: spherical when aiSlerp is non-zero, else normalized linear.}
    Float[] a = Fusion:AnhSupport.AnhReadQuat(aiA)
    Float[] b = Fusion:AnhSupport.AnhReadQuat(aiB)
    Float[] out = new Float[4]
    Int i
    If aiSlerp != 0
        a = Fusion:AnhSupport.AnhNormalized4(a)
        b = Fusion:AnhSupport.AnhNormalized4(b)
    EndIf
    Float cosHalf = a[0] * b[0] + a[1] * b[1] + a[2] * b[2] + a[3] * b[3]
    If aiSlerp != 0
        If Math.Abs(cosHalf) >= 1.0
            Return Fusion:AnhSupport.AnhQuatArray(a)
        EndIf
        If cosHalf < 0.0
            i = 0
            While i < 4
                a[i] = -a[i]
                i += 1
            EndWhile
        EndIf
        ; Math.Acos and Math.Sin work in degrees, so the angle never goes through radians.
        Float halfTheta = Math.Acos(cosHalf)
        Float sinHalf = Math.Sqrt(1.0 - cosHalf * cosHalf)
        If Math.Abs(sinHalf) < 0.001
            i = 0
            While i < 4
                out[i] = a[i] * 0.5 + b[i] * 0.5
                i += 1
            EndWhile
        Else
            Float ratioA = Math.Sin((1.0 - afT) * halfTheta) / sinHalf
            Float ratioB = Math.Sin(afT * halfTheta) / sinHalf
            i = 0
            While i < 4
                out[i] = a[i] * ratioA + b[i] * ratioB
                i += 1
            EndWhile
        EndIf
        Return Fusion:AnhSupport.AnhQuatArray(out)
    EndIf
    If cosHalf < 0.0
        i = 0
        While i < 4
            a[i] = -a[i]
            i += 1
        EndWhile
    EndIf
    i = 0
    While i < 4
        out[i] = a[i] + (b[i] - a[i]) * afT
        i += 1
    EndWhile
    Return Fusion:AnhSupport.AnhQuatArray(Fusion:AnhSupport.AnhNormalized4(out))
EndFunction

; =========================================================================================================
; Arrays: numeric elements only (strings, forms and nested arrays are skipped); 0 for an array with none
; =========================================================================================================

Float Function Ar_Min(Int aiArray) Global
{Smallest numeric element (the first 128 elements are read; Papyrus arrays hold 128).}
    Float[] values = Fusion:AnhSupport.AnhNumbers(aiArray)
    If values.Length == 0
        Return 0.0
    EndIf
    Float best = values[0]
    Int i = 1
    While i < values.Length
        If values[i] < best
            best = values[i]
        EndIf
        i += 1
    EndWhile
    Return best
EndFunction

Float Function Ar_Max(Int aiArray) Global
{Largest numeric element (the first 128 elements are read).}
    Float[] values = Fusion:AnhSupport.AnhNumbers(aiArray)
    If values.Length == 0
        Return 0.0
    EndIf
    Float best = values[0]
    Int i = 1
    While i < values.Length
        If values[i] > best
            best = values[i]
        EndIf
        i += 1
    EndWhile
    Return best
EndFunction

Float Function Ar_RangeMath(Int aiArray) Global
{Largest minus smallest numeric element.}
    Return Ar_Max(aiArray) - Ar_Min(aiArray)
EndFunction

; =========================================================================================================
; Strings
; =========================================================================================================

String Function Sv_PadStart(String asText, Int aiLength, String asPad) Global
{asText with asPad repeated in front, cut to fill it up to aiLength characters; unchanged when already that long.}
    Int missing = aiLength - Fusion:NVSE.sv_Length(asText)
    If missing <= 0 || asPad == ""
        Return asText
    EndIf
    String fill = ""
    While Fusion:NVSE.sv_Length(fill) < missing
        fill = fill + asPad
    EndWhile
    Return Fusion:NVSE.sv_SubString(fill, Fusion:NVSE.sv_Length(fill) - missing, missing) + asText
EndFunction

String Function Sv_PadEnd(String asText, Int aiLength, String asPad) Global
{asText with asPad repeated behind it, cut to fill it up to aiLength characters; unchanged when already that long.}
    Int missing = aiLength - Fusion:NVSE.sv_Length(asText)
    If missing <= 0 || asPad == ""
        Return asText
    EndIf
    String fill = ""
    While Fusion:NVSE.sv_Length(fill) < missing
        fill = fill + asPad
    EndWhile
    Return asText + Fusion:NVSE.sv_SubString(fill, 0, missing)
EndFunction

String Function Sv_Capitalize(String asText) Global
{asText with its first character upper-case.}
    If asText == ""
        Return asText
    EndIf
    Return Fusion:NVSE.sv_ToUpper(Fusion:NVSE.sv_SubString(asText, 0, 1)) + Fusion:NVSE.sv_SubString(asText, 1)
EndFunction

String Function ArrayToString(Int aiArray) Global
{The array's numbers as text (six decimals, "65.000000") and the first character of each string element, joined
in elementKey order; forms and nested arrays add nothing.}
    String out = ""
    Int size = Fusion:NVSE.ar_Size(aiArray)
    If size <= 0
        Return out
    EndIf
    Int keys = Fusion:NVSE.ar_Keys(aiArray)
    Int i = 0
    While i < size
        Var elementKey = Fusion:NVSE.ar_GetNth(keys, i)
        String kind = Fusion:NVSE.ar_TypeAt(aiArray, elementKey)
        If kind == "Number"
            out = out + Fusion:AnhSupport.AnhFixed6(Fusion:NVSE.ar_GetFloatAt(aiArray, elementKey))
        ElseIf kind == "String"
            out = out + Fusion:NVSE.sv_SubString(Fusion:NVSE.ar_GetStringAt(aiArray, elementKey), 0, 1)
        EndIf
        i += 1
    EndWhile
    Return out
EndFunction

String Function ScancodeToChar(Int aiScancode) Global
{Key name of a DirectInput scancode or mouse button code (256-265) as AnhNVSE spells it ("Left Control", "F1",
"Spacebar"); "" for a code it does not name.}
    String[] names = new String[128]
    names[1] = "Escape"
    names[2] = "1"
    names[3] = "2"
    names[4] = "3"
    names[5] = "4"
    names[6] = "5"
    names[7] = "6"
    names[8] = "7"
    names[9] = "8"
    names[10] = "9"
    names[11] = "0"
    names[12] = "-"
    names[13] = "="
    names[14] = "Backspace"
    names[15] = "Tab"
    names[16] = "Q"
    names[17] = "W"
    names[18] = "E"
    names[19] = "R"
    names[20] = "T"
    names[21] = "Y"
    names[22] = "U"
    names[23] = "I"
    names[24] = "O"
    names[25] = "P"
    names[26] = "Left Bracket"
    names[27] = "Right Bracket"
    names[28] = "Enter"
    names[29] = "Left Control"
    names[30] = "A"
    names[31] = "S"
    names[32] = "D"
    names[33] = "F"
    names[34] = "G"
    names[35] = "H"
    names[36] = "J"
    names[37] = "K"
    names[38] = "L"
    names[39] = ";"
    names[40] = "'"
    names[41] = "~"
    names[42] = "Left Shift"
    names[43] = "Back Slash"
    names[44] = "Z"
    names[45] = "X"
    names[46] = "C"
    names[47] = "V"
    names[48] = "B"
    names[49] = "N"
    names[50] = "M"
    names[51] = "Comma"
    names[52] = "Period"
    names[53] = "Forward Slash"
    names[54] = "Right Shift"
    names[55] = "NUM *"
    names[56] = "Left Alt"
    names[57] = "Spacebar"
    names[58] = "Caps Lock"
    names[59] = "F1"
    names[60] = "F2"
    names[61] = "F3"
    names[62] = "F4"
    names[63] = "F5"
    names[64] = "F6"
    names[65] = "F7"
    names[66] = "F8"
    names[67] = "F9"
    names[68] = "F10"
    names[69] = "Num Lock"
    names[70] = "Scroll Lock"
    names[71] = "NUM7"
    names[72] = "NUM8"
    names[73] = "NUM9"
    names[74] = "NUM Minus"
    names[75] = "NUM4"
    names[76] = "NUM5"
    names[77] = "NUM6"
    names[78] = "NUM Plus"
    names[79] = "NUM1"
    names[80] = "NUM2"
    names[81] = "NUM3"
    names[82] = "NUM0"
    names[83] = "NUM Period"
    names[87] = "F11"
    names[88] = "F12"
    If aiScancode >= 0 && aiScancode <= 127
        Return names[aiScancode]
    EndIf
    Return Fusion:AnhSupport.ScancodeToCharHigh(aiScancode)
EndFunction

; =========================================================================================================
; Meshes
; =========================================================================================================

Function UpdateTubeMesh(ObjectReference akRef, String asBone, Int aiPoints, Int aiA, Int aiB, Int aiC) Global
{ref.UpdateTubeMesh: places the nodes asBone1 .. asBone<aiPoints> of the reference's 3D (local translation) along the
quadratic Bezier curve through the three control points (arrays of 3 numbers), the last node on the third point.}
    Float[] a = Fusion:AnhSupport.AnhReadVector3(aiA)
    Float[] b = Fusion:AnhSupport.AnhReadVector3(aiB)
    Float[] c = Fusion:AnhSupport.AnhReadVector3(aiC)
    Int i = 1
    While i <= aiPoints
        Float t = i as Float / aiPoints as Float
        Fusion:SKSE.SetNodeLocalPosition(akRef, asBone + i, Fusion:AnhSupport.AnhLerp3(Fusion:AnhSupport.AnhLerp3(a, b, t), Fusion:AnhSupport.AnhLerp3(b, c, t), t), False)
        i += 1
    EndWhile
EndFunction

; =========================================================================================================
; Quests
; =========================================================================================================

Int Function GetQuestCompletedAlt(Quest akQuest) Global
{Whether the quest is completed (1) or not (0); also a condition function (CTDA 9732).}
    If akQuest && akQuest.IsCompleted()
        Return 1
    EndIf
    Return 0
EndFunction

; =========================================================================================================
; Armor, weapons, zones, camera (src/Anh.cpp)
; =========================================================================================================

Int Function GetArmorARAlt(Form akItem = None) Native Global
{Armor rating of the armor (a reference: its base), 0 for anything else. AnhNVSE divides FNV's stored rating (AR x 100)
by 100; a Fallout 4 armor rating (ARMO DNAM) is already that number.}

Function SetArmorARAlt(Int aiRating, Form akItem = None) Native Global
{Sets the armor's rating (see GetArmorARAlt), 0-65535. Runtime only, as AnhNVSE.}

Function SetWeaponAnimShotsPerSec(Float afShotsPerSec, Form akItem = None) Native Global
{Shots per second of the weapon (GetWeaponAnimShotsPerSec reads it back): sets the fire seconds when the weapon has
them, else the attack delay. Zero and below are ignored. Runtime only.}

Function SetWeaponAnimReloadTime(Float afSeconds, Form akItem = None) Native Global
{Reload seconds (the weapon's ranged data). Ignored for a weapon without ranged data. Runtime only.}

Function SetWeaponRumbleDuration(Float afSeconds, Form akItem = None) Native Global
{Firing rumble duration (the weapon's ranged data). Runtime only.}

Function SetWeaponRumbleRightMotor(Float afStrength, Form akItem = None) Native Global
{Firing rumble strength of the right motor. Runtime only.}

Function SetWeaponRumbleLeftMotor(Float afStrength, Form akItem = None) Native Global
{Firing rumble strength of the left motor. Runtime only.}

Function SetWeaponRumbleWavelength(Float afSeconds, Form akItem = None) Native Global
{Rumble wavelength in seconds, stored as Fallout 4's rumble period in milliseconds. Runtime only.}

Int Function GetZoneMinLevel(Form akZone) Native Global
{Minimum level of an encounter zone, -1 for anything else.}

Int Function GetZoneMatchLevel(Form akZone) Native Global
{1 when the zone matches the player's level below its minimum (FNV's strict minimum level flag), else 0; -1 for
anything else.}

Form Function GetZoneOwner(Form akZone) Native Global
{Owner (faction or actor base) of an encounter zone, None when it has none.}

Int Function GetZoneLevel(Form akZone) Native Global
{The level the zone is currently scaled to (what the game computed when it was last entered), 0 for anything else.}

Function SetZoneMinLevel(Form akZone, Int aiLevel) Native Global
{Minimum level of an encounter zone, 0-127. Runtime only.}

Function SetZoneOwner(Form akZone, Form akOwner = None) Native Global
{Owner of an encounter zone; None or the player (reference 0x14) means the player's base actor. Runtime only.}

Float Function GetCameraFOV(Int aiFirstPerson) Native Global
{Current field of view in degrees of the player camera: first-person (non-zero) or world.}
