Event OnStageSet(Int auiStageID, Int auiItemID)
    If auiStageID != 10 || IsStageDone(100) || SlasherLCP.GetValue() > 0.0
        Return
    EndIf
    DefaultQuestEncounterWaveScript waves = (Self as Quest) as DefaultQuestEncounterWaveScript
    If waves != None
        waves.StartEncounterWave(0)
    EndIf
EndEvent
