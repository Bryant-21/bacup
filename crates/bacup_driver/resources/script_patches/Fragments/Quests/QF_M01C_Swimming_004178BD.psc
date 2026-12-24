Function Fragment_Stage_0100_Item_00()
    If Scene_Start != None && !Scene_Start.IsPlaying()
        Scene_Start.Start()
    EndIf
EndFunction

; Stages 150, 152, 200, 300, 400 and 9001 are driven by Swimming_QuestScript.OnStageSet.
Function Fragment_Stage_0150_Item_00()
EndFunction

Function Fragment_Stage_0151_Item_00()
    SetStage(200)
EndFunction

Function Fragment_Stage_0152_Item_00()
EndFunction

Function Fragment_Stage_0153_Item_00()
    SetStage(200)
EndFunction

Function Fragment_Stage_0200_Item_00()
EndFunction

Function PlayBuoyCheckpointSound()
    ObjectReference playerRef = Alias_Player.GetReference()
    If playerRef != None && Sound_CP != None
        Sound_CP.Play(playerRef)
    EndIf
EndFunction

Function Fragment_Stage_0210_Item_00()
    PlayBuoyCheckpointSound()
EndFunction

Function Fragment_Stage_0220_Item_00()
    PlayBuoyCheckpointSound()
EndFunction

Function Fragment_Stage_0230_Item_00()
    PlayBuoyCheckpointSound()
EndFunction

Function Fragment_Stage_0240_Item_00()
    PlayBuoyCheckpointSound()
EndFunction

Function Fragment_Stage_0250_Item_00()
    PlayBuoyCheckpointSound()
EndFunction

Function Fragment_Stage_0300_Item_00()
EndFunction

Function Fragment_Stage_0400_Item_00()
EndFunction

Function Fragment_Stage_0900_Item_00()
    Actor playerRef = Alias_Player.GetReference() as Actor
    If playerRef != None && AV_HasFailed != None
        playerRef.SetValue(AV_HasFailed, 1.0)
    EndIf
    If Scene_Failure != None && !Scene_Failure.IsPlaying()
        Scene_Failure.Start()
    EndIf
EndFunction

Function Fragment_Stage_0998_Item_00()
    Actor playerRef = Alias_Player.GetReference() as Actor
    If playerRef != None && AV_HasFailed != None
        playerRef.SetValue(AV_HasFailed, 1.0)
    EndIf
    If Scene_Failure != None && !Scene_Failure.IsPlaying()
        Scene_Failure.Start()
    EndIf
    FailAllObjectives()
EndFunction

Function Fragment_Stage_0999_Item_00()
    Actor playerRef = Alias_Player.GetReference() as Actor
    If playerRef != None && AV_HasFailed != None
        playerRef.SetValue(AV_HasFailed, 1.0)
    EndIf
    FailAllObjectives()
    SetStage(9001)
EndFunction

Function Fragment_Stage_9000_Item_00()
    CompleteAllObjectives()
    ; No Stop() here: stage 400 starts M01C_Swimming_Results after setting 9000, and that scene's
    ; completion sets 9001, which stops the quest (Swimming_QuestScript).
EndFunction

Function Fragment_Stage_9001_Item_00()
EndFunction
