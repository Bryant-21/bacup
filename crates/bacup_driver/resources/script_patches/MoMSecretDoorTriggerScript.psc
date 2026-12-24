Event OnActivate(ObjectReference akActionRef)
    TryOpenSecretDoor(akActionRef)
EndEvent

Event OnTriggerEnter(ObjectReference akActionRef)
    TryOpenSecretDoor(akActionRef)
EndEvent

Function TryOpenSecretDoor(ObjectReference akActionRef)
    If lock_SecretDoor || openState != CONST_OpenState_CLOSED
        Return
    EndIf

    Actor actionActor = akActionRef as Actor
    If actionActor == None || actionActor != Game.GetPlayer() || MoMVeilItemKeyword == None || !actionActor.WornHasKeyword(MoMVeilItemKeyword) || MoMMaster == None || !MoMMaster.IsRunning()
        Return
    EndIf

    lock_SecretDoor = True

    If OpenDelay > 0
        StartTimer(OpenDelay, 1)
    Else
        OpenSecretDoor()
    EndIf
EndFunction

Event OnTimer(Int aiTimerID)
    If aiTimerID == 1 && lock_SecretDoor
        OpenSecretDoor()
    ElseIf aiTimerID == 2
        ObjectReference linkedDoor = GetLinkedRef()
        If linkedDoor != None
            SetLinkedScreenOpen(linkedDoor, False)
        EndIf
        openState = CONST_OpenState_CLOSED
        isSecretDoorTimerRunning = False
    EndIf
EndEvent

Function OpenSecretDoor()
    ObjectReference linkedDoor = GetLinkedRef()
    If linkedDoor == None || MoMMaster == None || !MoMMaster.IsRunning() || MoMVeilItemKeyword == None || !Game.GetPlayer().WornHasKeyword(MoMVeilItemKeyword)
        openState = CONST_OpenState_CLOSED
        lock_SecretDoor = False
        Return
    EndIf
    SetLinkedScreenOpen(linkedDoor, True)
    RecordSecretDoorDiscovery()
    openState = CONST_OpenState_OPEN
    lock_SecretDoor = False

    If CloseDelay > 0
        StartTimer(CloseDelay, 2)
        isSecretDoorTimerRunning = True
        openState = CONST_OpenState_CLOSING
    EndIf
EndFunction

Function SetLinkedScreenOpen(ObjectReference akScreen, Bool abOpen)
    B21TwoStateActivator76 screen = akScreen as B21TwoStateActivator76
    If screen != None
        screen.SetOpen(abOpen)
    Else
        akScreen.SetOpen(abOpen)
    EndIf
EndFunction

Function RecordSecretDoorDiscovery()
    MoMMasterQuestScript master = MoMMaster as MoMMasterQuestScript
    If master == None || !master.IsRunning() || master.MoMQuestList == None || master.MoMQuestList.Length < 2
        Return
    EndIf
    Quest intro = master.MoMQuestList[1].MoMQuest
    If intro != None && intro.IsRunning() && !intro.IsCompleted() && intro.IsStageDone(master.CONST_MoM00_ReadStudyTerminal) && !intro.IsStageDone(master.CONST_MoM00_FoundSecretDoor)
        intro.SetStage(master.CONST_MoM00_FoundSecretDoor)
    EndIf
EndFunction
