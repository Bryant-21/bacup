Function Fragment_End(ObjectReference akSpeakerRef)
    REAddMapMarkerQuestScript encounter = GetOwningQuest() as REAddMapMarkerQuestScript
    If encounter != None
        encounter.RevealEyebotLocation(akSpeakerRef)
    EndIf
EndFunction
