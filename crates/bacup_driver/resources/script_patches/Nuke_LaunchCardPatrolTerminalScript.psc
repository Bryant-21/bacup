Form Function GetLocalTargetItem(Int aiTargetType, Int aiSiloGroupID)
    If aiTargetType == 1
        Return Game.GetFormFromFile(0x00121CBE, "SeventySix.esm")
    EndIf
    Int firstFormID = 0x003DA648
    If aiSiloGroupID == 1
        firstFormID = 0x004DE233
    ElseIf aiSiloGroupID == 2
        firstFormID = 0x004DE23B
    EndIf
    Nuke_MasterScript codeMaster = Game.GetFormFromFile(0x003CD064, "SeventySix.esm") as Nuke_MasterScript
    If codeMaster != None
        codeMaster.UpdateLocalCodeCycle()
    EndIf
    Actor player = Game.GetPlayer()
    Int startIndex = Utility.RandomInt(0, 7)
    Int i = 0
    While i < 8
        Form page = Game.GetFormFromFile(firstFormID + ((startIndex + i) % 8), "SeventySix.esm")
        If page != None && player.GetItemCount(page) == 0
            Return page
        EndIf
        i += 1
    EndWhile
    Return None
EndFunction

ObjectReference Function CreateLocalTarget(ObjectReference akTerminalRef, Form akItem)
    If akTerminalRef == None || akItem == None
        Return None
    EndIf
    ; Track the launch-card vertibot patrol when it runs; the crate at the terminal is only the
    ; fallback for a master or save where the patrol cannot start.
    Nuke_LaunchCardPatrolScript patrol = Nuke_LaunchCardPatrol as Nuke_LaunchCardPatrolScript
    If patrol != None && patrol.RequestLocalPatrol()
        ObjectReference holder = patrol.CurrentLaunchCardHolder()
        If holder != None
            Return holder
        EndIf
    EndIf
    Form containerBase = Game.GetFormFromFile(0x003E25D9, "SeventySix.esm")
    ObjectReference targetRef
    If containerBase != None
        targetRef = akTerminalRef.PlaceAtMe(containerBase, 1, False, False, True)
    EndIf
    If targetRef != None
        ; Nuke_LaunchCardContainer's leveled list already holds the card.
        If targetRef.GetItemCount(akItem) == 0
            targetRef.AddItem(akItem, 1, True)
        EndIf
        targetRef.Lock(False, False)
    EndIf
    Return targetRef
EndFunction

ObjectReference Function ResolveLocalCodeTarget(Int aiSiloGroupID, Form akCodePage, ObjectReference akTerminalRef)
    Nuke_MasterScript master = Game.GetFormFromFile(0x003CD064, "SeventySix.esm") as Nuke_MasterScript
    If master == None || !master.EnsureLocalOfficers()
        Debug.Notification("The code officer search is unavailable. Try the tracking terminal again shortly.")
        Return None
    EndIf
    Quest nukeCodesQuest = Game.GetFormFromFile(0x003DA647, "SeventySix.esm") as Quest
    Nuke_CodesScript nukeCodes = nukeCodesQuest as Nuke_CodesScript
    ObjectReference targetRef
    If nukeCodes != None && nukeCodesQuest.IsRunning()
        targetRef = nukeCodes.PrepareLocalCodeTarget(aiSiloGroupID, akCodePage)
    EndIf
    If targetRef == None
        Debug.Notification("No living code officer is available. Try the tracking terminal again after the patrols recover.")
    EndIf
    Return targetRef
EndFunction

