Function AdvanceYouFirstCounter(Int aiCompletedReply)
    If !IsRunning() || IsStageDone(709) || bProcessingIncrement
        Return
    EndIf
    bProcessingIncrement = True
    If iYouFirstCount <= aiCompletedReply
        iYouFirstCount = aiCompletedReply + 1
    EndIf
    bProcessingIncrement = False
EndFunction

Function TrackCampSign(ObjectReference signRef)
    If !IsRunning() || IsCompleted() || IsStageDone(iFirstEncSpawnedStage) || IsStageDone(2000)
        Return
    EndIf
    ; Old saves can load beside an already-built sign with both aliases empty.
    If !signRef && IsStageDone(iSignConnectedFirstTime)
        signRef = Game.FindClosestReferenceOfTypeFromRef(W05_002_Radical_WorkshopCraneRadioTransmitter, Game.GetPlayer(), 2000.0)
    EndIf
    If !signRef || signRef.IsDeleted() || signRef.IsDisabled() || signRef.GetBaseObject() != W05_002_Radical_WorkshopCraneRadioTransmitter
        Return
    EndIf
    If SpawnedSign.GetReference() != signRef
        SpawnedSign.ForceRefTo(signRef)
    EndIf
    ; The workshop link may not exist until FO4 finishes processing placement.
    Keyword workshopItem = Game.GetFormFromFile(0x054BA6, "Fallout4.esm") as Keyword
    ObjectReference campRef = signRef.GetLinkedRef(workshopItem)
    If campRef == None
        campRef = signRef
    EndIf
    If CAMPObj.GetReference() != campRef
        CAMPObj.ForceRefTo(campRef)
    EndIf
    If IsObjectiveDisplayed(iRepairTransmitter)
        SetObjectiveCompleted(iRepairTransmitter)
    EndIf
    If IsStageDone(iSignTransmissionComplete)
        StartTimer(1.0, iFirstEncTimerID)
    EndIf
EndFunction

Event OnDistanceLessThan(ObjectReference akObj1, ObjectReference akObj2, Float afDistance)
    StartTimer(1.0, iFirstEncTimerID)
EndEvent

ObjectReference Function GetCampEncounterMarker()
    ObjectReference markerRef = SpawnedSign.GetReference()
    If markerRef == None
        markerRef = CAMPObj.GetReference()
    EndIf
    If markerRef == None && IsStageDone(iFirstEncSpawnedStage)
        ; Older saves could reach the second encounter without any camp aliases.
        markerRef = owningPlayer.GetReference()
    EndIf
    Return markerRef
EndFunction

Actor Function SpawnEncounterActor(Form actorToSpawn)
    ObjectReference markerRef = GetCampEncounterMarker()
    If markerRef && actorToSpawn
        Return markerRef.PlaceAtMe(actorToSpawn, 1, True, False, False) as Actor
    EndIf
    Return None
EndFunction

Function SpawnFirstEncounter()
    If !IsRunning() || IsCompleted() || !IsStageDone(iSignTransmissionComplete) || IsStageDone(iFirstEncSpawnedStage) || IsStageDone(iGangersSpawnedStage) || IsStageDone(2000)
        Return
    EndIf
    ObjectReference playerRef = owningPlayer.GetReference()
    ObjectReference signRef = SpawnedSign.GetReference()
    ; Alias 8's player greeting (501) has a 2000-unit range. Its other distance script targets marker 56.
    Float greetingRange = 2000.0
    If !playerRef || !signRef || signRef.IsDisabled() || signRef.IsDeleted()
        Return
    EndIf
    If !signRef.Is3DLoaded() || playerRef.GetWorldSpace() != signRef.GetWorldSpace() || playerRef.GetDistance(signRef) > greetingRange
        RegisterForDistanceLessThanEvent(playerRef, signRef, greetingRange)
        Return
    EndIf
    If !IsStageDone(iPlayerApproachedCAMP)
        SetStage(iPlayerApproachedCAMP)
    EndIf
    ; Both encounter packages target this temporary marker, initially at Gorge Junkyard.
    ObjectReference travelMarker = NPCMarker01.GetReference()
    If travelMarker
        travelMarker.MoveTo(signRef)
    EndIf
    If !IsRunning() || IsCompleted() || SpawnedSign.GetReference() != signRef || signRef.IsDisabled() || signRef.IsDeleted()
        Return
    EndIf
    Form visitorBase = None
    If FirstEncLists && FirstEncLists.Length > 0 && FirstEncLists[0] && FirstEncLists[0].GetSize() > 0
        visitorBase = FirstEncLists[0].GetAt(0)
    EndIf
    If visitorBase == None
        visitorBase = W05_MQ_002_Radical_RadicalGanger01
    EndIf
    Actor visitorRef = FirstEncNPC.GetActorReference()
    If !visitorRef
        visitorRef = SpawnEncounterActor(visitorBase)
        If !visitorRef
            StartTimer(1.0, iFirstEncTimerID)
            Return
        EndIf
        FirstEncNPC.ForceRefTo(visitorRef)
    EndIf
    visitorRef.EvaluatePackage()
    If !IsStageDone(iFirstEncSpawnedStage)
        SetStage(iFirstEncSpawnedStage)
    EndIf
    If !IsStageDone(498)
        SetStage(498)
    EndIf
