Function Fragment_Stage_0100_Item_00()
    RemoveFreshMeat(Game.GetPlayer())
    RemoveFreshMeat(Alias_Container_Meat01.GetReference())
    RemoveFreshMeat(Alias_Container_Meat02.GetReference())
    RemoveFreshMeat(Alias_Container_Meat03.GetReference())
    PublishTaskTotals()
    SetFirstMeetingDone(0.0)
    SetObjectiveDisplayed(10, True, True)
EndFunction

Function Fragment_Stage_0175_Item_00()
    If !IsStageDone(10) && !IsStageDone(20) && !IsStageDone(30)
        SetStage(ChooseDailyTaskStage())
    EndIf
EndFunction

; Lane draws at random among the greetings whose conditions hold. Without this value his job offer stays one of
; them after the player accepted, and competes with the hand-in. FO4 forgets GetQuestCompleted at every start, so
; the value goes back to 0 there, or no greeting would offer the next day's job.
Function SetFirstMeetingDone(Float afDone)
    Actor player = Game.GetPlayer()
    If player != None && NPE_DQ01_CompletedFirstMeeting_AV != None
        player.SetValue(NPE_DQ01_CompletedFirstMeeting_AV, afDone)
    EndIf
EndFunction

Function Fragment_Stage_0200_Item_00()
    SetObjectiveCompleted(10)
    SetFirstMeetingDone(1.0)
    If !IsStageDone(10) && !IsStageDone(20) && !IsStageDone(30)
        SetStage(ChooseDailyTaskStage())
    EndIf
    If IsStageDone(10)
        SetStage(300)
    ElseIf IsStageDone(20)
        SetStage(400)
    ElseIf IsStageDone(30)
        SetStage(500)
    Else
        SetStage(400)
    EndIf
EndFunction

Function Fragment_Stage_0300_Item_00()
    PublishTaskTotals()
    ObjectReference bandageRef = Alias_MiscItem_BandageToEnable.GetReference()
    ObjectReference foodParcelRef = Alias_MiscItem_FoodParcelToEnable.GetReference()
    ObjectReference missiveRef = Alias_MiscItem_MissiveToEnable.GetReference()
    If bandageRef != None
        bandageRef.Enable()
    EndIf
    If foodParcelRef != None
        foodParcelRef.Enable()
    EndIf
    If missiveRef != None
        missiveRef.Enable()
    EndIf
    SetObjectiveDisplayed(20, True, True)
EndFunction

Function Fragment_Stage_0310_Item_00()
    SetObjectiveCompleted(20)
    SetObjectiveDisplayed(30, True, True)
EndFunction

Function Fragment_Stage_0320_Item_00()
    SetObjectiveCompleted(30)
    RegisterForRemoteEvent(Game.GetPlayer(), "OnLocationChange")
    BindCarePackageDropBox()
    SetObjectiveDisplayed(40, True, True)
EndFunction

; ChooseRandomLocation fills 13 after quest startup. FO4 does not refill its dependent
; alias 12, and two other sites share the drop-box ref type outside location list 6FD079.
Function BindCarePackageDropBox()
    LocationAlias siteAlias = GetAlias(13) as LocationAlias
    ReferenceAlias boxAlias = GetAlias(12) as ReferenceAlias
    If siteAlias == None || boxAlias == None
        Return
    EndIf
    If siteAlias.GetLocation() == None
        Quest owner = Self as Quest
        Quests:_Default:ChooseRandomLocation chooser = owner as Quests:_Default:ChooseRandomLocation
        If chooser != None
            chooser.FillLocationAliases()
        EndIf
    EndIf
    Location site = siteAlias.GetLocation()
    ObjectReference boxRef
    ObjectReference residentRef
    If site == None
        Return
    ElseIf site == Game.GetFormFromFile(0x006FCE66, "SeventySix.esm")
        boxRef = Game.GetFormFromFile(0x00717DE8, "SeventySix.esm") as ObjectReference
        residentRef = Game.GetFormFromFile(0x007316AB, "SeventySix.esm") as ObjectReference
    ElseIf site == Game.GetFormFromFile(0x006FCE68, "SeventySix.esm")
        boxRef = Game.GetFormFromFile(0x00717DE7, "SeventySix.esm") as ObjectReference
        residentRef = Game.GetFormFromFile(0x0072FCC1, "SeventySix.esm") as ObjectReference
    ElseIf site == Game.GetFormFromFile(0x006FCE67, "SeventySix.esm")
        boxRef = Game.GetFormFromFile(0x00717DE9, "SeventySix.esm") as ObjectReference
        residentRef = Game.GetFormFromFile(0x0072FCC0, "SeventySix.esm") as ObjectReference
    ElseIf site == Game.GetFormFromFile(0x00731EB5, "SeventySix.esm")
        boxRef = Game.GetFormFromFile(0x0073268A, "SeventySix.esm") as ObjectReference
        residentRef = Game.GetFormFromFile(0x0073268B, "SeventySix.esm") as ObjectReference
    EndIf
    ; The boxes only exist while their cell is loaded. Until then the marker follows a persistent
    ; resident of the same site, or the objective would point nowhere.
    If boxRef == None && residentRef != None && boxAlias.GetReference() == None
        boxAlias.ForceRefTo(residentRef)
    EndIf
    If boxRef != None
        If boxAlias.GetReference() != boxRef
            boxAlias.ForceRefTo(boxRef)
        EndIf
        If boxAlias.GetReference() == boxRef
            UnregisterForRemoteEvent(Game.GetPlayer(), "OnLocationChange")
        EndIf
    EndIf
