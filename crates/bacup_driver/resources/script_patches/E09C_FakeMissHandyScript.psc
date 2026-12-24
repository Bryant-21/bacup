; Miss Lovely (66E506) links her three initially disabled build stages
; (E09C_FakeMissHandyStage1-3) on LinkCustom01-03. Each robot part handed over
; shows one more stage; E09C_QuestScript drives this and resets it to 0.

Function ShowBuildStage(Int aiPartsDelivered)
	keyword[] stageLinks = New keyword[3]
	stageLinks[0] = LinkCustom01
	stageLinks[1] = LinkCustom02
	stageLinks[2] = LinkCustom03
	Int index = 0
	While index < stageLinks.Length
		ObjectReference stagePiece = GetLinkedRef(stageLinks[index])
		If stagePiece != None
			If index < aiPartsDelivered
				stagePiece.Enable()
			Else
				stagePiece.Disable()
			EndIf
		EndIf
		index += 1
	EndWhile
EndFunction
