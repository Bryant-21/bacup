Scriptname B21:WorkshopPackin Extends ObjectReference

; FO76's build menu places a pack-in: several objects laid out together, linked and wired. FO4 can only build one
; object, so the converter makes the main piece buildable and this script adds the others around it.

Struct Part
    Form Base
    Float X
    Float Y
    Float Z
    Float Angle
    Float Scale = 1.0
    Bool Powered
EndStruct

; Part indexes; -1 is this reference.
Struct Link
    Int From
    Int To
    Keyword Via
EndStruct

Struct Wire
    Int From
    Int To
EndStruct

Part[] Property Parts Auto Const Mandatory
Link[] Property Links Auto Const
Wire[] Property Wires Auto Const
Form Property WireSpline Auto Const
Keyword Property WorkshopItem Auto Const Mandatory
Keyword Property StackedItemParent Auto Const Mandatory

ObjectReference[] placedParts

Event OnWorkshopObjectPlaced(ObjectReference akReference)
    If placedParts != None
        Return
    EndIf
    placedParts = new ObjectReference[Parts.Length]
    Int index = 0
    While index < Parts.Length
        ObjectReference piece = PlaceAtMe(Parts[index].Base, 1, True, True, False)
        placedParts[index] = piece
        If piece != None
            If Parts[index].Scale != 1.0
                piece.SetScale(Parts[index].Scale)
            EndIf
            piece.SetLinkedRef(Self, StackedItemParent)
            If Parts[index].Powered
                piece.SetLinkedRef(GetLinkedRef(WorkshopItem), WorkshopItem)
            EndIf
        EndIf
        index += 1
    EndWhile
    index = 0
    While Links != None && index < Links.Length
        ObjectReference origin = PieceAt(Links[index].From)
        If origin != None
            origin.SetLinkedRef(PieceAt(Links[index].To), Links[index].Via)
        EndIf
        index += 1
    EndWhile
    Arrange()
    index = 0
    While index < placedParts.Length
        If placedParts[index] != None
            placedParts[index].Enable()
            If placedParts[index] as DefaultKeypadScript
                (placedParts[index] as DefaultKeypadScript).UseAsWorkshopSwitch()
            EndIf
        EndIf
        index += 1
    EndWhile
    index = 0
    While Wires != None && index < Wires.Length
        ObjectReference first = PieceAt(Wires[index].From)
        ObjectReference second = PieceAt(Wires[index].To)
        If first != None && second != None && first.WaitFor3DLoad() && second.WaitFor3DLoad()
            ; By name: AttachWire is F4SE's, whose headers the converting machine may not have.
            Var[] ends = new Var[2]
            ends[0] = second
            ends[1] = WireSpline
            first.CallFunction("AttachWire", ends)
        EndIf
        index += 1
    EndWhile
EndEvent

Event OnWorkshopObjectMoved(ObjectReference akReference)
    Arrange()
EndEvent

Event OnWorkshopObjectDestroyed(ObjectReference akReference)
    ObjectReference[] removed = placedParts
    placedParts = None
    Int index = 0
    While removed != None && index < removed.Length
        ObjectReference piece = removed[index]
        If piece != None
            If piece.GetBaseObject() as Container
                piece.RemoveAllItems(Game.GetPlayer())
            EndIf
            piece.SetLinkedRef(None, StackedItemParent)
            piece.SetLinkedRef(None, WorkshopItem)
            piece.DisableNoWait()
            piece.Delete()
        EndIf
        index += 1
    EndWhile
EndEvent

ObjectReference Function PieceAt(Int aiIndex)
    If aiIndex < 0
        Return Self
    EndIf
    Return placedParts[aiIndex]
EndFunction

Function Arrange()
    Float turn = GetAngleZ()
    Float sine = Math.Sin(turn)
    Float cosine = Math.Cos(turn)
    Int index = 0
    While placedParts != None && index < placedParts.Length
        Part spec = Parts[index]
        If placedParts[index] != None
            placedParts[index].MoveTo(Self, spec.X * cosine + spec.Y * sine, spec.Y * cosine - spec.X * sine, spec.Z, False)
            placedParts[index].SetAngle(0.0, 0.0, turn + spec.Angle)
        EndIf
        index += 1
    EndWhile
EndFunction