EndFunction

Event Actor.OnLocationChange(Actor akSender, Location akOldLoc, Location akNewLoc)
    If akSender == Game.GetPlayer() && IsRunning() && IsStageDone(320) && !IsStageDone(330)
        BindCarePackageDropBox()
    EndIf
EndEvent

Function Fragment_Stage_0330_Item_00()
    Actor playerRef = Alias_Player.GetActorReference()
    If playerRef != None && playerRef.GetItemCount(NPE_DQ01_CarePackage) > 0
        playerRef.RemoveItem(NPE_DQ01_CarePackage, 1, True)
    EndIf
    SetObjectiveCompleted(40)
    If !IsStageDone(600)
        SetStage(600)
    EndIf
EndFunction

Function Fragment_Stage_0400_Item_00()
    ; Set later thresholds first: setting an override immediately evaluates inventory.
    If Alias_Player as DefaultAliasInventoryManagementE
        (Alias_Player as DefaultAliasInventoryManagementE).SetRequiredAmount(3)
    EndIf
    If Alias_Player as DefaultAliasInventoryManagementD
        (Alias_Player as DefaultAliasInventoryManagementD).SetRequiredAmount(2)
    EndIf
    If Alias_Player as DefaultAliasInventoryManagementC
        (Alias_Player as DefaultAliasInventoryManagementC).SetRequiredAmount(1)
    EndIf
    WatchMeatTrap(Alias_Container_Meat01)
    WatchMeatTrap(Alias_Container_Meat02)
    WatchMeatTrap(Alias_Container_Meat03)
    SeedCurrentMeatTrap()
    SetObjectiveDisplayed(50, True, True)
EndFunction

Function WatchMeatTrap(ReferenceAlias akTrapAlias)
    ObjectReference trapRef = akTrapAlias.GetReference()
    If trapRef != None
        RegisterForRemoteEvent(trapRef, "OnLoad")
        RegisterForRemoteEvent(trapRef, "OnReset")
    EndIf
EndFunction

Event ObjectReference.OnLoad(ObjectReference akSender)
    SeedCurrentMeatTrap(akSender)
EndEvent

Event ObjectReference.OnReset(ObjectReference akSender)
    SeedCurrentMeatTrap(akSender)
EndEvent

Event OnQuestShutdown()
    UnregisterForAllRemoteEvents()
EndEvent

Function RemoveFreshMeat(ObjectReference akContainer)
    If akContainer == None || NPE_DQ01_FreshMeat == None
        Return
    EndIf
    Int meatCount = akContainer.GetItemCount(NPE_DQ01_FreshMeat)
    If meatCount > 0
        akContainer.RemoveItem(NPE_DQ01_FreshMeat, meatCount, True)
    EndIf
EndFunction

