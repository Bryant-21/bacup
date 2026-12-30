Event OnLoad()
    EnsureSiloQuests(Game.GetPlayer().GetCurrentLocation())
EndEvent

; The way out: nothing else opens the load door this scanner is linked to.
Event OnActivate(ObjectReference akActionRef)
    ObjectReference exitDoor = GetLinkedRef()
    If akActionRef == Game.GetPlayer() && exitDoor != None
        exitDoor.Lock(False, False)
        exitDoor.Activate(akActionRef)
    EndIf
EndEvent

Bool Function EnsureSiloQuests(Location akLocation)
    Quest startupQuest = Game.GetFormFromFile(0x0050FDEE, "SeventySix.esm") as Quest
    MSiloStartupQuestScript startup = startupQuest as MSiloStartupQuestScript
    Quest managerQuest = Game.GetFormFromFile(0x003D72E6, "SeventySix.esm") as Quest
    Quest personalQuest = Game.GetFormFromFile(0x003E03AA, "SeventySix.esm") as Quest
    If startup == None || managerQuest == None || personalQuest == None || akLocation == None
        Return False
    EndIf
    startup.StartPreparedSilo(akLocation, Self)
    Return (managerQuest.IsRunning() || managerQuest.IsCompleted()) && (personalQuest.IsRunning() || personalQuest.IsCompleted())
EndFunction
