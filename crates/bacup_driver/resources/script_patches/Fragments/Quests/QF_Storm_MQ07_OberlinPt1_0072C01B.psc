Bool Function LowerAtriumTasksComplete()
	Return IsStageDone(410) && IsStageDone(420) && IsStageDone(430)
EndFunction

Function AdvanceWhenLowerAtriumTasksComplete()
	If LowerAtriumTasksComplete() && !IsStageDone(499)
		SetStage(499)
	EndIf
EndFunction

; FO76 started encounter waves from server fragments the client data lacks.
Function StartWave(String asIDString)
	Quest owner = Self as Quest
	If owner as DefaultQuestEncounterWaveScript
		(owner as DefaultQuestEncounterWaveScript).StartEncounterWaveByID(asIDString)
	EndIf
EndFunction

Function Fragment_Stage_0100_Item_00()
	SetObjectiveDisplayed(10)
EndFunction

Function Fragment_Stage_0200_Item_00()
	SetObjectiveCompleted(10)
	SetObjectiveDisplayed(20)
EndFunction

Function Fragment_Stage_0300_Item_00()
	SetObjectiveCompleted(20)
	SetObjectiveDisplayed(30)
EndFunction

Function Fragment_Stage_0400_Item_00()
	SetObjectiveCompleted(30)
	SetObjectiveDisplayed(31)
	SetObjectiveDisplayed(32)
	SetObjectiveDisplayed(33)
	Actor alfie = Alias_Actor_FeralGhoul.GetActorReference()
	If alfie && alfie.IsDisabled()
		alfie.Enable()
	EndIf
	; The fixed pipes occupy the same positions as the initially disabled activators.
	Alias_RefCol_FixedPipes.DisableAll()
	Alias_RefCol_RepairablePipes.EnableAll()
	StartWave("Atrium Lower Storage Encounter")
EndFunction

Function Fragment_Stage_0410_Item_00()
	SetObjectiveCompleted(31)
EndFunction

Function Fragment_Stage_0410_Item_01()
	AdvanceWhenLowerAtriumTasksComplete()
EndFunction

Function Fragment_Stage_0417_Item_00()
	SetObjectiveCompleted(35)
EndFunction

Function Fragment_Stage_0417_Item_01()
	AdvanceWhenLowerAtriumTasksComplete()
EndFunction

Function Fragment_Stage_0420_Item_00()
	SetObjectiveCompleted(32)
	SetObjectiveCompleted(34)
	Alias_RefCol_RepairablePipes.DisableAll()
	Alias_RefCol_FixedPipes.EnableAll()
EndFunction

Function Fragment_Stage_0420_Item_01()
	AdvanceWhenLowerAtriumTasksComplete()
EndFunction

Function Fragment_Stage_0425_Item_00()
	SetObjectiveDisplayed(36)
EndFunction

Function Fragment_Stage_0427_Item_00()
	SetObjectiveCompleted(36)
EndFunction

Function Fragment_Stage_0430_Item_00()
	SetObjectiveCompleted(33)
EndFunction

Function Fragment_Stage_0430_Item_01()
	AdvanceWhenLowerAtriumTasksComplete()
EndFunction

Function Fragment_Stage_0480_Item_00()
	AdvanceWhenLowerAtriumTasksComplete()
EndFunction

Function Fragment_Stage_0499_Item_00()
	SetObjectiveCompleted(31)
	SetObjectiveCompleted(32)
	SetObjectiveCompleted(33)
	SetObjectiveCompleted(34)
	SetObjectiveCompleted(35)
	SetObjectiveCompleted(36)
	SetObjectiveDisplayed(40)
EndFunction

Function Fragment_Stage_0500_Item_00()
	SetObjectiveCompleted(40)
	SetObjectiveDisplayed(50)
	SetObjectiveDisplayed(55)
EndFunction

Function Fragment_Stage_0550_Item_00()
	SetObjectiveCompleted(55)
	Alias_Player.GetReference().SetValue(GossipAV, 1.0)
EndFunction

Function Fragment_Stage_0600_Item_00()
	SetObjectiveCompleted(50)
	SetObjectiveDisplayed(60)
	SetObjectiveDisplayed(61)
EndFunction

Function Fragment_Stage_0700_Item_00()
	SetObjectiveCompleted(60)
	SetObjectiveCompleted(61)
	; The reward options start at 700. Oberlin's last line (731407) sets 9000 on end.
EndFunction

Function Fragment_Stage_9000_Item_00()
	Storm_MQ08_OberlinPt2.SendStoryEvent()
	; Greeting 74E4B1 can reopen the reward options for as long as this quest runs.
	Stop()
EndFunction

Function Fragment_Stage_9999_Item_00()
	Alias_RefCol_RepairablePipes.RemoveAll()
	Alias_RefCol_FixedPipes.RemoveAll()
EndFunction

Function Fragment_Stage_0415_Item_00()
	SetObjectiveDisplayed(35)
	StartWave("Storm_MQ07_LowerVault_GenRoom_EWSWaveProperties")
EndFunction

Function Fragment_Stage_0510_Item_00()
	If !IsObjectiveCompleted(50)
		SetObjectiveDisplayed(50)
	EndIf
	If !IsObjectiveCompleted(55)
		SetObjectiveDisplayed(55)
	EndIf
EndFunction

Function Fragment_Stage_0610_Item_00()
	If !IsObjectiveCompleted(60)
		SetObjectiveDisplayed(60)
	EndIf
	If !IsObjectiveCompleted(61)
		SetObjectiveDisplayed(61)
	EndIf
EndFunction
