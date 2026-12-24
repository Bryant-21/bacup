Function AdvanceUplinkObjective(Int aiCompleted, Int aiNext)
	If aiCompleted > 0 && IsObjectiveDisplayed(aiCompleted)
		SetObjectiveCompleted(aiCompleted, True)
	EndIf
	If aiNext > 0
		SetObjectiveDisplayed(aiNext, True)
	EndIf
EndFunction

Function Fragment_Stage_0010_Item_00()
	AdvanceUplinkObjective(0, 90)
EndFunction

Function Fragment_Stage_0011_Item_00()
EndFunction

Function Fragment_Stage_0090_Item_00()
	AdvanceUplinkObjective(90, 100)
EndFunction

Function Fragment_Stage_0100_Item_00()
	AdvanceUplinkObjective(100, 190)
EndFunction

Function Fragment_Stage_0190_Item_00()
	AdvanceUplinkObjective(190, 200)
EndFunction

Function Fragment_Stage_0200_Item_00()
	AdvanceUplinkObjective(200, 290)
EndFunction

Function Fragment_Stage_0290_Item_00()
	AdvanceUplinkObjective(290, 300)
EndFunction

Function Fragment_Stage_0300_Item_00()
	AdvanceUplinkObjective(300, 310)
EndFunction

Function Fragment_Stage_0310_Item_00()
	AdvanceUplinkObjective(310, 390)
EndFunction

Function Fragment_Stage_0390_Item_00()
	; The site controller can set 390 straight after 300, skipping 310.
	AdvanceUplinkObjective(300, 0)
	AdvanceUplinkObjective(310, 0)
	SetObjectiveCompleted(390, True)
EndFunction
