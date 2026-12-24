Function Fragment_Stage_0000_Item_00()
    NWOT_NukacadePointerQuestScript pointer = (Self as Quest) as NWOT_NukacadePointerQuestScript
    If pointer != None
        pointer.ShowPointer()
    EndIf
EndFunction

Function Fragment_Stage_0010_Item_00()
    SetObjectiveCompleted(0, True)
    Stop()
EndFunction
