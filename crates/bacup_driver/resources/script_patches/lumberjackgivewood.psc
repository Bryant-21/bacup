; The protectron's hello hands over all the wood it has stored (LumberjackProtectronWood) as wood scrap.
Event OnEnd(ObjectReference akSpeakerRef, Bool abHasBeenSaid)
    Actor speaker = akSpeakerRef as Actor
    If speaker == None || LumberjackWoodAmount == None || c_Wood_scrap == None
        Return
    EndIf
    Int amount = Math.Floor(speaker.GetValue(LumberjackWoodAmount))
    If amount > 0
        speaker.SetValue(LumberjackWoodAmount, 0.0)
        Game.GetPlayer().AddItem(c_Wood_scrap, amount)
    EndIf
EndEvent
