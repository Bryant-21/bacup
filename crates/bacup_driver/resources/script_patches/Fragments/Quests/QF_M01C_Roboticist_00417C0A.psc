Function Fragment_Stage_0100_Item_00()
    If M01C_Roboticist_Start_Scene != None && !M01C_Roboticist_Start_Scene.IsPlaying()
        M01C_Roboticist_Start_Scene.Start()
    EndIf
EndFunction

Function Fragment_Stage_0110_Item_00()
    If M01C_Roboticist_Monorail_Scene != None && !M01C_Roboticist_Monorail_Scene.IsPlaying()
        M01C_Roboticist_Monorail_Scene.Start()
    EndIf
EndFunction

Function Fragment_Stage_0120_Item_00()
    If M01C_Roboticist_TortureRoom_Scene != None && !M01C_Roboticist_TortureRoom_Scene.IsPlaying()
        M01C_Roboticist_TortureRoom_Scene.Start()
    EndIf
EndFunction

Function Fragment_Stage_0130_Item_00()
    If M01C_Roboticist_RoboticsResearchLab_Scene != None && !M01C_Roboticist_RoboticsResearchLab_Scene.IsPlaying()
        M01C_Roboticist_RoboticsResearchLab_Scene.Start()
    EndIf
EndFunction

Function Fragment_Stage_0140_Item_00()
    If M01C_Roboticist_RoboticsAssembly_Scene != None && !M01C_Roboticist_RoboticsAssembly_Scene.IsPlaying()
        M01C_Roboticist_RoboticsAssembly_Scene.Start()
    EndIf
EndFunction

Function Fragment_Stage_0150_Item_00()
    If M01C_Roboticist_QualityControl_Scene != None && !M01C_Roboticist_QualityControl_Scene.IsPlaying()
        M01C_Roboticist_QualityControl_Scene.Start()
    EndIf
EndFunction

Function Fragment_Stage_0160_Item_00()
    If M01C_Roboticist_EyebotStatue_Scene != None && !M01C_Roboticist_EyebotStatue_Scene.IsPlaying()
        M01C_Roboticist_EyebotStatue_Scene.Start()
    EndIf
EndFunction

Function Fragment_Stage_0170_Item_00()
    If M01C_Roboticist_RobobrainAssembly_Scene != None && !M01C_Roboticist_RobobrainAssembly_Scene.IsPlaying()
        M01C_Roboticist_RobobrainAssembly_Scene.Start()
    EndIf
EndFunction

Function Fragment_Stage_0180_Item_00()
    B21:QuestVariables tourVariables = (Self as Quest) as B21:QuestVariables
    If tourVariables != None
        tourVariables.SetVariable("StationsVisited", 8.0)
    EndIf
    If M01C_Roboticist_ManagementOffices_Scene != None && !M01C_Roboticist_ManagementOffices_Scene.IsPlaying()
        M01C_Roboticist_ManagementOffices_Scene.Start()
    EndIf
EndFunction

Function Fragment_Stage_9000_Item_00()
    CompleteAllObjectives()
    If M01C_Roboticist_End_Scene != None && !M01C_Roboticist_End_Scene.IsPlaying()
        M01C_Roboticist_End_Scene.Start()
    EndIf
EndFunction