; The inventory aliases count identical items, but objectives 50-52 target fixed traps.
; Seeding future traps lets an early pickup point the player back to an empty container.
Function SeedCurrentMeatTrap(ObjectReference akSender = None)
    If !IsRunning() || !IsStageDone(400) || IsStageDone(430) || NPE_DQ01_FreshMeat == None
        Return
    EndIf
    ObjectReference trapRef
    Int requiredCount
    If IsStageDone(420)
        trapRef = Alias_Container_Meat03.GetReference()
        requiredCount = 3
    ElseIf IsStageDone(410)
        trapRef = Alias_Container_Meat02.GetReference()
        requiredCount = 2
    Else
        trapRef = Alias_Container_Meat01.GetReference()
        requiredCount = 1
    EndIf
    If trapRef == None || (akSender != None && trapRef != akSender)
        Return
    EndIf
    If Game.GetPlayer().GetItemCount(NPE_DQ01_FreshMeat) < requiredCount && trapRef.GetItemCount(NPE_DQ01_FreshMeat) == 0
        trapRef.AddItem(NPE_DQ01_FreshMeat, 1, True)
    EndIf
EndFunction

Function Fragment_Stage_0410_Item_00()
    SetObjectiveCompleted(50)
    SeedCurrentMeatTrap()
    SetObjectiveDisplayed(51, True, True)
EndFunction

; The second trap is the ambush: alias 0 carries DefaultAliasOnDistanceLessThan with
; StageToSet 415, and the quest's own encounter-wave rows hold the "Wolves" wave.
Function Fragment_Stage_0415_Item_00()
    SeedCurrentMeatTrap(Alias_Container_Meat02.GetReference())
    Quest owner = Self as Quest
    If owner as DefaultQuestEncounterWaveScript
        (owner as DefaultQuestEncounterWaveScript).StartEncounterWaveByID("Wolves")
    EndIf
EndFunction

Function Fragment_Stage_0420_Item_00()
    SetObjectiveCompleted(51)
    SeedCurrentMeatTrap()
    SetObjectiveDisplayed(52, True, True)
EndFunction

Function Fragment_Stage_0430_Item_00()
    SetObjectiveCompleted(52)
    If !IsStageDone(600)
        SetStage(600)
    EndIf
EndFunction

Function Fragment_Stage_0500_Item_00()
    PublishTaskTotals()
    SetObjectiveDisplayed(60, True, True)
EndFunction

Function Fragment_Stage_0505_Item_00()
    ; Not earlier: the cave resets when the player arrives, and that empties sacks that were filled from afar.
    StockCultistArtifacts()
    SetObjectiveDisplayed(60, True, True)
EndFunction

; FO76 kept the artifacts on its server: no record or loot list holds one. The alias draws four of the cave's
; eight sacks, and the objective's markers point at those four.
Function StockCultistArtifacts()
    Int index = Alias_Containers_CultistArtifacts.GetCount()
    While index > 0
        index -= 1
        ObjectReference sackRef = Alias_Containers_CultistArtifacts.GetAt(index)
        If sackRef != None && sackRef.GetItemCount(NPE_DQ01_CultistArtifact) == 0
            sackRef.AddItem(NPE_DQ01_CultistArtifact, 1, True)
        EndIf
    EndWhile
EndFunction

Function Fragment_Stage_0510_Item_00()
    SetObjectiveCompleted(60)
    If !IsStageDone(600)
        SetStage(600)
    EndIf
EndFunction

Function Fragment_Stage_0600_Item_00()
    Quest owner = Self as Quest
    If owner as DefaultQuestEncounterWaveScript
        (owner as DefaultQuestEncounterWaveScript).StopEncounterWaveByID("Wolves", True)
    EndIf
    Actor playerRef = Alias_Player.GetActorReference()
    If playerRef != None
        If IsStageDone(430)
            Int meatCount = playerRef.GetItemCount(NPE_DQ01_FreshMeat)
            If meatCount > 3
                meatCount = 3
            EndIf
            If meatCount > 0
                playerRef.RemoveItem(NPE_DQ01_FreshMeat, meatCount, True)
            EndIf
        ElseIf IsStageDone(510)
            Int artifactCount = playerRef.GetItemCount(NPE_DQ01_CultistArtifact)
            If artifactCount > ArtifactsTotal
                artifactCount = ArtifactsTotal
            EndIf
            If artifactCount > 0
                playerRef.RemoveItem(NPE_DQ01_CultistArtifact, artifactCount, True)
            EndIf
        EndIf
    EndIf
    SetObjectiveDisplayed(70, True, True)
