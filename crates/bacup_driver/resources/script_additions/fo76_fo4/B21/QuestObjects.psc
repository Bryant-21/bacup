Scriptname B21:QuestObjects Hidden

; Quest references created or placed InitiallyDisabled stay off in FO4 until a script enables them.
; Refresh() holds the stage window of each one. The stage fragments call it, and so do the shared
; scripts that see a game load, because a save can already be past the stage.
Function Refresh(Quest akQuest) Global
    If akQuest == None || !(akQuest.IsRunning() || akQuest.IsStarting())
        Return
    EndIf
    Int id = akQuest.GetFormID() % 0x1000000
    If id < 0
        id += 0x1000000
    EndIf

    If id == 0x10C1E3 ; TWZ13
        Show(akQuest, 200, 300, 2)
    ElseIf id == 0x18C91A ; SFS02_Play
        Show(akQuest, 500, 510, 15)
        Show(akQuest, 500, 511, 16)
        Show(akQuest, 500, 512, 17)
    ElseIf id == 0x23C7F3 ; TW010
        Show(akQuest, 150, 200, 2)
    ElseIf id == 0x131033 ; SFL02_Track
        Show(akQuest, 1200, 2000, 18)
        Show(akQuest, 1200, 2000, 32)
    ElseIf id == 0x460047 ; P01B_Mini_Random04
        Show(akQuest, 300, 9000, 11)
        PlaceItem(akQuest, 300, 400, 8, 7, 0x46005D)
    ElseIf id == 0x620F7B ; E07B_Invaders
        Show(akQuest, 150, 10000, 2)
    ElseIf id == 0x8ABB19 ; RTSV_SQ01
        Show(akQuest, 100, 3550, 5)
    ElseIf id == 0x3FBBB2 ; W05_MQ_101P
        PlaceItem(akQuest, 805, 1000, 54, 26, 0x3FCB2C, 810)
        PlaceItem(akQuest, 805, 1000, 55, 27, 0x3FCB2C, 820)
        PlaceItem(akQuest, 805, 1000, 56, 28, 0x3FCB2C, 830)
        ActorValue flavor = Game.GetFormFromFile(0x3FE454, "SeventySix.esm") as ActorValue
        If flavor != None
            ; Each bottling has its own pickup and accepts only the player whose choice it matches.
            Show(akQuest, 1610, 1700, 61 + Game.GetPlayer().GetValue(flavor) as Int)
        EndIf
    ElseIf id == 0x3FFACF ; W05_MQ_102P
        Show(akQuest, 300, 900, 75)
    ElseIf id == 0x40C458 ; W05_MQS_204P
        Show(akQuest, 15, 9000, 15)
        Show(akQuest, 15, 9000, 115)
        Show(akQuest, 15, 9000, 116)
        Show(akQuest, 300, 400, 79)
        Show(akQuest, 550, 615, 86)
        Show(akQuest, 550, 625, 87)
        Show(akQuest, 550, 635, 88)
        Show(akQuest, 550, 645, 89)
        Show(akQuest, 550, 655, 90)
    ElseIf id == 0x41CB6D ; W05_MQS_205P
        Show(akQuest, 40, 2100, 15)
        Show(akQuest, 40, 2100, 92)
        Show(akQuest, 40, 2100, 93)
        Show(akQuest, 40, 30, 94)
    ElseIf id == 0x42F31B ; W05_MQR_203P
        Show(akQuest, 2, 10000, 6)
        Show(akQuest, 2, 8110, 8)
        Show(akQuest, 2, 10000, 10)
        Show(akQuest, 2, 10000, 11)
        Show(akQuest, 2, 10000, 12)
        Show(akQuest, 2, 10000, 13)
        Show(akQuest, 2, 10000, 14)
        Show(akQuest, 2, 1800, 66)
        Show(akQuest, 700, 1000, 56)
        Show(akQuest, 1100, 1400, 57)
        Show(akQuest, 1500, 1800, 58)
        Show(akQuest, 1800, 10000, 9)
        Show(akQuest, 1800, 10000, 60)
        Show(akQuest, 8100, 10000, 60)
    ElseIf id == 0x548B7A ; W05_MQR_205P
        Show(akQuest, 1, 9000, 3)
        Show(akQuest, 1, 9000, 4)
        Show(akQuest, 1, 9000, 5)
        Show(akQuest, 1, 9000, 6)
        Show(akQuest, 1, 9000, 7)
    ElseIf id == 0x5A05DE ; COMP_Quest_Outro_Full_Beckett
        Show(akQuest, 600, 800, 3)
    ElseIf id == 0x5D2AFF ; BS01_MQ05_Raiders
        Show(akQuest, 350, 700, 10)
        Show(akQuest, 350, 700, 32)
        Show(akQuest, 350, 700, 33)
        If akQuest.IsStageDone(350) && !akQuest.IsStageDone(655)
            JoinCollection(akQuest, 32, 12)
            JoinCollection(akQuest, 33, 12)
        EndIf
    ElseIf id == 0x5F56C4 ; BS02_MQ02_Missing
        ; The clues are opposite-state children of this marker.
        If akQuest.IsStageDone(700) && !akQuest.IsStageDone(9000)
            SetAliasEnabled(akQuest, 52, False)
        EndIf
        Show(akQuest, 775, 800, 22)
        Show(akQuest, 950, 1000, 24)
    ElseIf id == 0x5F5E1A ; BS02_MQ03_Blue
        RefreshOutOfTheBlue(akQuest)
    ElseIf id == 0x5F3CF5 ; BS02_MQ04_Conscience
        Show(akQuest, 1600, 2100, 48)
    ElseIf id == 0x5FA459 ; BS02_MQ05_Catalyst
        Show(akQuest, 15, 250, 39)
        Show(akQuest, 100, 250, 39)
        Show(akQuest, 500, 1475, 9)
        Show(akQuest, 500, 1475, 10)
        Show(akQuest, 500, 1000, 11)
        Show(akQuest, 500, 1475, 15)
        Show(akQuest, 500, 1475, 16)
        Show(akQuest, 500, 1475, 17)
        Show(akQuest, 1500, 9000, 67)
        Show(akQuest, 1500, 9000, 58)
    ElseIf id == 0x6FCF87 ; AC_SQ05_Regent
        Show(akQuest, 145, 9000, 18)
        Show(akQuest, 155, 165, 22)
        Show(akQuest, 155, 9000, 28)
        Show(akQuest, 175, 9000, 34)
        Show(akQuest, 175, 9000, 35)
    ElseIf id == 0x729CBB ; AC_SQ03_Custodial
        Show(akQuest, 590, 9100, 34)
        Show(akQuest, 590, 9100, 37)
        Show(akQuest, 590, 9100, 39)
    ElseIf id == 0x815C9A ; BURN_SQ02_OutroP1
        Show(akQuest, 20, 9000, 11)
        FollowStage(akQuest, 20, 300, 500)
        FollowStage(akQuest, 40, 1000, 1100)
        FollowStage(akQuest, 50, 1500, 1600)
    EndIf
