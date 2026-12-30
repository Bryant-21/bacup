Event OnQuestInit()
    RegisterForRemoteEvent(Game.GetPlayer(), "OnLocationChange")
    If !HandleLocation(Game.GetPlayer().GetCurrentLocation())
        StartTimer(0.5, 7301)
    EndIf
EndEvent

Event Actor.OnLocationChange(Actor akSender, Location akOldLoc, Location akNewLoc)
    If akSender == Game.GetPlayer()
        If !HandleLocation(akNewLoc)
            StartTimer(0.5, 7301)
        EndIf
    EndIf
EndEvent

Event OnTimer(Int aiTimerID)
    If aiTimerID == 7301
        If !HandleLocation(Game.GetPlayer().GetCurrentLocation())
            StartTimer(2.0, 7301)
        EndIf
    EndIf
EndEvent

Bool Function StartSiloQuests(Location akLocation)
    If !StartPreparedSilo(akLocation)
        Return False
    EndIf
    Quest managerQuest = Game.GetFormFromFile(0x003D72E6, "SeventySix.esm") as Quest
    Quest personalQuest = Game.GetFormFromFile(0x003E03AA, "SeventySix.esm") as Quest
    If managerQuest == None || personalQuest == None
        Return False
    EndIf
    Return (personalQuest as MSiloPersonalQuestScript).IsSiloSpent() || ((managerQuest.IsRunning() || managerQuest.IsCompleted()) && (personalQuest.IsRunning() || personalQuest.IsCompleted()))
EndFunction

; The location change and the scanner beside the door both ask within the same second.
Bool Function StartPreparedSilo(Location akLocation, ObjectReference akEntryRef = None)
    If B21SiloBusy
        Return False
    EndIf
    B21SiloBusy = True
    Bool started = StartSiloRun(akLocation, akEntryRef)
    B21SiloBusy = False
    Return started
EndFunction

Location Function FindSilo(Location akLocation)
    Int i = 0
    While akLocation != None && i < MSiloLocations.Length
        If MSiloLocations[i] == akLocation || MSiloLocations[i].IsChild(akLocation)
            Return MSiloLocations[i]
        EndIf
        i += 1
    EndWhile
    Return None
EndFunction

; Both quests hold one silo's objects, so another silo, or the same one after its rebuild, needs a new run.
Bool Function NeedsNewRun(Quest akManager, MSiloPersonalQuestScript akPersonal, Location akSilo)
    If !akManager.IsRunning()
        Return akPersonal.IsSiloSpent()
    EndIf
    If (akManager.GetAlias(2) as LocationAlias).GetLocation() != akSilo
        Return True
    EndIf
    EN07_NukeMasterScript master = (akManager as MSiloQuestScript_Main).EN07_MQ_Nuke_Master as EN07_NukeMasterScript
    Return akPersonal.IsSiloSpent() && (master == None || !master.IsSiloCoolingDown(akSilo))
EndFunction

Function EndSiloRun(Quest akManager, Quest akPersonal)
    (akManager as MSiloQuestScript_Main).RestoreSilo()
    StopAndReset(akPersonal)
    StopAndReset(akManager)
EndFunction

Function StopAndReset(Quest akQuest)
    akQuest.Stop()
    Int polls = 0
    While !akQuest.IsStopped() && polls < 40
        Utility.Wait(0.25)
        polls += 1
    EndWhile
    akQuest.Reset()
EndFunction

; Called when the rebuild ends. With the player still inside, the next visit does this instead.
Function RebuildSilo(Location akSilo, Cell akSiloCell)
    If B21SiloBusy || akSiloCell == None || akSiloCell.IsAttached()
        Return
    EndIf
    B21SiloBusy = True
    Quest managerQuest = Game.GetFormFromFile(0x003D72E6, "SeventySix.esm") as Quest
    Quest personalQuest = Game.GetFormFromFile(0x003E03AA, "SeventySix.esm") as Quest
    If managerQuest.IsRunning() && (managerQuest.GetAlias(2) as LocationAlias).GetLocation() == akSilo
        If personalQuest.IsRunning()
            ; Launched from the C.A.M.P. while the player was still clearing this silo.
            B21SiloBusy = False
            Return
        EndIf
        EndSiloRun(managerQuest, personalQuest)
    EndIf
    akSiloCell.Reset()
    B21SiloBusy = False
EndFunction

Bool Function StartSiloRun(Location akLocation, ObjectReference akEntryRef)
    Quest managerQuest = Game.GetFormFromFile(0x003D72E6, "SeventySix.esm") as Quest
    Quest personalQuest = Game.GetFormFromFile(0x003E03AA, "SeventySix.esm") as Quest
    MSiloPersonalQuestScript personal = personalQuest as MSiloPersonalQuestScript
    Actor player = Game.GetPlayer()
    Keyword personalQuestKeyword = Game.GetFormFromFile(0x003E03AB, "SeventySix.esm") as Keyword
    If managerQuest == None || personalQuest == None || personal == None || player == None || akLocation == None || MSiloQuestKeyword == None || personalQuestKeyword == None
        Return False
    EndIf

    Location silo = FindSilo(akLocation)
    If silo == None
        Return False
    EndIf
    If NeedsNewRun(managerQuest, personal, silo)
        EndSiloRun(managerQuest, personalQuest)
    EndIf
    If personal.IsSiloSpent()
        Return True
    EndIf

    ObjectReference eventRef = akEntryRef
    If eventRef == None
        eventRef = player
    EndIf
    If !managerQuest.IsRunning() && !managerQuest.IsCompleted()
        MSiloQuestKeyword.SendStoryEventAndWait(akLocation, player, eventRef, 0, 0)
    EndIf
    If !managerQuest.IsRunning() && !managerQuest.IsCompleted()
        Return False
    EndIf
    (managerQuest as MSiloQuestScript_Main).RegisterSiloEvents()

    If !personal.PrepareSiloAliases(akLocation)
        Return False
    EndIf
    Location eventLocation = akLocation
    LocationAlias managerLocationAlias = managerQuest.GetAlias(2) as LocationAlias
    If managerLocationAlias != None && managerLocationAlias.GetLocation() != None
        eventLocation = managerLocationAlias.GetLocation()
    EndIf
    If !personalQuest.IsRunning() && !personalQuest.IsCompleted()
        personalQuestKeyword.SendStoryEventAndWait(eventLocation, player, eventRef, 0, 0)
    EndIf
    Return (managerQuest.IsRunning() || managerQuest.IsCompleted()) && (personalQuest.IsRunning() || personalQuest.IsCompleted())
EndFunction

Bool Function HandleLocation(Location akLocation)
    If akLocation == None
        Return False
    EndIf

    Int i = 0
    While i < MSiloLocations.Length
        Location siloLocation = MSiloLocations[i]
        If siloLocation == akLocation || siloLocation.IsChild(akLocation)
            If !StartSiloQuests(siloLocation)
                Return False
            EndIf
            Quest personalQuest = Game.GetFormFromFile(0x003E03AA, "SeventySix.esm") as Quest
            If personalQuest.IsRunning()
                (personalQuest as MSiloPersonalQuestScript).BeginSilo(siloLocation)
            EndIf
            Return True
        EndIf
        i += 1
    EndWhile
    Return True
EndFunction
