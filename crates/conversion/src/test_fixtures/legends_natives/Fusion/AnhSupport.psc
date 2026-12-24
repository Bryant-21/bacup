Scriptname Fusion:AnhSupport Native Hidden
{Helpers of Fusion:Anh (vector, quaternion, array and key-name routines). Not AnhNVSE commands.}

Float[] Function AnhReadVector3(Int aiArray) Global
{[x, y, z] of a 3-element array, zeros otherwise.}
    Float[] out = new Float[3]
    If Fusion:NVSE.ar_Size(aiArray) == 3
        out[0] = Fusion:NVSE.ar_GetFloatAt(aiArray, 0)
        out[1] = Fusion:NVSE.ar_GetFloatAt(aiArray, 1)
        out[2] = Fusion:NVSE.ar_GetFloatAt(aiArray, 2)
    EndIf
    Return out
EndFunction

Float[] Function AnhReadQuat(Int aiArray) Global
{[w, x, y, z] of a 4-element array stored [x, y, z, w], zeros otherwise.}
    Float[] out = new Float[4]
    If Fusion:NVSE.ar_Size(aiArray) == 4
        out[1] = Fusion:NVSE.ar_GetFloatAt(aiArray, 0)
        out[2] = Fusion:NVSE.ar_GetFloatAt(aiArray, 1)
        out[3] = Fusion:NVSE.ar_GetFloatAt(aiArray, 2)
        out[0] = Fusion:NVSE.ar_GetFloatAt(aiArray, 3)
    EndIf
    Return out
EndFunction

Float[] Function AnhNormalized3(Float[] akVector) Global
{akVector scaled to norm 1 (zeros when its norm is 0).}
    Float norm = Math.Sqrt(akVector[0] * akVector[0] + akVector[1] * akVector[1] + akVector[2] * akVector[2])
    Float scale = 0.0
    If norm > 0.0
        scale = 1.0 / norm
    EndIf
    Float[] out = new Float[3]
    out[0] = akVector[0] * scale
    out[1] = akVector[1] * scale
    out[2] = akVector[2] * scale
    Return out
EndFunction

Float[] Function AnhNormalized4(Float[] akQuat) Global
{akQuat [w, x, y, z] scaled to norm 1 (zeros when its norm is 0).}
    Float norm = Math.Sqrt(akQuat[0] * akQuat[0] + akQuat[1] * akQuat[1] + akQuat[2] * akQuat[2] + akQuat[3] * akQuat[3])
    Float scale = 0.0
    If norm > 0.0
        scale = 1.0 / norm
    EndIf
    Float[] out = new Float[4]
    out[0] = akQuat[0] * scale
    out[1] = akQuat[1] * scale
    out[2] = akQuat[2] * scale
    out[3] = akQuat[3] * scale
    Return out
EndFunction

Float[] Function AnhLerp3(Float[] akA, Float[] akB, Float afT) Global
{akA * (1 - afT) + akB * afT.}
    Float[] out = new Float[3]
    out[0] = akA[0] * (1.0 - afT) + akB[0] * afT
    out[1] = akA[1] * (1.0 - afT) + akB[1] * afT
    out[2] = akA[2] * (1.0 - afT) + akB[2] * afT
    Return out
EndFunction

Int Function AnhVector3Array(Float[] akVector) Global
{New array [x, y, z].}
    Return Fusion:NVSE.ar_List(akVector[0], akVector[1], akVector[2])
EndFunction

Int Function AnhQuatArray(Float[] akQuat) Global
{New array [w, x, y, z].}
    Return Fusion:NVSE.ar_List(akQuat[0], akQuat[1], akQuat[2], akQuat[3])
EndFunction

Float[] Function AnhNumbers(Int aiArray) Global
{The numeric elements of the array, in elementKey order (maps: by elementKey).}
    Int size = Fusion:NVSE.ar_Size(aiArray)
    Float[] out = new Float[128]
    If size <= 0
        Return new Float[0]
    EndIf
    Int keys = Fusion:NVSE.ar_Keys(aiArray)
    Int count = 0
    Int i = 0
    While i < size && count < 128
        If Fusion:NVSE.ar_TypeAt(aiArray, Fusion:NVSE.ar_GetNth(keys, i)) == "Number"
            out[count] = Fusion:NVSE.ar_GetFloatAt(aiArray, Fusion:NVSE.ar_GetNth(keys, i))
            count += 1
        EndIf
        i += 1
    EndWhile
    Float[] result = new Float[0]
    If count > 0
        result = Fusion:Array.SliceFloat(out, 0, count)
    EndIf
    Return result
EndFunction

String Function AnhFixed6(Float afValue) Global
{afValue with six decimals, as C++ std::to_string(float).}
    Return Fusion:NVSE.sv_Construct("%.6f", afValue)
EndFunction

String Function ScancodeToCharHigh(Int aiScancode) Global
{The codes ScancodeToChar's table holds above 127 (the keys 156-211 and mouse 256-265).}
    If aiScancode == 156
        Return "NUM Enter"
    ElseIf aiScancode == 157
        Return "Right Control"
    ElseIf aiScancode == 181
        Return "NUM_Slash"
    ElseIf aiScancode == 184
        Return "Right Alt"
    ElseIf aiScancode == 199
        Return "Home"
    ElseIf aiScancode == 200
        Return "Up Arrow"
    ElseIf aiScancode == 201
        Return "PgUp"
    ElseIf aiScancode == 203
        Return "Left Arrow"
    ElseIf aiScancode == 205
        Return "Right Arrow"
    ElseIf aiScancode == 207
        Return "End"
    ElseIf aiScancode == 208
        Return "Down Arrow"
    ElseIf aiScancode == 209
        Return "PgDown"
    ElseIf aiScancode == 210
        Return "Insert"
    ElseIf aiScancode == 211
        Return "Delete"
    ElseIf aiScancode == 256
        Return "Left Mouse Button"
    ElseIf aiScancode == 257
        Return "Right Mouse Button"
    ElseIf aiScancode == 258
        Return "Middle Mouse Button"
    ElseIf aiScancode >= 259 && aiScancode <= 263
        Return "Mouse Button " + (aiScancode - 256)
    ElseIf aiScancode == 264
        Return "Mouse Wheel Up"
    ElseIf aiScancode == 265
        Return "Mouse Wheel Down"
    EndIf
    Return ""
EndFunction
