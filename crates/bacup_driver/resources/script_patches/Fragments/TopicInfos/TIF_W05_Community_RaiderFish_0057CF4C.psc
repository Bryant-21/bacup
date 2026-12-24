; Bones' own greetings: MetFishbonesAV gates Blackeye's "Was it Bones?" and
; "how'd you end up out here with Bones?" prompts, and nothing else sets it.
Function Fragment_End(ObjectReference akSpeakerRef)
    W05_Com_RFC_Participants_QI camp = GetOwningQuest() as W05_Com_RFC_Participants_QI
    Actor player = Game.GetPlayer()
    If camp != None && camp.MetFishbonesAV != None && player != None
        player.SetValue(camp.MetFishbonesAV, 1.0)
    EndIf
EndFunction
