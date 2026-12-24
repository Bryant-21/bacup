Function SetBoS03Stage(Actor akPlayer, Int nStage)
	If pBoS03 == None || !pBoS03.IsRunning() || !pBoS03.IsStageDone(200) || nStage <= pBoS03.GetStage()
		Return
	EndIf
	If pQSTBoS03TransponderOn != None && akPlayer != None
		pQSTBoS03TransponderOn.Play(akPlayer as ObjectReference)
	EndIf
	pBoS03.SetStage(nStage)
EndFunction
