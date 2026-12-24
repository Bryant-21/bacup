; Nothing sets the container fill stages (2001/3001/4001), the post-listen checkpoints
; (1900/2900/3900/4900, otherwise reached only through checkpoint restore at init) or the
; completion stage 9000, whose check-in objective has no target in this conversion.
; A fresh volunteer's checkpoint row (value 0) sets no stage, so nothing else reaches CP 500
; and its "register" objective; a saved checkpoint at or past 500 is restored by the checkpoint script.
Function Fragment_Stage_0001_Item_00()
    If Alias_Player
        Alias_Player.ForceRefIfEmpty(Game.GetPlayer())
    EndIf
    DefaultCheckpointingScript checkpoints = (Self as Quest) as DefaultCheckpointingScript
    Actor playerRef = Game.GetPlayer()
    If checkpoints != None && checkpoints.CheckpointAV != None && playerRef.GetValue(checkpoints.CheckpointAV) >= 500
        Return
    EndIf
    If !IsStageDone(500)
        SetStage(500)
    EndIf
EndFunction

Function Fragment_Stage_0500_Item_00()
    SetObjectiveDisplayed(500)
EndFunction

Function Fragment_Stage_1000_Item_00()
    SetObjectiveCompleted(500)
    SetObjectiveDisplayed(1000)
EndFunction

Function Fragment_Stage_1001_Item_00()
    Actor playerRef = Alias_Player.GetActorReference()
    If playerRef && pRSVP04_Holotape_Patrol_Part1 && playerRef.GetItemCount(pRSVP04_Holotape_Patrol_Part1) == 0
        playerRef.AddItem(pRSVP04_Holotape_Patrol_Part1, 1, False)
    EndIf
EndFunction

Function Fragment_Stage_1800_Item_00()
    SetObjectiveCompleted(1000)
    If !IsStageDone(1900)
        SetStage(1900)
    EndIf
EndFunction

Function Fragment_Stage_1900_Item_00()
    SetObjectiveDisplayed(1900)
EndFunction

Function Fragment_Stage_1901_Item_00()
    Actor playerRef = Alias_Player.GetActorReference()
    If playerRef && pRSVP04_Holotape_Patrol_Part2 && playerRef.GetItemCount(pRSVP04_Holotape_Patrol_Part2) == 0
        playerRef.AddItem(pRSVP04_Holotape_Patrol_Part2, 1, False)
    EndIf
EndFunction

Function Fragment_Stage_2000_Item_00()
    SetObjectiveCompleted(1900)
    SetObjectiveDisplayed(2000)
    If !IsStageDone(2001)
        SetStage(2001)
    EndIf
EndFunction

Function Fragment_Stage_2001_Item_00()
    ObjectReference containerRef = Alias_Container_02.GetReference()
    If containerRef && pRSVP04_Holotape_Patrol_Part2 && containerRef.GetItemCount(pRSVP04_Holotape_Patrol_Part2) == 0
        containerRef.AddItem(pRSVP04_Holotape_Patrol_Part2, 1, True)
    EndIf
EndFunction

Function Fragment_Stage_2200_Item_00()
    SetObjectiveCompleted(2000)
    SetObjectiveDisplayed(2900)
EndFunction

Function Fragment_Stage_2800_Item_00()
    SetObjectiveCompleted(2900)
    If !IsStageDone(2900)
        SetStage(2900)
    EndIf
EndFunction

Function Fragment_Stage_2900_Item_00()
    SetObjectiveDisplayed(3000)
EndFunction

Function Fragment_Stage_2901_Item_00()
    Actor playerRef = Alias_Player.GetActorReference()
    If playerRef && pRSVP04_Holotape_Patrol_Part3 && playerRef.GetItemCount(pRSVP04_Holotape_Patrol_Part3) == 0
        playerRef.AddItem(pRSVP04_Holotape_Patrol_Part3, 1, False)
    EndIf
EndFunction