Bool Function StartLocalCodeHunt(Int aiTargetType, Int aiSiloGroupID, ObjectReference akTarget)
    If aiTargetType < 0 || aiTargetType > 1 || akTarget == None
        Return False
    EndIf
    Quest codeHuntQuest = Game.GetFormFromFile(0x002D0F6A, "SeventySix.esm") as Quest
    If codeHuntQuest == None || codeHuntQuest.IsRunning()
        Return False
    EndIf
    ; A failed search does not count as completed, and its old stages would keep the next one from ending.
    If codeHuntQuest.IsCompleted() || codeHuntQuest.IsStageDone(1000)
        codeHuntQuest.Reset()
    EndIf
    If codeHuntQuest.IsRunning() || codeHuntQuest.IsCompleted()
        Return False
    EndIf
    ReferenceAlias targetAlias = codeHuntQuest.GetAlias(0) as ReferenceAlias
    ReferenceAlias target02Alias = codeHuntQuest.GetAlias(7) as ReferenceAlias
    ReferenceAlias playerAlias = codeHuntQuest.GetAlias(1) as ReferenceAlias
    LocationAlias targetLocationAlias = codeHuntQuest.GetAlias(2) as LocationAlias
    If targetAlias != None
        targetAlias.ForceRefTo(akTarget)
    EndIf
    If target02Alias != None
        target02Alias.ForceRefTo(akTarget)
    EndIf
    If playerAlias != None
        playerAlias.ForceRefTo(Game.GetPlayer())
    EndIf
    If targetLocationAlias != None
        Location targetLocation = akTarget.GetCurrentLocation()
        If targetLocation == None
            targetLocation = Game.GetFormFromFile(0x0001558C, "SeventySix.esm") as Location
        EndIf
        targetLocationAlias.ForceLocationTo(targetLocation)
    EndIf
    Bool accepted = EN07_CodeHuntQuestStartKeyword.SendStoryEventAndWait(akTarget.GetCurrentLocation(), akTarget, akTarget, aiTargetType, aiSiloGroupID)
    ; An accepted quest reports itself as running only a moment later, and the terminal is still open.
    Int tries = 0
    While accepted && !codeHuntQuest.IsRunning() && tries < 100
        Utility.WaitMenuMode(0.1)
        tries += 1
    EndWhile
    If !codeHuntQuest.IsRunning()
        Return False
    EndIf
    EN07_CodeHuntQuestScript controller = codeHuntQuest as EN07_CodeHuntQuestScript
    If controller != None
        controller.BeginLocalHunt(aiTargetType, aiSiloGroupID, akTarget, akTarget)
    EndIf
    Return True
EndFunction

Function AddSiloMarkers()
    Int i = 0
    While i < MarkersToAdd.Length
        If MarkersToAdd[i] != None
            MarkersToAdd[i].AddToMap()
        EndIf
        i += 1
    EndWhile
    Game.GetPlayer().SetValue(EN07_CodeHuntReceivedSiloLocations, 1.0)
EndFunction

Event OnMenuItemRun(Int auiMenuItemID, ObjectReference akTerminalRef)
    AddSiloMarkers()
    Int targetType = -1
    Int siloGroupID = -1
    If auiMenuItemID == 1
        targetType = 1
    ElseIf auiMenuItemID >= 2 && auiMenuItemID <= 4
        targetType = 0
        siloGroupID = auiMenuItemID - 2
    ElseIf auiMenuItemID == iMenuItemTargetInactive
        ; Shown instead of item 1 while no convoy is in the air: send one for the next search.
        Nuke_LaunchCardPatrolScript patrol = Nuke_LaunchCardPatrol as Nuke_LaunchCardPatrolScript
        If patrol != None && patrol.RequestLocalPatrol()
            Debug.Notification("A keycard escort has entered the area. Search again.")
        EndIf
        Return
    Else
        Return
    EndIf

    Quest activeHunt = Game.GetFormFromFile(0x002D0F6A, "SeventySix.esm") as Quest
    If activeHunt != None && activeHunt.IsRunning()
        Debug.Notification("Finish the current tracking mission before requesting another target.")
        Return
    EndIf
    Form targetItem = GetLocalTargetItem(targetType, siloGroupID)
    If targetItem == None
        Debug.MessageBox("You already have all eight code pieces for this silo. Use the command-wing cipher printer to decipher the launch code.")
        Return
    EndIf
    ObjectReference targetRef
    If targetType == 0
        targetRef = ResolveLocalCodeTarget(siloGroupID, targetItem, akTerminalRef)
    Else
        targetRef = CreateLocalTarget(akTerminalRef, targetItem)
    EndIf
    StartLocalCodeHunt(targetType, siloGroupID, targetRef)
EndEvent
