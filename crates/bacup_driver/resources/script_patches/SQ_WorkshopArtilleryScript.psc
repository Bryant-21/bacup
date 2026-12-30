Event OnQuestInit()
    Actor caller = Alias_Player.GetActorReference()
    Int guns = WorkingGuns()
    If guns == 0
        TellWhyNoGunFires()
        Stop()
    ElseIf caller.GetValue(SQ_WorkshopArtilleryTimeNextAvailable) > Utility.GetCurrentGameTime()
        ArtilleryReloadingMessage.Show()
        Stop()
    Else
        bValidTarget = True
        ArtilleryStrikeCount = Math.Min(guns * Utility.RandomFloat(MinStrikesPerArtillery, MaxStrikesPerArtillery), MaxArtilleryStrikeCount) as Int
        StartTimerGameTime(StartHours, StartTimerID)
    EndIf
EndEvent

Event OnTimerGameTime(Int aiTimerID)
    If aiTimerID == StartTimerID
        ; The grenade has come to rest by now.
        ArtilleryCenterMarker.GetReference().MoveTo(Smoke.GetReference(), 0.0, 0.0, 0.0, False)
        SetStage(20)
        SetObjectiveDisplayed(10)
        ArtilleryFiringMessage.Show()
        SetStage(30)
        FireNextShot()
    ElseIf aiTimerID == ArtilleryStrikeTimerID || aiTimerID == ArtilleryWaitForFinishedTimerID
        FireNextShot()
    EndIf
EndEvent

Event ArtilleryReferenceScript.FinishedFiring(ArtilleryReferenceScript akSender, Var[] akArgs)
    If akSender == firingArtillery
        ForgetGun()
        StartTimerGameTime(Utility.RandomFloat(ArtilleryStrikeTimerMin, ArtilleryStrikeTimerMax), ArtilleryStrikeTimerID)
    EndIf
EndEvent

Event OnQuestShutdown()
    ForgetGun()
EndEvent

; FO4's FinishedFiring never comes from a gun that was scrapped while it fired, hence the second timer.
Function FireNextShot()
    ForgetGun()
    If ArtilleryStrikeCount <= 0
        FinishStrikes()
        Return
    EndIf
    ArtilleryStrikeCount -= 1
    ObjectReference target = ArtilleryMarker.GetReference()
    target.MoveTo(ArtilleryCenterMarker.GetReference(), Utility.RandomFloat(-ArtillerySpreadRadius, ArtillerySpreadRadius), Utility.RandomFloat(-ArtillerySpreadRadius, ArtillerySpreadRadius))
    StartTimerGameTime(firingArtilleryFailsafeHours, ArtilleryWaitForFinishedTimerID)
    firingArtillery = NextWorkingGun()
    If firingArtillery != None
        target.SetAngle(0.0, 0.0, target.GetAngleZ() + target.GetHeadingAngle(firingArtillery))
        RegisterForCustomEvent(firingArtillery, "FinishedFiring")
        firingArtillery.FireAtTarget(target)
    EndIf
EndFunction

Function ForgetGun()
    CancelTimerGameTime(ArtilleryWaitForFinishedTimerID)
    If firingArtillery != None
        UnregisterForCustomEvent(firingArtillery, "FinishedFiring")
        firingArtillery = None
    EndIf
EndFunction

Function FinishStrikes()
    Alias_Player.GetActorReference().SetValue(SQ_WorkshopArtilleryTimeNextAvailable, Utility.GetCurrentGameTime() + ArtilleryResetTimeHours / 24.0)
    SetObjectiveCompleted(10)
    ArtilleryFiringDoneMessage.Show()
    SetStage(500)
    Stop()
EndFunction

Function TellWhyNoGunFires()
    If ArtilleryLocationTooClose.GetLocation() != None
        bTooClose = True
        ArtilleryTooCloseMessage.Show()
    ElseIf ArtilleryLocationTooFar.GetLocation() != None
        bTooFar = True
        ArtilleryTooFarMessage.Show()
    Else
        ArtilleryNoneAvailableMessage.Show()
    EndIf
EndFunction

Int Function WorkingGuns()
    RefCollectionAlias guns = ArtilleryLocations[0].artillery
    Int working = 0
    Int i = guns.GetCount()
    While i > 0
        i -= 1
        If guns.GetAt(i).CanProduceForWorkshop()
            working += 1
        EndIf
    EndWhile
    Return working
EndFunction

ArtilleryReferenceScript Function NextWorkingGun()
    RefCollectionAlias guns = ArtilleryLocations[0].artillery
    Int count = guns.GetCount()
    Int tried = 0
    While tried < count
        ObjectReference gun = guns.GetAt((ArtilleryStrikeCount + tried) % count)
        If gun != None && gun.CanProduceForWorkshop()
            Return gun as ArtilleryReferenceScript
        EndIf
        tried += 1
    EndWhile
    Return None
EndFunction