EndFunction

; Marked at the hand-in: Lane's return greeting needs one of the three values still at 0.
Function Fragment_Stage_0700_Item_00()
    If IsStageDone(10)
        MarkTaskDone(NPE_DQ01_DidCarePkgTask_AV)
    ElseIf IsStageDone(20)
        MarkTaskDone(NPE_DQ01_DidTrapHarvestTask_AV)
    ElseIf IsStageDone(30)
        MarkTaskDone(NPE_DQ01_DidCultResearchTask_AV)
    EndIf
    SetObjectiveCompleted(70)
    SetStage(9000)
EndFunction

Function Fragment_Stage_9000_Item_00()
    Quest owner = Self as Quest
    If owner as DefaultQuestEncounterWaveScript
        (owner as DefaultQuestEncounterWaveScript).StopAllEncounterWaves(True)
    EndIf
    Stop()
EndFunction

; Objectives 20 and 60 read "(<Global=...Count>/<Global=...Total>)". The shared inventory
; rows publish the counts through ItemCountTextVar, but no binding on this quest sets
; ItemRequiredAmountTextVar, so the totals would read 0. Republished on every run because
; the quest resets each game day.
Function PublishTaskTotals()
    Int carePackageTotal = CarePkgTotal
    If carePackageTotal <= 0
        carePackageTotal = 3
    EndIf
    Int artifactTotal = ArtifactsTotal
    If artifactTotal <= 0
        artifactTotal = 4
    EndIf

    Quest owner = Self as Quest
    If owner as B21:QuestVariables
        (owner as B21:QuestVariables).SetVariable("CarePkgTotal", carePackageTotal as Float)
        (owner as B21:QuestVariables).SetVariable("ArtifactsTotal", artifactTotal as Float)
    EndIf
EndFunction

; FO76 picked today's errand in Lane's dialogue, which the conversion cannot run. Rotate
; through the three tasks using the per-player "did this task" actor values the quest
; already carries, so the next day's run is not the same errand again.
Int Function ChooseDailyTaskStage()
    Actor player = Game.GetPlayer()
    Bool didCarePkg = HasDoneTask(player, NPE_DQ01_DidCarePkgTask_AV)
    Bool didTrapHarvest = HasDoneTask(player, NPE_DQ01_DidTrapHarvestTask_AV)
    Bool didCultResearch = HasDoneTask(player, NPE_DQ01_DidCultResearchTask_AV)
    If didCarePkg && didTrapHarvest && didCultResearch
        ClearTaskHistory(player)
        didCarePkg = False
        didTrapHarvest = False
        didCultResearch = False
    EndIf

    Int roll = Utility.RandomInt(0, 2)
    Int attempts = 0
    While attempts < 3
        Int candidate = (roll + attempts) % 3
        If candidate == 0 && !didCarePkg
            Return 10
        ElseIf candidate == 1 && !didTrapHarvest
            Return 20
        ElseIf candidate == 2 && !didCultResearch
            Return 30
        EndIf
        attempts += 1
    EndWhile
    Return 20
EndFunction

Bool Function HasDoneTask(Actor akPlayer, ActorValue akTaskValue)
    Return akPlayer != None && akTaskValue != None && akPlayer.GetValue(akTaskValue) >= 1.0
EndFunction

Function MarkTaskDone(ActorValue akTaskValue)
    Actor player = Game.GetPlayer()
    If player != None && akTaskValue != None
        player.SetValue(akTaskValue, 1.0)
    EndIf
EndFunction

Function ClearTaskHistory(Actor akPlayer)
    If akPlayer == None
        Return
    EndIf
    If NPE_DQ01_DidCarePkgTask_AV != None
        akPlayer.SetValue(NPE_DQ01_DidCarePkgTask_AV, 0.0)
    EndIf
    If NPE_DQ01_DidTrapHarvestTask_AV != None
        akPlayer.SetValue(NPE_DQ01_DidTrapHarvestTask_AV, 0.0)
    EndIf
    If NPE_DQ01_DidCultResearchTask_AV != None
        akPlayer.SetValue(NPE_DQ01_DidCultResearchTask_AV, 0.0)
    EndIf
EndFunction
