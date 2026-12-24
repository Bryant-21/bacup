Event OnInit()
    Actor player = Game.GetPlayer()
    If player == None
        Return
    EndIf

    If (Self as Quest) == Game.GetFormFromFile(0x00559530, "SeventySix.esm")
        RegisterForRemoteEvent(player, "OnPlayerLoadGame")
    EndIf
    ApplyPlayerData(player)
EndEvent

Event Actor.OnPlayerLoadGame(Actor akSender)
    If akSender == Game.GetPlayer() && IsRunning()
        ApplyPlayerData(akSender)
    EndIf
EndEvent

Function ApplyPlayerData(Actor player)
    Int i = 0
    Int count = PlayerDataList.Length
    While i < count
        If PlayerDataList[i].ActorValueToCheck != None
            If player.GetValue(PlayerDataList[i].ActorValueToCheck) == PlayerDataList[i].ValueToCheck as Float
                If PlayerDataList[i].FactionToAdd != None
                    player.AddToFaction(PlayerDataList[i].FactionToAdd)
                EndIf
                If PlayerDataList[i].FactionToRemove != None
                    player.RemoveFromFaction(PlayerDataList[i].FactionToRemove)
                EndIf
                If PlayerDataList[i].KeywordToAdd != None
                    player.AddKeyword(PlayerDataList[i].KeywordToAdd)
                EndIf
                If PlayerDataList[i].KeywordToRemove != None
                    player.RemoveKeyword(PlayerDataList[i].KeywordToRemove)
                EndIf
                If PlayerDataList[i].ActorValueToSet != None
                    player.SetValue(PlayerDataList[i].ActorValueToSet, PlayerDataList[i].ValueToSet as Float)
                EndIf
            EndIf
        EndIf
        i += 1
    EndWhile
EndFunction
