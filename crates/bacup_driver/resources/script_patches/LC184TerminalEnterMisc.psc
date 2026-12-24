Event OnMenuItemRun(Int auiMenuItemID, ObjectReference akTerminalRef)
	If LC184_WestTekMisc != None && StageToSet >= 0
		If LC184_WestTekMisc.IsRunning() && LC184_WestTekMisc.IsStageDone(StageToSet)
			; An older save can have all three terminal stages with no completion fragment.
			Fragments:Quests:QF_LC184_WestTekMisc_0050E622 fragments = LC184_WestTekMisc as Fragments:Quests:QF_LC184_WestTekMisc_0050E622
			If fragments
				fragments.LC184_CheckCompletion()
			EndIf
		Else
			LC184_WestTekMisc.SetStage(StageToSet)
		EndIf
	EndIf
EndEvent
