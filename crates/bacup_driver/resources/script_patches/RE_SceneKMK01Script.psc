Event OnQuestInit()
    Parent.OnQuestInit()
    ; Both the note and the named item start at a holding marker.
    ObjectReference note = Alias_Note.GetReference()
    ObjectReference sourceRef = Alias_NoteContainer.GetReference()
    If note != None && sourceRef != None && note.GetContainer() == None
        sourceRef.AddItem(note, 1, True)
    EndIf
EndEvent

Function NotePickedUp()
    Parent.NotePickedUp()
    ObjectReference marker = Alias_DungeonMapMarker.GetReference()
    If marker != None
        marker.AddToMap()
    EndIf
    ObjectReference itemRef = Alias_Item.GetReference()
    ObjectReference stash = Alias_Container.GetReference()
    If itemRef == None || stash == None || itemRef.GetContainer() != None
        Return
    EndIf
    RegisterForRemoteEvent(Alias_Item, "OnContainerChanged")
    stash.AddItem(itemRef, 1, True)
    Location dungeon = Alias_Dungeon.GetLocation()
    If StoryManagerKeyword != None && dungeon != None && itemRef.GetContainer() == stash
        StoryManagerKeyword.SendStoryEvent(dungeon, itemRef)
    EndIf
EndFunction

Event ReferenceAlias.OnContainerChanged(ReferenceAlias akSender, ObjectReference akNewContainer, ObjectReference akOldContainer)
    If akSender == Alias_Item && akNewContainer == Game.GetPlayer()
        UnregisterForRemoteEvent(akSender, "OnContainerChanged")
        Stop()
    EndIf
EndEvent
