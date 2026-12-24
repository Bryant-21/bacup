Function Fragment_Phase_02_End()
    MTR08_MineScript mine = GetOwningQuest() as MTR08_MineScript
    If mine == None || !mine.IsRunning() || !mine.IsStageDone(6) || mine.IsStageDone(12)
        Return
    EndIf
    ObjectReference voice = mine.GenericMachineVoice.GetReference()
    If voice != None && mine.MTR08_MineOpeningSoon != None && mine.IsPlayerParticipating()
        voice.Say(mine.MTR08_MineOpeningSoon, None, True)
    EndIf
EndFunction