Function Fragment_Stage_3000_Item_00()
    SetObjectiveCompleted(3000)
    ; A key looted early satisfies the inventory alias at 2900, before this trigger.
    If !IsStageDone(3100)
        SetObjectiveDisplayed(3100)
    ElseIf !IsStageDone(3200)
        SetObjectiveDisplayed(3200)
    EndIf
    If !IsStageDone(3001)
        SetStage(3001)
    EndIf
EndFunction

Function Fragment_Stage_3001_Item_00()
    ObjectReference containerRef = Alias_Container_03.GetReference()
    If containerRef && pRSVP04_Holotape_Patrol_Part3 && containerRef.GetItemCount(pRSVP04_Holotape_Patrol_Part3) == 0
        containerRef.AddItem(pRSVP04_Holotape_Patrol_Part3, 1, True)
    EndIf
EndFunction

Function Fragment_Stage_3100_Item_00()
    SetObjectiveCompleted(3100)
    If IsStageDone(3000) && !IsStageDone(3200)
        SetObjectiveDisplayed(3200)
    EndIf
EndFunction

Function Fragment_Stage_3200_Item_00()
    SetObjectiveCompleted(3200)
    SetObjectiveDisplayed(3500)
EndFunction

Function Fragment_Stage_3800_Item_00()
    SetObjectiveCompleted(3500)
    If !IsStageDone(3900)
        SetStage(3900)
    EndIf
EndFunction

Function Fragment_Stage_3900_Item_00()
    SetObjectiveDisplayed(4000)
EndFunction

Function Fragment_Stage_3901_Item_00()
    Actor playerRef = Alias_Player.GetActorReference()
    If playerRef && pRSVP04_Holotape_Patrol_Part4 && playerRef.GetItemCount(pRSVP04_Holotape_Patrol_Part4) == 0
        playerRef.AddItem(pRSVP04_Holotape_Patrol_Part4, 1, False)
    EndIf
EndFunction

Function Fragment_Stage_4000_Item_00()
    SetObjectiveCompleted(4000)
    SetObjectiveDisplayed(4100)
    If !IsStageDone(4001)
        SetStage(4001)
    EndIf
EndFunction

Function Fragment_Stage_4001_Item_00()
    ObjectReference containerRef = Alias_Container_CharlieStation.GetReference()
    If containerRef && pRSVP04_Holotape_Patrol_Part4 && containerRef.GetItemCount(pRSVP04_Holotape_Patrol_Part4) == 0
        containerRef.AddItem(pRSVP04_Holotape_Patrol_Part4, 1, True)
    EndIf
EndFunction

Function Fragment_Stage_4200_Item_00()
    SetObjectiveCompleted(4100)
    SetObjectiveDisplayed(4900)
EndFunction

Function Fragment_Stage_4800_Item_00()
    SetObjectiveCompleted(4900)
    If !IsStageDone(4900)
        SetStage(4900)
    EndIf
EndFunction

Function Fragment_Stage_4900_Item_00()
    SetObjectiveDisplayed(5000)
EndFunction

Function Fragment_Stage_5000_Item_00()
    SetObjectiveCompleted(5000)
    SetObjectiveDisplayed(5100)
EndFunction

Function Fragment_Stage_5100_Item_00()
    SetObjectiveCompleted(5100)
    SetObjectiveDisplayed(5200)
EndFunction

Function Fragment_Stage_5500_Item_00()
    SetObjectiveCompleted(5200)
    SetObjectiveDisplayed(5500)
    If !IsStageDone(9000)
        SetStage(9000)
    EndIf
EndFunction

Function Fragment_Stage_9000_Item_00()
    SetObjectiveCompleted(5500)
    Actor playerRef = Alias_Player.GetActorReference()
    If playerRef
        playerRef.SetValue(pRSVP04_AV_QuestCompletion, 1.0)
    EndIf
EndFunction

Function Fragment_Stage_9500_Item_00()
    Stop()
EndFunction

Function Fragment_Stage_9999_Item_00()
    Stop()
EndFunction
