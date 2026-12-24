; The storyteller's cryptid line waits for this to be 1 and FO76's server rolled it.
Event OnQuestInit()
    ShouldSpawn = Utility.RandomInt(0, 1)
EndEvent

Event OnStageSet(Int auiStageID, Int auiItemID)
    If auiStageID != 20 || IsStageDone(15) || IsStageDone(30)
        Return
    EndIf
    DefaultQuestEncounterWaveScript waves = (Self as Quest) as DefaultQuestEncounterWaveScript
    If !waves || !waves.EncounterWaves || waves.EncounterWaves.Length != 1 || !waves.WaveUsesCatalog(0)
        Return
    EndIf
    DefaultQuestEncounterWaveScript:EncounterWaveData wave = waves.EncounterWaves[0]
    If wave.WaveRefCollection && wave.WaveRefCollection.GetCount() == 0
        ; One death ends the encounter. Type 3 limits the wave by total actors.
        wave.WaveType = 3
        wave.WaveDuration = 1
        waves.StartEncounterWave(0)
    EndIf
EndEvent
