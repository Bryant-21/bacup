Event OnQuestInit()
    If !WatchChloe()
        StartTimer(5.0, 21)
    EndIf
EndEvent

Event OnStageSet(Int auiStageID, Int auiItemID)
    If auiStageID == 100 || auiStageID == 600
        If !WatchChloe()
            StartTimer(5.0, 21)
        EndIf
    EndIf
    If auiStageID == 600 && !IsStageDone(450)
        StartTimer(3.0, 22)
    EndIf
EndEvent

Event OnTimer(Int aiTimerID)
    If aiTimerID == 21 && IsRunning() && !IsStageDone(1000) && !WatchChloe()
        StartTimer(5.0, 21)
    ElseIf aiTimerID == 22 && IsRunning() && IsStageDone(600) && !IsStageDone(610) && !IsStageDone(1000)
        RefreshDelivery()
        StartTimer(3.0, 22)
    ElseIf aiTimerID == 23 && IsRunning() && !IsStageDone(610)
        SetStage(610)
        Scene closingScene = Game.GetFormFromFile(0x001416F0, "SeventySix.esm") as Scene
        If closingScene != None
            closingScene.Start()
        EndIf
    ElseIf aiTimerID == 24 && IsRunning() && !IsStageDone(1000)
        SetStage(1000)
    EndIf
EndEvent

Event OnQuestShutdown()
    CancelTimer(21)
    CancelTimer(22)
    CancelTimer(23)
    CancelTimer(24)
    ReferenceAlias chloeAlias = GetAlias(0) as ReferenceAlias
    If chloeAlias != None && chloeAlias.GetReference() != None
        UnregisterForRemoteEvent(chloeAlias.GetReference(), "OnActivate")
    EndIf
EndEvent

Bool Function WatchChloe()
    ReferenceAlias chloeAlias = GetAlias(0) as ReferenceAlias
    If chloeAlias == None || chloeAlias.GetReference() == None
        Return False
    EndIf
    ObjectReference chloeRef = chloeAlias.GetReference()
    UnregisterForRemoteEvent(chloeRef, "OnActivate")
    RegisterForRemoteEvent(chloeRef, "OnActivate")
    Return True
EndFunction

Bool Function CheckDeliveryItem(DefaultAliasInventoryManagement akInventory)
    If akInventory == None
        Return False
    EndIf
    Bool held = akInventory.GetManagedCount() >= akInventory.RequiredAmount
    If IsObjectiveCompleted(akInventory.Objective) != held
        SetObjectiveCompleted(akInventory.Objective, held)
    EndIf
    Return held
EndFunction

; The three meat rows hide 600 when a sample is lost, but none can restore it on its own.
Bool Function RefreshDelivery()
    If IsStageDone(450)
        Return True
    EndIf
    Bool ready = False
    If IsStageDone(250)
        ; Several scripts on this alias inherit the base inventory type. Its unlettered row is Gulper Innards.
        Form gulper = Game.GetFormFromFile(0x001115E9, "SeventySix.esm")
        ready = gulper != None && Game.GetPlayer().GetItemCount(gulper) >= 1
        If IsObjectiveCompleted(200) != ready
            SetObjectiveCompleted(200, ready)
        EndIf
        If !CheckDeliveryItem(SFS02Player as DefaultAliasInventoryManagementA)
            ready = False
        EndIf
        If !CheckDeliveryItem(SFS02Player as DefaultAliasInventoryManagementB)
            ready = False
        EndIf
    ElseIf IsStageDone(350)
        If CheckDeliveryItem(SFS02Player as DefaultAliasInventoryManagementC)
            ready = True
        EndIf
    ElseIf IsStageDone(550)
        If CheckDeliveryItem(SFS02Player as SFS02_Player_PlayerAliasScript)
            ready = True
        EndIf
    EndIf
    If IsObjectiveDisplayed(600) != ready
        SetObjectiveDisplayed(600, ready)
    EndIf
    Return ready
EndFunction

Event ObjectReference.OnActivate(ObjectReference akSender, ObjectReference akActionRef)
    If !IsRunning() || IsStageDone(1000) || akActionRef != Game.GetPlayer() || SFS02Player == None || akActionRef != SFS02Player.GetActorReference()
        Return
    EndIf
    ReferenceAlias chloeAlias = GetAlias(0) as ReferenceAlias
    If chloeAlias == None || akSender != chloeAlias.GetReference() || !IsPlayerWithChloe()
        Return
    EndIf
    If IsStageDone(600)
        ; Her greeting starts the closing scene, which sets 610 and 1000. A quest that stops before the greeting
        ; ends is left with that scene started, and it plays when the quest runs again.
        If !IsStageDone(610) && RefreshDelivery()
            StartTimer(10.0, 23)
            StartTimer(45.0, 24)
        EndIf
    ElseIf IsStageDone(100) && !IsStageDone(150)
        SetStage(150)
    EndIf
EndEvent

Bool Function IsPlayerWithChloe()
    ReferenceAlias chloeAlias = GetAlias(0) as ReferenceAlias
    ObjectReference chloeRef = None
    If chloeAlias != None
        chloeRef = chloeAlias.GetReference()
    EndIf

    Actor playerRef = None
    If SFS02Player != None
        playerRef = SFS02Player.GetActorReference()
    EndIf
    If chloeRef == None || playerRef == None
        Return False
    EndIf
    Return playerRef.GetDistance(chloeRef) <= 400.0
EndFunction
