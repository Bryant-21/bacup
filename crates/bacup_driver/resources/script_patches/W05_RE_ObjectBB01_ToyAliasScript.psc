Event OnContainerChanged(ObjectReference akNewContainer, ObjectReference akOldContainer)
    Actor PlayerRef = Game.GetPlayer()
    Quest OwningQuest = GetOwningQuest()
    If PlayerAlias == None || PlayerRef == None || akNewContainer != PlayerRef || OwningQuest == None || OwningQuest.IsStageDone(100)
        Return
    EndIf
    If PlayerAlias.GetReference() == None
        PlayerAlias.ForceRefTo(PlayerRef)
    EndIf
    If PlayerAlias.GetReference() == PlayerRef
        OwningQuest.SetStage(100)
    EndIf
EndEvent
