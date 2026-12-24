Actor Function MTNM01_GetPlayer()
    If currentPlayer
        Actor playerRef = currentPlayer.GetActorReference()
        If playerRef
            Return playerRef
        EndIf
    EndIf
    Return Game.GetPlayer()
EndFunction

Event OnQuestInit()
    MTNM01_RegisterCannibalEvents()
    If GetCurrentStageID() < 50
        SetStage(50)
    EndIf
EndEvent

Function MTNM01_RegisterCannibalEvents()
    RegisterForRemoteEvent(Game.GetFormFromFile(0x0004B259, "Fallout4.esm") as Perk, "OnEntryRun")
    RegisterForRemoteEvent(Game.GetFormFromFile(0x001D1A62, "Fallout4.esm") as Perk, "OnEntryRun")
    RegisterForRemoteEvent(Game.GetFormFromFile(0x001D1A63, "Fallout4.esm") as Perk, "OnEntryRun")
    RegisterForRemoteEvent(Game.GetPlayer(), "OnPlayerLoadGame")
    If Rose && Rose.GetReference()
        RegisterForRemoteEvent(Rose.GetReference(), "OnActivate")
    EndIf
EndFunction

; The end scene owns the completion stage. Walking away only declines the optional task.
Event ObjectReference.OnActivate(ObjectReference akSender, ObjectReference akActionRef)
    If !IsRunning() || akActionRef != Game.GetPlayer() || !Rose || akSender != Rose.GetReference()
        Return
    EndIf
    If !IsObjectiveDisplayed(900) || IsStageDone(DoneStage)
        Return
    EndIf
    Scene endScene = Game.GetFormFromFile(0x0032DA92, "SeventySix.esm") as Scene
    If endScene && !endScene.IsPlaying()
        endScene.Start()
    EndIf
EndEvent

Event Perk.OnEntryRun(Perk akSender, Int auiEntryID, ObjectReference akTarget, Actor akOwner)
    If auiEntryID != 0 || akOwner != Game.GetPlayer() || !IsRunning() \
        || !IsStageDone(CannibalStage) || IsStageDone(CannibalSuccessStage) \
        || IsStageDone(CannibalWalkAwayStage) || IsStageDone(DoneStage)
        Return
    EndIf
    If akSender != Game.GetFormFromFile(0x0004B259, "Fallout4.esm") \
        && akSender != Game.GetFormFromFile(0x001D1A62, "Fallout4.esm") \
        && akSender != Game.GetFormFromFile(0x001D1A63, "Fallout4.esm")
        Return
    EndIf
    Actor corpse = akTarget as Actor
    If corpse == None || !corpse.IsDead()
        Return
    EndIf
    Race corpseRace = corpse.GetRace()
    If corpseRace != Game.GetFormFromFile(0x0006B4EC, "Fallout4.esm") \
        && corpseRace != Game.GetFormFromFile(0x000A96BF, "Fallout4.esm")
        Return
    EndIf
    If GhoulCorpse != None
        GhoulCorpse.ForceRefTo(corpse)
    EndIf
    SetStage(CannibalSuccessStage)
EndEvent

Event Actor.OnPlayerLoadGame(Actor akSender)
    MTNM01_RegisterCannibalEvents()
    If IsRunning() && GetStage() >= GhoulStage && GetStage() <= CannibalStage && GhoulCorpse
        If GhoulCorpse.GetActorReference() == akSender
            GhoulCorpse.Clear()
        EndIf
        If !GhoulCorpse.GetReference()
            RegisterForRemoteEvent(akSender, "OnKill")
        EndIf
    EndIf
    If IsRunning() && IsStageDone(CannibalStage) && !IsStageDone(CannibalSuccessStage) \
        && !IsStageDone(CannibalWalkAwayStage) && !IsStageDone(DoneStage)
        StartTimer(BaitTimerLength, CannibalWalkAwayStage)
    EndIf
EndEvent

; Alias 55 holds the player. Alias 56 needs the victim from the same event that advances 800.
Event Actor.OnKill(Actor akSender, Actor akVictim)
    If !IsRunning() || akSender != Game.GetPlayer() || !akVictim || !GhoulCorpse || GetStage() < GhoulStage || GetStage() > CannibalStage
        Return
    EndIf
    DefaultQuestOnKillManager tracker = (Self as Quest) as DefaultQuestOnKillManager
    If tracker && tracker.VictimKeyword && akVictim.HasKeyword(tracker.VictimKeyword)
        UnregisterForRemoteEvent(akSender, "OnKill")
        GhoulCorpse.ForceRefTo(akVictim)
        If IsStageDone(CannibalStage)
            StartTimer(BaitTimerLength, CannibalWalkAwayStage)
        EndIf
    EndIf
EndEvent

Event OnStageSet(Int auiStageID, Int auiItemID)
    If auiStageID == KillDeathClawStage
        StartTimer(BaitTimerLength, FledDeathclawStage)
    ElseIf auiStageID == 660 || auiStageID == FledDeathclawStage
        CancelTimer(FledDeathclawStage)
    ElseIf auiStageID == GhoulStage
        RegisterForRemoteEvent(Game.GetPlayer(), "OnKill")
    ElseIf auiStageID == CannibalStage
        MTNM01_RegisterCannibalEvents()
        StartTimer(BaitTimerLength, CannibalWalkAwayStage)
    ElseIf auiStageID == CannibalSuccessStage || auiStageID == CannibalWalkAwayStage || auiStageID == DoneStage
        UnregisterForRemoteEvent(Game.GetPlayer(), "OnKill")
        CancelTimer(CannibalWalkAwayStage)
    EndIf
EndEvent

Event OnTimer(Int aiTimerID)
    If aiTimerID == FledDeathclawStage
        If !IsRunning() || IsStageDone(660) || IsStageDone(FledDeathclawStage)
            Return
        EndIf

        Actor playerRef = MTNM01_GetPlayer()
        Actor deathclawRef
        If Deathclaw
            deathclawRef = Deathclaw.GetActorReference()
        EndIf
        If playerRef && deathclawRef && !deathclawRef.IsDead()
            If playerRef.GetDistance(deathclawRef) > fSpawnDistance
                SetStage(FledDeathclawStage)
            Else
                StartTimer(BaitTimerLength, FledDeathclawStage)
            EndIf
        EndIf
    ElseIf aiTimerID == CannibalWalkAwayStage
        If !IsRunning() || IsStageDone(CannibalSuccessStage) || IsStageDone(CannibalWalkAwayStage) || IsStageDone(DoneStage)
            Return
        EndIf

        Actor playerRef = MTNM01_GetPlayer()
        Actor ghoulRef
        If GhoulCorpse
            ghoulRef = GhoulCorpse.GetActorReference()
        EndIf
        If playerRef && ghoulRef
            If playerRef.GetDistance(ghoulRef) > fSpawnDistance
                SetStage(CannibalWalkAwayStage)
            Else
                StartTimer(BaitTimerLength, CannibalWalkAwayStage)
            EndIf
        EndIf
    EndIf
EndEvent

Event OnQuestShutdown()
    UnregisterForAllRemoteEvents()
    CancelTimer(FledDeathclawStage)
    CancelTimer(CannibalWalkAwayStage)
EndEvent
