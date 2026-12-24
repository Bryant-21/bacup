Function SelectTech(MiscObject[] akPool, Int aiCount, MiscObject[] akSelection)
    MiscObject[] available = New MiscObject[0]
    Int index = 0
    While akPool && index < akPool.Length
        If akPool[index] != None
            available.Add(akPool[index])
        EndIf
        index += 1
    EndWhile
    While aiCount > 0 && available.Length > 0
        index = Utility.RandomInt(0, available.Length - 1)
        akSelection.Add(available[index])
        available.Remove(index)
        aiCount -= 1
    EndWhile
EndFunction

Function PrepareCampTech()
    If B21PlacedCampTech != None || IsStopping() || IsStopped() || IsStageDone(1000)
        Return
    EndIf
    Int setupRun = B21CampTechRun
    ObjectReference[] owned = New ObjectReference[3]
    B21PlacedCampTech = owned
    MiscObject[] selected = New MiscObject[0]
    SelectTech(PoorTech, numPoorTech, selected)
    SelectTech(GoodTech, numGoodTech, selected)
    ReferenceAlias[] markers = New ReferenceAlias[3]
    markers[0] = ObjectMarker01
    markers[1] = ObjectMarker02
    markers[2] = ObjectMarker03
    ObjectReference stash = CampTechContainer.GetReference()
    Int slot = 0
    While selected.Length > 0 && setupRun == B21CampTechRun && !IsStopping()
        Int index = Utility.RandomInt(0, selected.Length - 1)
        MiscObject tech = selected[index]
        If !stash || stash.GetItemCount(tech) == 0
            ObjectReference placed = None
            If slot < markers.Length && markers[slot] != None
                ObjectReference marker = markers[slot].GetReference()
                If marker != None
                    placed = marker.PlaceAtMe(tech, 1, False, True)
                EndIf
            EndIf
            If placed != None
                owned[slot] = placed
                RegisterForRemoteEvent(placed, "OnContainerChanged")
                If setupRun != B21CampTechRun || IsStopping() || IsStopped()
                    RemoveUnclaimedTech(placed)
                    Return
                EndIf
                placed.EnableNoWait()
            ElseIf stash && setupRun == B21CampTechRun && !IsStopping() && !IsStopped()
                stash.AddItem(tech, 1, True)
            EndIf
            slot += 1
        EndIf
        selected.Remove(index)
    EndWhile
EndFunction

Event ObjectReference.OnContainerChanged(ObjectReference akSender, ObjectReference akNewContainer, ObjectReference akOldContainer)
    ; Once picked up, the item belongs to its new owner even if dropped later.
    ObjectReference[] owned = B21PlacedCampTech
    If akNewContainer != None && owned != None
        Int slot = owned.Find(akSender)
        If slot >= 0
            owned[slot] = None
            UnregisterForRemoteEvent(akSender, "OnContainerChanged")
        EndIf
    EndIf
EndEvent

Function RemoveUnclaimedTech(ObjectReference akTech)
    If akTech != None && !akTech.IsDeleted()
        UnregisterForRemoteEvent(akTech, "OnContainerChanged")
        If akTech.GetContainer() == None
            akTech.DisableNoWait()
            akTech.Delete()
        EndIf
    EndIf
EndFunction

Function ClearCampTech()
    B21CampTechRun += 1
    ObjectReference[] owned = B21PlacedCampTech
    B21PlacedCampTech = None
    Int slot = 0
    While owned && slot < owned.Length
        RemoveUnclaimedTech(owned[slot])
        slot += 1
    EndWhile
EndFunction

Function SuggestTech(ObjectReference akSpeakerRef, Form akTech, Int aiTier)
    Actor playerRef = Game.GetPlayer()
    If !IsRunning() || IsStageDone(300) || !akSpeakerRef || !playerRef || !akTech
        Return
    EndIf
    Int count = playerRef.GetItemCount(akTech)
    If count > 0
        playerRef.RemoveItem(akTech, 1, True, akSpeakerRef)
        If playerRef.GetItemCount(akTech) < count
            SetStage(aiTier)
        EndIf
    EndIf
EndFunction
