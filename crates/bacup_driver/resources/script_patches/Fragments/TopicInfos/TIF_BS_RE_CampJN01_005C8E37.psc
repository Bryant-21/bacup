Function Fragment_End(ObjectReference akSpeakerRef)
    Quests:BS_RE_CampJN01:BS_RE_CampJN01 camp = GetOwningQuest() as Quests:BS_RE_CampJN01:BS_RE_CampJN01
    If camp != None
        camp.SuggestTech(akSpeakerRef, c_Circuitry_scrap, 220)
    EndIf
EndFunction
