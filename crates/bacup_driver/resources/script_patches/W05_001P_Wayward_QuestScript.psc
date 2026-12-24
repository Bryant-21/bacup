Event OnQuestInit()
    Actor playerRef = Game.GetPlayer()
    If playerRef
        RegisterForRemoteEvent(playerRef, "OnLocationChange")
        CheckPlayerLocation(playerRef.GetCurrentLocation())
    EndIf
    ; FO76 set stage 103 ("Speak to Pennington") from Reclamation Day's end stage;
    ; the FO4 handoff only sends the start event, so the first objective never showed.
    ; Skip it when the player arrived via Roper or the Wayward triggers instead.
    Quest reclamationDay = Game.GetFormFromFile(0x000D4D34, "SeventySix.esm") as Quest
    If reclamationDay && (reclamationDay.IsStageDone(100) || reclamationDay.IsCompleted())
        If !IsStageDone(103) && !IsStageDone(105) && !IsStageDone(301) && !IsStageDone(400) && !IsStageDone(500)
            SetStage(103)
        EndIf
    EndIf
    RunDuchessHandoffGuards()
EndEvent

Event Actor.OnLocationChange(Actor akSender, Location akOldLoc, Location akNewLoc)
    If akSender == Game.GetPlayer()
        CheckPlayerLocation(akNewLoc)
        RunDuchessHandoffGuards()
    EndIf
EndEvent

Function CheckPlayerLocation(Location playerLocation)
    If playerLocation == LocForestTheWaywardLocationInterior && !IsStageDone(102)
        SetStage(102)
    EndIf
EndFunction

Event OnStageSet(int auiStageID, int auiItemID)
    If auiStageID == 450 && Batter != None && Batter.GetActorReference() != None && !Batter.GetActorReference().IsDead()
        StartTimer(BatterFailsafeTimerLength, FailsafeID)
    EndIf
    If auiStageID >= 600 && auiStageID <= 625
        RunDuchessHandoffGuards()
    EndIf
EndEvent

Event OnTimer(int aiTimerID)
    If aiTimerID == FailsafeID && Batter != None && Batter.GetActorReference() != None && !Batter.GetActorReference().IsDead()
        SetStage(KillBatterStage)
    ElseIf aiTimerID > 6010 && aiTimerID <= 6014
        CheckDuchessHandoff(aiTimerID - 6010)
    EndIf
EndEvent

; Duchess's offer: scene 0600 (40BD47) ends in its DecisionAction phase, whose start-scene action (4)
; starts 0601 (40BD48) only if BatterDied >= 1 and Mort is free. If it does not start, nothing else
; reaches 680/650 and the quest parks at 625. Called on load (player alias), location change and stages 600-625.
Function RunDuchessHandoffGuards()
    If !IsStageDone(600) || IsStageDone(650)
        Return
    EndIf
    ; Saves past 600 cannot replay the fragment that releases Duchess from the holdup.
    If !IsStageDone(612)
        Scene holdup = Game.GetFormFromFile(0x0040BD15, "SeventySix.esm") as Scene
        Scene confrontation = Game.GetFormFromFile(0x0040BD20, "SeventySix.esm") as Scene
        If holdup && holdup.IsPlaying()
            holdup.Stop()
        EndIf
        If confrontation && confrontation.IsPlaying()
            confrontation.Stop()
        EndIf
    EndIf
    Scene offerScene = Game.GetFormFromFile(0x0040BD47, "SeventySix.esm") as Scene
    If offerScene
        RegisterForRemoteEvent(offerScene, "OnPhaseEnd")
        RegisterForRemoteEvent(offerScene, "OnEnd")
    EndIf
    GuardBatterDied()
EndFunction

; Stand-down package 40BD22 can reach 600 from 530 while Batter is alive.
Function GuardBatterDied()
    If !IsStageDone(599) && (!Batter || !Batter.GetActorReference() || !Batter.GetActorReference().IsDead())
        Return
    EndIf
    Actor playerRef = Game.GetPlayer()
    ActorValue batterDied = Game.GetFormFromFile(0x0040BD25, "SeventySix.esm") as ActorValue
    If playerRef && batterDied && playerRef.GetValue(batterDied) < 1.0
        playerRef.SetValue(batterDied, 1.0)
        Debug.Trace("[B21 Wayward] stage " + GetStage() + " reached with BatterDied < 1; set it to 1", 0)
    EndIf
EndFunction

Event Scene.OnPhaseEnd(Scene akSender, Int auiPhaseIndex)
    OnOfferSceneProgress(akSender, auiPhaseIndex)
EndEvent

Event Scene.OnEnd(Scene akSender)
    OnOfferSceneProgress(akSender)
EndEvent

; On the stand-down path, DecisionAction (phase 4) can finish without its death-gated action running.
Function OnOfferSceneProgress(Scene akSender, Int phaseIndex = -1)
    If akSender != (Game.GetFormFromFile(0x0040BD47, "SeventySix.esm") as Scene)
        Return
    EndIf
    If !akSender.IsActionComplete(4) && !(phaseIndex == 4 && IsStageDone(530))
        Return
    EndIf
    If IsStageDone(600) && !IsStageDone(650)
        GuardBatterDied()
        StartTimer(4.0, 6011)
    EndIf
EndFunction

; Attempts 1-3 retry the start the DecisionAction action makes; attempt 4 sets the two stages 0601
; itself sets (680 on its opening phase, 650 on the negotiation phase), so Duchess's
; "So, you reconsider my offer?" greeting (needs 650) resumes the negotiation.
Function CheckDuchessHandoff(Int attempt)
    Scene negotiation = Game.GetFormFromFile(0x0040BD48, "SeventySix.esm") as Scene
    If IsStageDone(650) || IsStageDone(680) || (negotiation && negotiation.IsPlaying())
        Return
    EndIf
    If attempt < 4
        GuardBatterDied()
        If negotiation
            Debug.Trace("[B21 Wayward] Duchess's negotiation scene did not start; retry " + attempt, 0)
            negotiation.Start()
        EndIf
        StartTimer(4.0, 6011 + attempt)
        Return
    EndIf
    Debug.Trace("[B21 Wayward] Duchess's negotiation scene never started; setting stages 680 and 650", 0)
    SetStage(680)
    SetStage(650)
EndFunction
