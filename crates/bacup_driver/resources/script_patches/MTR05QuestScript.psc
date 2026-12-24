Function BeaconIssued()
    SetStage(iBeaconIssuedStage)
EndFunction

; Every start source passes the stage to begin at as aiValue1: Yvette's terminal 10, Penny's 20, the Motherlode
; activator 5 (MTR05_RefColSendStoryEventOnActivate.iStageToSetOnStart). The aliases that set 10/20 on those
; terminals register in OnAliasInit, after the read that started the quest, so they miss it.
Event OnStoryScript(Keyword akKeyword, Location akLocation, ObjectReference akRef1, ObjectReference akRef2, Int aiValue1, Int aiValue2)
    If !IsStageDone(5)
        SetStage(5)
    EndIf
    If aiValue1 > 5 && !IsStageDone(aiValue1)
        SetStage(aiValue1)
    EndIf
EndEvent