EndFunction

Function SpawnSecondEncounter()
    If bSecondEncOnce || !IsRunning() || IsStageDone(799) || IsStageDone(2000)
        Return
    EndIf
    bSecondEncOnce = True
    Actor ganger01 = RadGanger01.GetActorReference()
    Actor ganger02 = RadGanger02.GetActorReference()
    If ganger01 == None && !IsStageDone(765)
        ganger01 = SpawnEncounterActor(W05_MQ_002_Radical_RadicalGanger01)
        If ganger01
            RadGanger01.ForceRefTo(ganger01)
            RadGanger01QGhosted.ForceRefTo(ganger01)
        EndIf
    EndIf
    If ganger02 == None && !IsStageDone(766)
        ganger02 = SpawnEncounterActor(W05_MQ_002_Radical_RadicalGanger02)
        If ganger02
            RadGanger02.ForceRefTo(ganger02)
            RadGanger02QGhosted.ForceRefTo(ganger02)
        EndIf
    EndIf
    If (!ganger01 && !IsStageDone(765)) || (!ganger02 && !IsStageDone(766))
        bSecondEncOnce = False
        StartTimer(Utility.RandomInt(iSecondEncTimerLengthMinRestart, iSecondEncTimerLengthMaxRestart), iSecondEncTimerID)
        Return
    EndIf
    If ganger01
        ganger01.EvaluatePackage()
    EndIf
    If ganger02
        ganger02.EvaluatePackage()
    EndIf
    If !IsStageDone(iGangersSceneTriggeredStage)
        SetStage(iGangersSceneTriggeredStage)
    EndIf
EndFunction

Function TryStartMuscleQuest()
    Quest muscleQuest = Game.GetFormFromFile(0x0041A39D, "SeventySix.esm") as Quest
    If muscleQuest == None || muscleQuest.IsRunning() || muscleQuest.IsCompleted()
        Return
    EndIf

    Actor playerRef = owningPlayer.GetActorReference()
    If playerRef == None || playerRef.IsInScene()
        StartTimer(1.0, 8950)
        Return
    EndIf

    Keyword startKeyword = Game.GetFormFromFile(0x0041A340, "SeventySix.esm") as Keyword
    If startKeyword != None
        startKeyword.SendStoryEventAndWait(None, playerRef, playerRef)
    EndIf
    If muscleQuest.IsRunning() || muscleQuest.IsCompleted()
        Return
    EndIf

    StartTimer(1.0, 8950)
EndFunction

Event OnQuestInit()
    bProcessing = False
    bProcessingIncrement = False
    bSecondEncOnce = False
    If GetCurrentStageID() == iFirstTimeSceneStage && !IsStageDone(103) && !IsStageDone(105)
        StartTimer(0.5, 2103)
    EndIf
EndEvent

