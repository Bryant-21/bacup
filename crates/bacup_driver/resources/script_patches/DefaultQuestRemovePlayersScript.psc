Event OnQuestInit()
    cleanupLock = False
    cleanupDone = False
    Utility.Wait(0.1)
    If IsRunning()
        FillPlayerAliases()
    EndIf
EndEvent

Event OnQuestShutdown()
    CleanUpQuestItems()
EndEvent

Function FillPlayerAliases()
    Actor player = Game.GetPlayer()
    MTNS01QuestScript signalQuest = (Self as Quest) as MTNS01QuestScript
    Bool enclaveQuest = (Self as Quest) == Game.GetFormFromFile(0x000293A3, "SeventySix.esm")
    Bool brotherhoodQuest = (Self as Quest) == Game.GetFormFromFile(0x000183CA, "SeventySix.esm")
    Bool fireBreathersQuest = (Self as Quest) == Game.GetFormFromFile(0x0003363B, "SeventySix.esm")
    Bool bunkerQuest = (Self as Quest) == Game.GetFormFromFile(0x000714FE, "SeventySix.esm")
    Bool basicTrainingQuest = (Self as Quest) == Game.GetFormFromFile(0x0008C87F, "SeventySix.esm")
    Int index = 0
    While playerAliases && index < playerAliases.Length
        ReferenceAlias playerAlias = playerAliases[index]
        Bool stageManagedAlias = brotherhoodQuest && playerAlias == GetAlias(12)
        If enclaveQuest
            stageManagedAlias = playerAlias == GetAlias(31) || playerAlias == GetAlias(33) || \
                playerAlias == GetAlias(39) || playerAlias == GetAlias(61) || playerAlias == GetAlias(62) || playerAlias == GetAlias(66) || playerAlias == GetAlias(68) || \
                playerAlias == GetAlias(78) || \
                playerAlias == GetAlias(81) || playerAlias == GetAlias(85) || playerAlias == GetAlias(86) || \
                playerAlias == GetAlias(87) || playerAlias == GetAlias(88) || playerAlias == GetAlias(108)
        ElseIf fireBreathersQuest
            stageManagedAlias = playerAlias == GetAlias(23) || playerAlias == GetAlias(24) || \
                playerAlias == GetAlias(27) || playerAlias == GetAlias(31) || playerAlias == GetAlias(33) || \
                playerAlias == GetAlias(35) || playerAlias == GetAlias(40)
        ElseIf bunkerQuest
            stageManagedAlias = playerAlias == GetAlias(37)
        ElseIf basicTrainingQuest
            stageManagedAlias = playerAlias == GetAlias(15)
        EndIf
        If playerAlias && !stageManagedAlias && (signalQuest == None || \
            (playerAlias != GetAlias(92) && playerAlias != GetAlias(93)))
            playerAlias.ForceRefIfEmpty(player)
        EndIf
        index = index + 1
    EndWhile

    index = 0
    While playerCollections && index < playerCollections.Length
        If playerCollections[index] && playerCollections[index].Find(player) < 0
            playerCollections[index].AddRef(player)
        EndIf
        index = index + 1
    EndWhile
    If signalQuest != None
        signalQuest.MTNS01_ReconcileStateAliases()
    EndIf
EndFunction

Function CleanUpQuestItems()
    If cleanupLock || cleanupDone
        Return
    EndIf
    cleanupLock = True

    Int index = 0
    While QuestItemsToCleanUpArray && index < QuestItemsToCleanUpArray.Length
        If QuestItemsToCleanUpArray[index].DoNotCleanUpOnStage < 0 || !IsStageDone(QuestItemsToCleanUpArray[index].DoNotCleanUpOnStage)
            If QuestItemsToCleanUpArray[index].QuestItemToCleanUp
                RemoveQuestReference(QuestItemsToCleanUpArray[index].QuestItemToCleanUp.GetReference())
            EndIf
            RefCollectionAlias collection = QuestItemsToCleanUpArray[index].QuestItemCollectionToCleanUp
            If collection
                Int itemIndex = 0
                While itemIndex < collection.GetCount()
                    RemoveQuestReference(collection.GetAt(itemIndex))
                    itemIndex = itemIndex + 1
                EndWhile
            EndIf
        EndIf
        index = index + 1
    EndWhile

    cleanupDone = True
    cleanupLock = False
EndFunction

Function RemoveQuestReference(ObjectReference itemRef)
    If !itemRef
        Return
    EndIf
    Actor player = Game.GetPlayer()
    If itemRef.GetContainer() == player
        player.RemoveItem(itemRef, 1, True)
    EndIf
EndFunction
