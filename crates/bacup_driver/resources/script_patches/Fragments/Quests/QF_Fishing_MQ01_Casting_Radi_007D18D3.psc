Function Fragment_Stage_0200_Item_00()
    If Fishing_MQ01_Casting != None && Fishing_MQ01_Casting.IsRunning() && Fishing_MQ01_Casting.GetStage() < 150 && !Fishing_MQ01_Casting.IsStageDone(150)
        Fishing_MQ01_Casting.SetStage(150)
    EndIf
EndFunction
