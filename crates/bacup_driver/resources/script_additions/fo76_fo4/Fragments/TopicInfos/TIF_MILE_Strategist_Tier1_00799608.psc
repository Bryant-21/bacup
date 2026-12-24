Scriptname Fragments:TopicInfos:TIF_MILE_Strategist_Tier1_00799608 Extends TopicInfo Hidden Const

Quest Property MILE_CaravanIntro Auto Const

Function Fragment_End(ObjectReference akSpeakerRef)
    ; This greeting belongs to the strategist dialogue, outside the caravan quest.
    If MILE_CaravanIntro == None || !MILE_CaravanIntro.IsRunning()
        Return
    EndIf
    If MILE_CaravanIntro.IsStageDone(7000) && !MILE_CaravanIntro.IsStageDone(8000) && !MILE_CaravanIntro.IsStageDone(9999)
        MILE_CaravanIntro.SetStage(8000)
    EndIf
EndFunction
