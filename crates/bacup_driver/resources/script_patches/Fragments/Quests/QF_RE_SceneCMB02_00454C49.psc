Function Fragment_Stage_0020_Item_00()
    If IsStageDone(30) || IsStageDone(40) || IsStageDone(45) || IsStageDone(50)
        Return
    EndIf
    Alias_Sheepsquatch.TryToEnable()
    Alias_Howl.TryToEnable()
    If HowlScene != None && !HowlScene.IsPlaying()
        HowlScene.Start()
    EndIf
EndFunction

Function Fragment_Stage_0045_Item_00()
    If !IsStageDone(20) || IsStageDone(40) || IsStageDone(50)
        Return
    EndIf
    Actor herder = Alias_HandyHerder.GetActorReference()
    If herder == None || herder.IsDead() || IsStageDone(30)
        SetStage(40)
        Return
    EndIf
    Int index = 19
    While index <= 21
        ReferenceAlias cattleAlias = GetAlias(index) as ReferenceAlias
        If cattleAlias != None
            Actor brahmin = cattleAlias.GetActorReference()
            If brahmin != None && !brahmin.IsDead()
                SetStage(50)
                Return
            EndIf
        EndIf
        index += 1
    EndWhile
    SetStage(40)
EndFunction

Function Fragment_Stage_1000_Item_00()
    RETriggerScript triggerScript = Alias_TRIGGER.GetReference() as RETriggerScript
    If triggerScript != None
        triggerScript.ReArmTrigger()
    EndIf
EndFunction
