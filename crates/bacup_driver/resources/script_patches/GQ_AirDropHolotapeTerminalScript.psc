Event OnMenuItemRun(Int auiMenuItemID, ObjectReference akTerminalRef)
	If auiMenuItemID != 1 || akTerminalRef == None || RadioStationRefType == None || !akTerminalRef.HasRefType(RadioStationRefType)
		Return
	EndIf

	Actor playerRef = Game.GetPlayer()
	GQ_DropGovtScript governmentDrop = Game.GetFormFromFile(0x0000FFE7, "SeventySix.esm") as GQ_DropGovtScript
	If playerRef == None || GQ_DropGovt01Holotape == None || playerRef.GetItemCount(GQ_DropGovt01Holotape) == 0 || governmentDrop == None
		If GQ_DropGovtAlreadyInProgress != None
			GQ_DropGovtAlreadyInProgress.Show()
		EndIf
		Return
	EndIf

	; GQ_DropGovtMaster is single-instance here; the holotape is spent only when a drop starts.
	; The relay terminal is the master's RadioStation alias (event Reference1), as in FO76.
	If !governmentDrop.RequestRadioStationAirDrop(akTerminalRef)
		If GQ_DropGovtAlreadyInProgress != None
			GQ_DropGovtAlreadyInProgress.Show()
		EndIf
		Return
	EndIf
	playerRef.RemoveItem(GQ_DropGovt01Holotape, 1, True)
	CompleteIntroQuest()
	If GQ_DropGovtAirDropSuccess != None
		GQ_DropGovtAirDropSuccess.Show()
	EndIf
EndEvent

; Running the holotape on a relay terminal is "Holotape used in Tower". The relay's own menu sets
; "Radio Tower is fixed" (200) and the intro only watches the tape leaving after 200, so a player
; who goes straight to the holotape would leave GQ_DropGovtIntro stuck on its first objective.
Function CompleteIntroQuest()
	Quest intro = Game.GetFormFromFile(0x00006F3C, "SeventySix.esm") as Quest
	If intro == None || !intro.IsRunning() || intro.IsStageDone(300)
		Return
	EndIf
	If !intro.IsStageDone(200)
		intro.SetStage(200)
	EndIf
	intro.SetStage(300)
EndFunction
