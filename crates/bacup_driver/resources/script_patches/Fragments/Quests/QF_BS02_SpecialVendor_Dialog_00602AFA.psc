Function Fragment_Stage_0100_Item_00()
    Int index = BS02_SpecialVendor_LocationIndex.GetValueInt() - 1
    If VendorLocationData == None || index < 0 || index >= VendorLocationData.Length
        Return
    EndIf
    VendorLocationDatum entry = VendorLocationData[index]
    ObjectReference minerva = entry.MinervaAlias.GetReference()
    ObjectReference tommy = entry.TommyAlias.GetReference()
    ObjectReference markerRef = entry.EnableMarker.GetReference()
    If minerva != None && tommy != None && markerRef != None
        Minerva_CURRENT.ForceRefTo(minerva)
        Tommy_CURRENT.ForceRefTo(tommy)
        markerRef.EnableNoWait()
    EndIf
EndFunction

Function Fragment_Stage_9000_Item_00()
    ; The scheduler may already have changed the index when the old visit ends.
    ObjectReference minerva = Minerva_CURRENT.GetReference()
    Int index = 0
    While minerva != None && VendorLocationData != None && index < VendorLocationData.Length
        VendorLocationDatum entry = VendorLocationData[index]
        If entry.MinervaAlias.GetReference() == minerva
            ObjectReference markerRef = entry.EnableMarker.GetReference()
            If markerRef != None
                markerRef.DisableNoWait()
            EndIf
        EndIf
        index += 1
    EndWhile
    Stop()
EndFunction
