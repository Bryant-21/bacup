; Blackeye's Mirelurk pitch: BlackeyeAskedMirelurk gates the "I've got some
; Mirelurk products for you" turn-in prompts, and nothing else sets it.
Function Fragment_End(ObjectReference akSpeakerRef)
    W05_Com_RFC_Participants_QI camp = GetOwningQuest() as W05_Com_RFC_Participants_QI
    Actor player = Game.GetPlayer()
    If camp != None && camp.BlackeyeAskedMirelurk != None && player != None
        player.SetValue(camp.BlackeyeAskedMirelurk, 1.0)
    EndIf
EndFunction
