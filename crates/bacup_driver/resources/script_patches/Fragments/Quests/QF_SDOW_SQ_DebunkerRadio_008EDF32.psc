Function Fragment_Stage_0060_Item_00()
    Game.GetPlayer().SetValue(RadioFirstTime, 1.0)
    If MQ01 != None && MQ01.IsRunning() && MQ01.IsStageDone(100) && !MQ01.IsStageDone(150)
        MQ01.SetStage(150)
    EndIf
EndFunction

Function Fragment_Stage_0100_Item_00()
    Game.GetPlayer().SetValue(Report_MQ01Begins, 1.0)
EndFunction

Function Fragment_Stage_0200_Item_00()
    Game.GetPlayer().SetValue(Report_MQ01Ends, 1.0)
EndFunction

Function Fragment_Stage_0300_Item_00()
    Game.GetPlayer().SetValue(Report_MQ02Begins, 1.0)
EndFunction

Function Fragment_Stage_0400_Item_00()
    Game.GetPlayer().SetValue(Report_MQ02Ongoing, 1.0)
EndFunction

Function Fragment_Stage_0500_Item_00()
    Game.GetPlayer().SetValue(Report_HolotapeFound, 1.0)
EndFunction

Function Fragment_Stage_0600_Item_00()
    Game.GetPlayer().SetValue(Report_DailyOps, 1.0)
EndFunction

Function Fragment_Stage_0700_Item_00()
    Game.GetPlayer().SetValue(Report_MQ04Begins, 1.0)
EndFunction

Function Fragment_Stage_0800_Item_00()
    Game.GetPlayer().SetValue(Report_MQ04Ends, 1.0)
EndFunction

Function Fragment_Stage_0900_Item_00()
    Game.GetPlayer().SetValue(Report_Mischief, 1.0)
EndFunction

Function Fragment_Stage_1000_Item_00()
    Game.GetPlayer().SetValue(Report_Spooky, 1.0)
EndFunction

Function Fragment_Stage_1100_Item_00()
    Game.GetPlayer().SetValue(Report_MQ05Begins, 1.0)
EndFunction

Function Fragment_Stage_1200_Item_00()
    Game.GetPlayer().SetValue(Report_MQ05Ends, 1.0)
EndFunction

Function Fragment_Stage_1300_Item_00()
    Game.GetPlayer().SetValue(Report_Y2, 1.0)
EndFunction
