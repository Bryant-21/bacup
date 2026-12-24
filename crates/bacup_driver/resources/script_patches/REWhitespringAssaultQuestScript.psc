Event OnStageSet(Int auiStageID, Int auiItemID)
    If auiStageID != 20 || IsStopping() || DefendersStartDead || Self == Game.GetFormFromFile(0x003CB61C, "SeventySix.esm")
        Return
    EndIf

    RECollectionAliasScript defenders = GetAlias(49) as RECollectionAliasScript
    REScript encounter = (Self as Quest) as REScript
    B21:RandomEncounterStartup startup = (Self as Quest) as B21:RandomEncounterStartup
    If !defenders || defenders.GetCount() > 0 || !encounter || !startup || !Alias_DefenderMarkers || !WhitespringRobots
        Return
    EndIf

    ; Startup counted the static attackers before the range check. The guard collection was still empty.
    Int wanted = Utility.RandomInt(DefenderCountMin, DefenderCountMax)
    Bool useSentry = Utility.RandomInt(1, 100) <= DefenderSentryBotChance
    encounter.UpdateDeadCountGroupSize(defenders.GroupIndex, wanted)
    Int index = 0
    While index < Alias_DefenderMarkers.Length && defenders.GetCount() < wanted && !IsStopping()
        ObjectReference marker = Alias_DefenderMarkers[index].GetReference()
        If marker
            ActorBase robotBase = WhitespringRobots[Utility.RandomInt(0, WhitespringRobots.Length - 1)]
            If useSentry && WhitespringSentryBot
                robotBase = WhitespringSentryBot
            EndIf
            Actor robot = marker.PlaceAtMe(robotBase, 1, False, True, True) as Actor
            If robot && !IsStopping()
                ; The five linked package targets are held by aliases 40 and 42 through 45.
                Int linkID = 40
                If index > 0
                    linkID = 41 + index
                EndIf
                ReferenceAlias links = GetAlias(linkID) as ReferenceAlias
                If links
                    links.ForceRefIfEmpty(robot)
                EndIf
                defenders.AddRef(robot)
                useSentry = False
            EndIf
        EndIf
        index += 1
    EndWhile

    If defenders.GetCount() > 0 && !IsStopping()
        encounter.SetDeadCounts(defenders.GroupIndex, defenders.GetCount())
        startup.SetCollectionRole(defenders, 0, True, Self)
        index = 0
        While index < defenders.GetCount() && !IsStopping()
            startup.EnableIfDisabled(defenders.GetAt(index))
            index += 1
        EndWhile
    EndIf
EndEvent
