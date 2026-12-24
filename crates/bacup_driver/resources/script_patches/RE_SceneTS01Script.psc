Event OnQuestInit()
    Parent.OnQuestInit()
    ObjectReference note = Alias_Note.GetReference()
    ObjectReference body = Alias_NoteContainer.GetReference()
    If note != None && body != None && note.GetContainer() == None
        body.AddItem(note, 1, True)
    EndIf
EndEvent

Function NotePickedUp()
    If !IsRunning() || IsStageDone(NotePickedUpStage)
        Return
    EndIf
    Parent.NotePickedUp()
    SendDungeonEvent()
EndFunction

Function SendDungeonEvent()
    Location dungeon = Alias_Dungeon.GetLocation()
    If StoryManagerKeyword != None && dungeon != None && StoryManagerKeyword.SendStoryEventAndWait(dungeon)
        Stop()
    Else
        ; A second copy of the same follow-up quest cannot run concurrently.
        ObjectReference note = Alias_Note.GetReference()
        If note != None
            RegisterForRemoteEvent(note, "OnRead")
        EndIf
    EndIf
EndFunction

Event ObjectReference.OnRead(ObjectReference akSender)
    If IsRunning() && !IsStopping() && akSender == Alias_Note.GetReference() && akSender.GetContainer() == Game.GetPlayer()
        UnregisterForRemoteEvent(akSender, "OnRead")
        SendDungeonEvent()
    EndIf
EndEvent
