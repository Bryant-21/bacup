; Cryptos menu conditions read the login id from the player (run-on Target), and the
; submenus expect 0 = own login, 1 = Natasha Hunt, 2 = Olivia Rivers, 3 = Shannon Rivers.
Function SetLogin(Float afLoginID)
    Game.GetPlayer().SetValue(MoM_CryptosTerminalLoginID, afLoginID)
EndFunction

Function Fragment_Terminal_01(ObjectReference akTerminalRef)
    MoMMasterQuestScript masterScript = MoMMaster as MoMMasterQuestScript
    If masterScript != None && masterScript.MoMQuestList.Length > 2
        Quest targetQuest = masterScript.MoMQuestList[2].MoMQuest
        Int stage = masterScript.CONST_MoM01_RegisteredAsInitiate
        If targetQuest != None && !targetQuest.IsRunning() && !targetQuest.IsCompleted()
            Keyword startKeyword = masterScript.MoMQuestList[2].MoMQuestKeyword
            If startKeyword != None
                startKeyword.SendStoryEventAndWait(None, Game.GetPlayer())
            EndIf
        EndIf
        If targetQuest != None && targetQuest.IsRunning() && !targetQuest.IsStageDone(stage)
            targetQuest.SetStage(stage)
        EndIf
    EndIf
EndFunction

Function Fragment_Terminal_02(ObjectReference akTerminalRef)
    SetLogin(1.0)
    MoMMasterQuestScript masterScript = MoMMaster as MoMMasterQuestScript
    If masterScript != None && masterScript.MoMQuestList.Length > 2
        Quest targetQuest = masterScript.MoMQuestList[2].MoMQuest
        If targetQuest != None && targetQuest.IsRunning() && targetQuest.IsStageDone(70) && !targetQuest.IsStageDone(masterScript.CONST_MoM01_ShouldAuthorizePromotion)
            targetQuest.SetStage(masterScript.CONST_MoM01_ShouldAuthorizePromotion)
        EndIf
    EndIf
EndFunction

Function Fragment_Terminal_03(ObjectReference akTerminalRef)
    SetLogin(0.0)
EndFunction

Function Fragment_Terminal_04(ObjectReference akTerminalRef)
    SetLogin(2.0)
EndFunction

Function Fragment_Terminal_05(ObjectReference akTerminalRef)
    SetLogin(3.0)
EndFunction
