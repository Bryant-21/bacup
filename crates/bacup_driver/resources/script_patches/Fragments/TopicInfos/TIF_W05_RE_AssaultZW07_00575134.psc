Function Fragment_Begin(ObjectReference akSpeakerRef)
    W05_RE_AssaultAF01_QuestScript encounter = GetOwningQuest() as W05_RE_AssaultAF01_QuestScript
    If encounter != None
        encounter.CompleteAssistance(False)
    EndIf
EndFunction
