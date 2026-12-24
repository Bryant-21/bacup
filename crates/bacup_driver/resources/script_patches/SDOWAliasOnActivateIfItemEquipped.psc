Event OnActivate(ObjectReference akActionRef)
    Actor playerRef = Game.GetPlayer()
    Quest owner = GetOwningQuest()
    If akActionRef != playerRef || owner == None || !owner.IsRunning() || owner.IsStageDone(StageToSet)
        Return
    EndIf
    If preReqStage >= 0 && !owner.IsStageDone(preReqStage)
        Return
    EndIf
    If EquippedItemRequired == None || playerRef.GetEquippedWeapon() != EquippedItemRequired
        If ItemNotEquippedMessage != None
            ItemNotEquippedMessage.Show()
        EndIf
        If SetAlternativeStageifItemNotEquipped > 0 && !owner.IsStageDone(SetAlternativeStageifItemNotEquipped)
            owner.SetStage(SetAlternativeStageifItemNotEquipped)
        EndIf
        Return
    EndIf
    If SoundToPlay != None
        SoundToPlay.Play(playerRef)
    EndIf
    owner.SetStage(StageToSet)
EndEvent
