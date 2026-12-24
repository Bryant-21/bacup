Function AdvanceDecryptionObjective(Int aiCompleted, Int aiNext)
	If aiCompleted > 0 && IsObjectiveDisplayed(aiCompleted)
		SetObjectiveCompleted(aiCompleted, True)
	EndIf
	If aiNext > 0
		SetObjectiveDisplayed(aiNext, True)
	EndIf
EndFunction

Function Fragment_Stage_0000_Item_00()
EndFunction

Function Fragment_Stage_0050_Item_00()
	AdvanceDecryptionObjective(0, 90)
EndFunction

Function Fragment_Stage_0051_Item_00()
EndFunction

Function Fragment_Stage_0052_Item_00()
EndFunction

Function Fragment_Stage_0100_Item_00()
	AdvanceDecryptionObjective(90, 190)
EndFunction

Function Fragment_Stage_0200_Item_00()
	AdvanceDecryptionObjective(190, 290)
EndFunction

Function Fragment_Stage_0300_Item_00()
	AdvanceDecryptionObjective(290, 390)
EndFunction

Function Fragment_Stage_0400_Item_00()
	AdvanceDecryptionObjective(390, 490)
EndFunction

Function Fragment_Stage_0500_Item_00()
	AdvanceDecryptionObjective(490, 590)
EndFunction

Function Fragment_Stage_0600_Item_00()
	AdvanceDecryptionObjective(590, 690)
EndFunction

Function Fragment_Stage_0700_Item_00()
	AdvanceDecryptionObjective(690, 790)
EndFunction

Function Fragment_Stage_0800_Item_00()
	AdvanceDecryptionObjective(790, 890)
EndFunction

Function Fragment_Stage_0900_Item_00()
	AdvanceDecryptionObjective(890, 0)
EndFunction

Function Fragment_Stage_1500_Item_00()
	AdvanceDecryptionObjective(0, 1590)
EndFunction
