Function Fragment_Begin(ObjectReference akSpeakerRef)
    Actor player = Game.GetPlayer()
    If MirelurkSoftshellMeatRef != None && player != None
        player.RemoveItem(MirelurkSoftshellMeatRef, 5, True, akSpeakerRef)
        (GetOwningQuest() as W05_Com_RFC_Participants_QI).RecordTurnIn(player)
    EndIf
EndFunction
