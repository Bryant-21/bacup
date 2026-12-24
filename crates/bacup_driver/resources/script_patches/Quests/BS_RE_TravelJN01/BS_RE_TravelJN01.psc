Event OnQuestInit()
    REScript encounter = (Self as Quest) as REScript
    ReferenceAlias bullock = GetAlias(21) as ReferenceAlias
    If encounter && bullock && encounter.registeredAliasCount == 0 && (bullock as REAliasScript) == None
        encounter.RegisterAlias(bullock)
    EndIf
EndEvent