EndFunction

Function Show(Quest akQuest, Int aiFromStage, Int aiUntilStage, Int aiAlias) Global
    If akQuest.IsStageDone(aiFromStage) && !akQuest.IsStageDone(aiUntilStage)
        SetAliasEnabled(akQuest, aiAlias, True)
    EndIf
EndFunction

Function SetAliasEnabled(Quest akQuest, Int aiAlias, Bool abEnabled) Global
    Alias target = akQuest.GetAlias(aiAlias)
    ; A collection casts to ReferenceAlias too, so it has to be asked for first.
    RefCollectionAlias many = target as RefCollectionAlias
    If many == None
        ReferenceAlias single = target as ReferenceAlias
        If single != None
            SetRefEnabled(single.GetReference(), abEnabled)
        EndIf
        Return
    EndIf
    Int index = 0
    While index < many.GetCount()
        SetRefEnabled(many.GetAt(index), abEnabled)
        index += 1
    EndWhile
EndFunction

Function SetRefEnabled(ObjectReference akRef, Bool abEnabled) Global
    ; An item the player carries is no longer in the world to switch.
    If akRef == None || akRef.IsDisabled() != abEnabled || akRef.GetContainer() != None
        Return
    EndIf
    If !abEnabled
        akRef.Disable()
        Return
    EndIf
    Actor actorRef = akRef as Actor
    If actorRef != None && actorRef.IsDead()
        Return
    EndIf
    akRef.Enable()
    If actorRef != None
        actorRef.EvaluatePackage()
    EndIf