Event OnStageSet(int auiStageID, int auiItemID)
    If auiStageID == iFirstTimeSceneStage
        StartTimer(0.5, 2103)
    ElseIf auiStageID == 103 || auiStageID == 105
        ; 103/105 are the post-intro checkpoints the 2103 timer lands on once the
        ; player leaves the Duchess scene, but FO76 drove everything past them from
        ; server-stripped fragments, so 110/125/150 have no remaining trigger and
        ; the quest parks on objective 100. Stage 110 puts the sign plans in the
        ; player's pack (objective 110 reads them from inventory) and 150 closes
        ; objective 100; without both, obj 110 would display with nothing to read.
        If !IsStageDone(110)
            SetStage(110)
        EndIf
        If !IsStageDone(125)
            SetStage(125)
        EndIf
        If !IsStageDone(150)
            SetStage(150)
        EndIf
    ElseIf auiStageID == iSignTransmissionComplete
        StartTimer(1.0, iFirstEncTimerID)
    ElseIf auiStageID == iFirstEncSpawnedStage && !IsStageDone(iGangersSpawnedStage)
        ; The gangers follow the treasure hunter on their own clock; without this
        ; only killing the hunter (525) ever reached stage 600.
        StartTimer(Utility.RandomInt(iSecondEncTimerLengthMin, iSecondEncTimerLengthMax), iSecondEncTimerID)
    ElseIf (auiStageID == 505 || auiStageID == 510) && !IsStageDone(iGangersSpawnedStage)
        ; The treasure hunter is done talking (stage 515's note: start the second encounter now).
        StartTimer(Utility.RandomInt(iSecondEncTimerLengthMinRestart, iSecondEncTimerLengthMaxRestart), iSecondEncTimerID)
    ElseIf auiStageID == iGangersSpawnedStage
        SpawnSecondEncounter()
    ElseIf auiStageID == 745 && !IsStageDone(iRadGangersPlayerEnemyStage)
        StartTimer(iPlayerEnemyTimerLength, iPlayerEnemyTimerID)
    ElseIf auiStageID == iRadGangersPlayerEnemyStage
        StartTimer(1.0, 746)
    ElseIf auiStageID == 1575
        StartTimer(1.0, 1575)
    ElseIf auiStageID == 8950
        TryStartMuscleQuest()
    EndIf
EndEvent

Event OnTimer(int aiTimerID)
    If aiTimerID == 2103
        Actor playerRef = owningPlayer.GetActorReference()
        If playerRef && playerRef.IsInScene()
            StartTimer(0.5, 2103)
        ElseIf !IsStageDone(103) && !IsStageDone(105)
            SetStage(103)
        EndIf
    ElseIf aiTimerID == iFirstEncTimerID && !bProcessing
        bProcessing = True
        SpawnFirstEncounter()
        bProcessing = False
    ElseIf aiTimerID == iSecondEncTimerID
        Actor waitingPlayer = owningPlayer.GetActorReference()
        If IsStageDone(iGangersSpawnedStage)
            SpawnSecondEncounter()
        ElseIf waitingPlayer && waitingPlayer.IsInScene()
            StartTimer(Utility.RandomInt(iSecondEncTimerLengthMinRestart, iSecondEncTimerLengthMaxRestart), iSecondEncTimerID)
        Else
            SetStage(iGangersSpawnedStage)
        EndIf
    ElseIf aiTimerID == iPlayerEnemyTimerID && !IsStageDone(iRadGangersPlayerEnemyStage)
        SetStage(iRadGangersPlayerEnemyStage)
    ElseIf aiTimerID == 746
        Actor ganger01 = RadGanger01.GetActorReference()
        Actor ganger02 = RadGanger02.GetActorReference()
        If ganger01 && ganger01.IsDead() && !IsStageDone(765)
            SetStage(765)
        EndIf
        If ganger02 && ganger02.IsDead() && !IsStageDone(766)
            SetStage(766)
        EndIf
        If IsStageDone(765) && IsStageDone(766)
            If !IsStageDone(799)
                SetStage(799)
            EndIf
        ElseIf IsStageDone(iRadGangersPlayerEnemyStage)
            StartTimer(1.0, 746)
        EndIf
    ElseIf aiTimerID == 1575
        ReferenceAlias roperAlias = GetAlias(17) as ReferenceAlias
        Actor roperRef = None
        If roperAlias
            roperRef = roperAlias.GetActorReference()
        EndIf
        If roperRef && roperRef.IsDead()
            If !IsStageDone(1600)
                SetStage(1600)
            EndIf
        ElseIf IsRunning() && IsStageDone(1575) && !IsStageDone(1600) && !IsStageDone(2000)
            StartTimer(1.0, 1575)
        EndIf
    ElseIf aiTimerID == 8950
        TryStartMuscleQuest()
    EndIf
EndEvent
