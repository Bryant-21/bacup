Function SetVictimKeyword(Keyword NewVictimKeyword)
    VictimKeywordOverride = NewVictimKeyword
EndFunction

Function SetVictimFaction(Faction NewVictimFaction)
    VictimFactionOverride = NewVictimFaction
EndFunction

Function SetWeaponKeyword(Keyword NewWeaponKeyword)
    WeaponKeywordOverride = NewWeaponKeyword
EndFunction

Function SetVictimsRequired(Int NewVictimsRequiredAmount)
    VictimsRequiredOverride = NewVictimsRequiredAmount
EndFunction

Function PublishKills()
    B21:QuestVariables counters = (Self as Quest) as B21:QuestVariables
    If counters == None
        Return
    EndIf
    Int required = VictimsRequired
    If VictimsRequiredOverride > 0
        required = VictimsRequiredOverride
    EndIf
    counters.SetVariable(VictimCountTextVar, CountVictims as Float)
    counters.SetVariable(VictimsRequiredTextVar, required as Float)
EndFunction

Function StartTrackingKills()
    If !trackingKills
        CountVictims = 0
        trackingKills = True
        PublishKills()
        RegisterForRemoteEvent(Game.GetPlayer(), "OnKill")
    EndIf
EndFunction

Event OnQuestInit()
    ; A daily runs again the next day on this same script instance and Papyrus script
    ; variables survive the stop, so last run's overrides (Big Game Hunter 11D76B picks
    ; new creature groups each day) and its kill count are cleared before re-arming.
    CountVictims = 0
    incrementLock = False
    trackingKills = False
    VictimsRequiredOverride = 0
    VictimCountObjectiveOverride = -1
    VictimKeywordOverride = None
    VictimRaceOverride = None
    VictimFactionOverride = None
    WeaponKeywordOverride = None
    UnregisterForRemoteEvent(Game.GetPlayer(), "OnKill")
    If TrackKillsImmediately
        StartTrackingKills()
    EndIf
EndEvent

Event Actor.OnKill(Actor akSender, Actor akVictim)
    If !trackingKills || incrementLock || akSender != Game.GetPlayer() || akVictim == None
        Return
    EndIf

    Keyword requiredVictimKeyword = VictimKeywordOverride
    If requiredVictimKeyword == None
        requiredVictimKeyword = VictimKeyword
    EndIf
    Race requiredVictimRace = VictimRaceOverride
    If requiredVictimRace == None
        requiredVictimRace = VictimRace
    EndIf
    Faction requiredVictimFaction = VictimFactionOverride
    If requiredVictimFaction == None
        requiredVictimFaction = VictimFaction
    EndIf
    Keyword requiredWeaponKeyword = WeaponKeywordOverride
    If requiredWeaponKeyword == None
        requiredWeaponKeyword = WeaponKeyword
    EndIf

    If requiredVictimKeyword != None && !akVictim.HasKeyword(requiredVictimKeyword)
        Return
    EndIf
    If requiredVictimRace != None && akVictim.GetRace() != requiredVictimRace
        Return
    EndIf
    If requiredVictimFaction != None && !akVictim.IsInFaction(requiredVictimFaction)
        Return
    EndIf
    If requiredWeaponKeyword != None
        Weapon equippedWeapon = akSender.GetEquippedWeapon()
        If equippedWeapon == None || !equippedWeapon.HasKeyword(requiredWeaponKeyword)
            Return
        EndIf
    EndIf

    incrementLock = True
    CountVictims += 1
    PublishKills()

    If VictimCountData != None
        Int datumIndex = 0
        While datumIndex < VictimCountData.Length
            If VictimCountData[datumIndex].CountOfVictims == CountVictims
                If VictimCountData[datumIndex].ObjectiveToComplete >= 0
                    SetObjectiveCompleted(VictimCountData[datumIndex].ObjectiveToComplete)
                EndIf
                If VictimCountData[datumIndex].ObjectiveToDisplay >= 0
                    SetObjectiveDisplayed(VictimCountData[datumIndex].ObjectiveToDisplay)
                EndIf
                If VictimCountData[datumIndex].StageToSet >= 0
                    SetStage(VictimCountData[datumIndex].StageToSet)
                EndIf
            EndIf
            datumIndex += 1
        EndWhile
    EndIf

    Int requiredVictimCount = VictimsRequired
    If VictimsRequiredOverride > 0
        requiredVictimCount = VictimsRequiredOverride
    EndIf
    If CountVictims >= requiredVictimCount
        If VictimCountObjectiveOverride >= 0
            SetObjectiveCompleted(VictimCountObjectiveOverride)
        ElseIf VictimCountObjective >= 0
            SetObjectiveCompleted(VictimCountObjective)
        EndIf
        If StageToSet >= 0
            SetStage(StageToSet)
        EndIf
        trackingKills = False
        UnregisterForRemoteEvent(Game.GetPlayer(), "OnKill")
    EndIf

    incrementLock = False
EndEvent

Event OnQuestShutdown()
    trackingKills = False
    UnregisterForRemoteEvent(Game.GetPlayer(), "OnKill")
EndEvent
