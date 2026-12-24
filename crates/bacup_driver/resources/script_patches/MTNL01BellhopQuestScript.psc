; Pleasant Valley INFO 4E5FF4 tests ScenePlayer's ticket before its fragment can fill the alias.
Event OnQuestInit()
    ReferenceAlias scenePlayer = GetAlias(2) as ReferenceAlias
    If scenePlayer
        scenePlayer.ForceRefIfEmpty(Game.GetPlayer())
    EndIf
EndEvent

Function ClaimCheckedItem()
    Actor player = Game.GetPlayer()
    If MTNL01_ClaimTicket == None || player.GetItemCount(MTNL01_ClaimTicket) <= 0
        Return
    EndIf
    player.RemoveItem(MTNL01_ClaimTicket, 1)
    If LL_MTNL01_ClaimTicketRewards != None
        player.AddItem(LL_MTNL01_ClaimTicketRewards, 1)
    EndIf
EndFunction
