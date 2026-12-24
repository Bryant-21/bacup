Event OnActivate(ObjectReference akActionRef)
    Actor player = CurrentPlayer.GetActorRef()
    if player == None || akActionRef != player
        return
    endif

    Quest owningQuest = GetOwningQuest()
    if owningQuest == None || owningQuest.IsStageDone(StageToSet)
        return
    endif

    int selectedBrain = MessageToShow.Show()
    Actor selectedRobot = None
    if selectedBrain == 1
        selectedRobot = DoctorDias.GetActorRef()
    elseif selectedBrain == 2
        selectedRobot = GregGoldstein.GetActorRef()
    elseif selectedBrain == 3
        selectedRobot = Gina.GetActorRef()
    endif
    if selectedRobot == None || owningQuest.IsStageDone(StageToSet)
        return
    endif

    player.SetValue(W05_MQS_203P_ChoseDias, 0.0)
    player.SetValue(W05_MQS_203P_ChoseGreg, 0.0)
    player.SetValue(W05_MQS_203P_ChoseGina, 0.0)
    if selectedBrain == 1
        player.SetValue(W05_MQS_203P_ChoseDias, 1.0)
    elseif selectedBrain == 2
        player.SetValue(W05_MQS_203P_ChoseGreg, 1.0)
    else
        player.SetValue(W05_MQS_203P_ChoseGina, 1.0)
    endif
    if owningQuest.SetStage(StageToSet) && owningQuest.IsObjectiveCompleted(100)
        ObjectReference broken = BrokenRobobrain.GetReference()
        if broken != None
            broken.Disable()
        endif
        selectedRobot.Enable()
        selectedRobot.EvaluatePackage()
    endif
EndEvent