EndFunction

Function JoinCollection(Quest akQuest, Int aiAlias, Int aiCollection) Global
    ReferenceAlias member = akQuest.GetAlias(aiAlias) as ReferenceAlias
    RefCollectionAlias collection = akQuest.GetAlias(aiCollection) as RefCollectionAlias
    If member == None || collection == None || member.GetReference() == None
        Return
    EndIf
    If collection.Find(member.GetReference()) < 0
        collection.AddRef(member.GetReference())
    EndIf
EndFunction

; Fills an empty quest item alias with a new item, inside the target reference if that is a container.
Function PlaceItem(Quest akQuest, Int aiFromStage, Int aiUntilStage, Int aiAlias, Int aiTarget, Int aiBaseID, Int aiTakenStage = -1) Global
    If !akQuest.IsStageDone(aiFromStage) || akQuest.IsStageDone(aiUntilStage) || (aiTakenStage >= 0 && akQuest.IsStageDone(aiTakenStage))
        Return
    EndIf
    ReferenceAlias item = akQuest.GetAlias(aiAlias) as ReferenceAlias
    ReferenceAlias target = akQuest.GetAlias(aiTarget) as ReferenceAlias
    Form itemBase = Game.GetFormFromFile(aiBaseID, "SeventySix.esm")
    If item == None || item.GetReference() != None || target == None || target.GetReference() == None || itemBase == None
        Return
    EndIf
    ObjectReference targetRef = target.GetReference()
    ObjectReference itemRef = targetRef.PlaceAtMe(itemBase, 1, True)
    If itemRef == None
        Return
    EndIf
    item.ForceRefTo(itemRef)
    If (targetRef.GetBaseObject() as Container) != None
        targetRef.AddItem(itemRef, 1, True)
    EndIf
EndFunction

Function FollowStage(Quest akQuest, Int aiStage, Int aiNextStage, Int aiUntilStage) Global
    If akQuest.IsStageDone(aiStage) && !akQuest.IsStageDone(aiNextStage) && !akQuest.IsStageDone(aiUntilStage)
        akQuest.SetStage(aiNextStage)
    EndIf
EndFunction

; Rahmani and Aries each stand in two places and switch themselves by these player values on every load,
; so the values have to follow the stages too.
Function RefreshOutOfTheBlue(Quest akQuest) Global
    Float place = 0.0
    If akQuest.IsStageDone(9999)
        place = 0.0
    ElseIf akQuest.IsStageDone(300)
        place = 2.0
    ElseIf akQuest.IsStageDone(120)
        place = 1.0
    EndIf
    Actor playerRef = Game.GetPlayer()
    ActorValue ariesPlace = Game.GetFormFromFile(0x6083F1, "SeventySix.esm") as ActorValue
    ActorValue rahmaniPlace = Game.GetFormFromFile(0x6083F2, "SeventySix.esm") as ActorValue
    If ariesPlace != None && rahmaniPlace != None
        playerRef.SetValue(ariesPlace, place)
        playerRef.SetValue(rahmaniPlace, place)
    EndIf
    Show(akQuest, 120, 300, 103)
    Show(akQuest, 120, 300, 105)
    Show(akQuest, 300, 9999, 104)
    Show(akQuest, 300, 9999, 106)
    Show(akQuest, 300, 421, 125)
    Show(akQuest, 300, 423, 126)
    Show(akQuest, 570, 611, 139)
    Show(akQuest, 570, 612, 141)
    Show(akQuest, 570, 613, 142)
EndFunction
