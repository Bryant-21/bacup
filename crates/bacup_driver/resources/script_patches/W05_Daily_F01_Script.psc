Event OnQuestInit()
    ; Alias 5 already rolled the stolen item from 559C76.
    ObjectReference stolenItem = None
    If alias_Maguffin != None
        stolenItem = alias_Maguffin.GetReference()
    EndIf
    If stolenItem != None
        Form itemBase = stolenItem.GetBaseObject()
        Int index = 0
        While index < Maguffins.Length && Maguffins[index].itemRef != itemBase
            index += 1
        EndWhile
        If index < Maguffins.Length
            SetStage(Maguffins[index].stageID)
        EndIf
    EndIf

    Actor thief = alias_Thief.GetActorReference()
    ; The alias creates the item disabled on the ground beside the thief.
    If stolenItem != None && thief != None
        stolenItem.Enable()
        thief.AddItem(stolenItem, 1, True)
    EndIf
    ObjectReference player = alias_Player.GetReference()
    If thief != None && player != None
        RegisterForDistanceLessThanEvent(player, thief, MaxDistance as Float)
    EndIf
EndEvent

Event OnDistanceLessThan(ObjectReference akObj1, ObjectReference akObj2, Float afDistance)
    If !IsRunning() || !IsStageDone(200) || IsStageDone(400)
        Return
    EndIf
    If W05_Daily_F01_SignalStrengthMessage != None
        W05_Daily_F01_SignalStrengthMessage.Show(afDistance)
    EndIf
    SetStage(300)
EndEvent
