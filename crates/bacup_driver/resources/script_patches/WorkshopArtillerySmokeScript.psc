Event OnInit()
    If WorkshopArtilleryKW != None
        WorkshopArtilleryKW.SendStoryEvent(GetCurrentLocation(), Self)
    EndIf
EndEvent
