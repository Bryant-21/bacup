Function RevealEyebotLocation(ObjectReference akSpeakerRef)
    If akSpeakerRef == None || !IsRunning() || IsStopping()
        Return
    EndIf
    If Game.GetPlayer().GetDistance(akSpeakerRef) > NearbyDistance
        Return
    EndIf
    ObjectReference marker = Alias_MapMarker.GetReference()
    If marker != None && !marker.IsMapMarkerVisible()
        marker.AddToMap()
    EndIf
EndFunction
