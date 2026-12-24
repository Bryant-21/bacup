Event OnAliasInit()
    OwningQuest = GetOwningQuest()
    B21:QuestVariables variables = OwningQuest as B21:QuestVariables
    If variables != None
        variables.SetVariable(TextVar_PiesThrownReq, PiesThrownReq as Float)
    EndIf
    RegisterForHitEvent(Self, Game.GetPlayer(), Weap_ThrowingPie)
EndEvent

Event OnHit(ObjectReference akTarget, ObjectReference akAggressor, Form akSource, Projectile akProjectile, Bool abPowerAttack, Bool abSneakAttack, Bool abBashAttack, Bool abHitBlocked, String apMaterial)
    If OwningQuest == None
        OwningQuest = GetOwningQuest()
    EndIf
    If OwningQuest == None || OwningQuest.IsStageDone(Stage_PieThrowingCompleted)
        Return
    EndIf
    RegisterForHitEvent(Self, Game.GetPlayer(), Weap_ThrowingPie)
    If !OwningQuest.IsStageDone(Stage_PieThrowingStarted) || akAggressor != Game.GetPlayer() || akSource != Weap_ThrowingPie
        Return
    EndIf
    Actor clown = akTarget as Actor
    Scene reaction = Scene_HitByPie_Male
    If clown != None && clown.GetActorBase().GetSex() == 1
        reaction = Scene_HitByPie_Female
    EndIf
    If reaction != None && !reaction.IsPlaying()
        reaction.Start()
    EndIf
    If AC_MQ02_Stage_AudienceReaction_PieThrowing != None && !AC_MQ02_Stage_AudienceReaction_PieThrowing.IsPlaying()
        AC_MQ02_Stage_AudienceReaction_PieThrowing.Start()
    EndIf
    B21:QuestVariables variables = OwningQuest as B21:QuestVariables
    If variables != None
        GlobalVariable counter = variables.FindVariableGlobal(TextVar_PiesThrown)
        If counter != None && OwningQuest.ModObjectiveGlobal(1.0, counter, -1, PiesThrownReq as Float)
            UnregisterForHitEvent(Self, Game.GetPlayer(), Weap_ThrowingPie)
            OwningQuest.SetStage(Stage_PieThrowingCompleted)
        EndIf
    EndIf
EndEvent
