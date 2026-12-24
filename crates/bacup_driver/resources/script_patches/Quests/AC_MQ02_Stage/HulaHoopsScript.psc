Event OnAliasInit()
    OwningQuest = GetOwningQuest()
    PlayerRef = Alias_Player.GetActorReference()
    B21:QuestVariables variables = OwningQuest as B21:QuestVariables
    If variables != None
        variables.SetVariable(TextVar_GrenadesJuggledReq, GrenadesJuggledReq as Float)
    EndIf
EndEvent

Event OnTriggerEnter(ObjectReference akActionRef)
    If OwningQuest == None
        OwningQuest = GetOwningQuest()
    EndIf
    If OwningQuest == None || akActionRef == None || !OwningQuest.IsStageDone(Stage_GrenadeJugglingStarted) || OwningQuest.IsStageDone(Stage_GrenadeJugglingCompleted)
        Return
    EndIf
    If akActionRef.GetBaseObject() != AC_MQ02_Stage_JugglingGrenade_Projectile
        Return
    EndIf
    If AC_MQ02_Stage_AudienceReaction_GrenadeJuggling != None && !AC_MQ02_Stage_AudienceReaction_GrenadeJuggling.IsPlaying()
        AC_MQ02_Stage_AudienceReaction_GrenadeJuggling.Start()
    EndIf
    B21:QuestVariables variables = OwningQuest as B21:QuestVariables
    If variables != None
        GlobalVariable counter = variables.FindVariableGlobal(TextVar_GrenadesJuggled)
        If counter != None && OwningQuest.ModObjectiveGlobal(1.0, counter, -1, GrenadesJuggledReq as Float)
            OwningQuest.SetStage(Stage_GrenadeJugglingCompleted)
        EndIf
    EndIf
EndEvent
