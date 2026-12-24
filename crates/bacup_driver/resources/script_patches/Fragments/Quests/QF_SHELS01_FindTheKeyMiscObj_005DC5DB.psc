Function Fragment_Stage_0100_Item_00()
    If IsStageDone(300) || IsStageDone(9000)
        Return
    EndIf
    ; The safe trigger checks whether the key-first quest finished, but can also fire during it.
    Quest keyFirst = Game.GetFormFromFile(0x005C785E, "SeventySix.esm") as Quest
    If keyFirst && keyFirst.IsRunning()
        Stop()
        Return
    EndIf
    Actor playerRef = thePlayer.GetActorReference()
    If playerRef && playerRef.GetItemCount(SafeKey) > 0
        If !IsStageDone(200)
            SetStage(200)
        EndIf
    ElseIf !IsStageDone(200)
        If playerRef
            playerRef.SetValue(SafeSeenAV, 1.0)
        EndIf
        SetObjectiveDisplayed(10)
    EndIf
EndFunction

Function Fragment_Stage_0200_Item_00()
    If IsObjectiveDisplayed(10)
        SetObjectiveCompleted(10)
    EndIf
    If !IsStopping() && !IsStopped() && !IsStageDone(300) && !IsStageDone(9000)
        SetObjectiveDisplayed(20)
    EndIf
EndFunction

Function Fragment_Stage_0300_Item_00()
    Actor playerRef = thePlayer.GetActorReference()
    If playerRef
        playerRef.SetValue(playerKnowsPasswordAV, 1.0)
    EndIf
    If IsObjectiveDisplayed(10)
        SetObjectiveCompleted(10)
    EndIf
    If IsObjectiveDisplayed(20)
        SetObjectiveCompleted(20)
    EndIf
    If !IsStageDone(9000)
        SetObjectiveDisplayed(30)
    EndIf
EndFunction

Function Fragment_Stage_9000_Item_00()
    SetObjectiveCompleted(30)
    Stop()
EndFunction
