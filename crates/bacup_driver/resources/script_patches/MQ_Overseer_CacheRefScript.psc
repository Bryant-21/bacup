Event OnLoad()
    RequestOverseerQuestStart()
    StockCacheHolotape()
    PrepareQuestObjects()
EndEvent

Event OnActivate(ObjectReference akActionRef)
    If akActionRef != Game.GetPlayer()
        Return
    EndIf

    If CacheQuest != None && !CacheQuest.IsRunning() && !CacheQuest.IsCompleted()
        CacheQuest.Start()
    EndIf
    RequestOverseerQuestStart()
    StockCacheHolotape()
    PrepareQuestObjects()
    If CacheQuest != None && CacheQuest.IsRunning() && !CacheQuest.IsStageDone(9999)
        CacheQuest.SetStage(9999)
    EndIf
EndEvent

; The cache's own log is not in its loot list for a first visit: that entry rolls only once
; MQ_Overseer has been completed (GetNumTimesCompletedQuest >= 1, the revisit branch). FO76 stocked
; it per player (Server76 MQ_Overseer_CacheRefScript.StockCacheForFirstOpen); First Contact and
; Final Departure send the player to these caches for their logs.
Function StockCacheHolotape()
    If CacheQuest == None
        Return
    EndIf
    Holotape holotapeBase = Game.GetFormFromFile(CacheHolotapeId(), "SeventySix.esm") as Holotape
    If holotapeBase != None && GetItemCount(holotapeBase) == 0 && Game.GetPlayer().GetItemCount(holotapeBase) == 0
        AddItem(holotapeBase, 1, true)
    EndIf
EndFunction

Int Function CacheHolotapeId()
    If IsCacheQuest(0x003D7F54)
        Return 0x001389EC
    ElseIf IsCacheQuest(0x003D7F55)
        Return 0x004E49FD
    ElseIf IsCacheQuest(0x003D7F56)
        Return 0x004E49F8
    ElseIf IsCacheQuest(0x003D7775)
        Return 0x004EC62C
    ElseIf IsCacheQuest(0x003D7F57)
        Return 0x004EC62E
    ElseIf IsCacheQuest(0x003D7F58)
        Return 0x004EC62D
    ElseIf IsCacheQuest(0x003D7F59)
        Return 0x004E49FC
    ElseIf IsCacheQuest(0x003D7F5A)
        Return 0x004EC630
    ElseIf IsCacheQuest(0x003D7F5B)
        Return 0x004E49F9
    ElseIf IsCacheQuest(0x003D7F5C)
        Return 0x004E49F4
    ElseIf IsCacheQuest(0x003D7F5D)
        Return 0x004EC62F
    ElseIf IsCacheQuest(0x003D7F5E)
        Return 0x004E49FB
    ElseIf IsCacheQuest(0x003D7F5F)
        Return 0x004E49F7
    ElseIf IsCacheQuest(0x003D7F60)
        Return 0x00528081
    ElseIf IsCacheQuest(0x003D7F61)
        Return 0x00528086
    EndIf
    Return 0
EndFunction

Bool Function IsCacheQuest(Int aiQuestId)
    Return CacheQuest == Game.GetFormFromFile(aiQuestId, "SeventySix.esm")
EndFunction

; MQ_Overseer is event-scoped, so it can only be started through its Story
; Manager node. Fallout 76 fired that event from a Player Connect quest that has
; no Fallout 4 equivalent, so an Overseer cache does it instead.
Function RequestOverseerQuestStart()
    Quest overseerQuest = Game.GetFormFromFile(0x004E49D9, "SeventySix.esm") as Quest
    If overseerQuest == None || overseerQuest.IsRunning() || overseerQuest.IsCompleted()
        Return
    EndIf

    Keyword startKeyword = Game.GetFormFromFile(0x004E49E5, "SeventySix.esm") as Keyword
    If startKeyword != None
        startKeyword.SendStoryEventAndWait()
    EndIf
EndFunction

Function PrepareQuestObjects()
    Quest overseerQuest = Game.GetFormFromFile(0x004E49D9, "SeventySix.esm") as Quest
    If overseerQuest == None || !overseerQuest.IsRunning()
        Return
    EndIf

    PrepareQuestObject(overseerQuest, 0x004E49F6, 56)
    PrepareQuestObject(overseerQuest, 0x001389EC, 72)
    PrepareQuestObject(overseerQuest, 0x004E49FD, 57)
    PrepareQuestObject(overseerQuest, 0x004E49F8, 58)
    PrepareQuestObject(overseerQuest, 0x004EC62C, 59)
    PrepareQuestObject(overseerQuest, 0x004EC62E, 60)
    PrepareQuestObject(overseerQuest, 0x004EC62D, 61)
    PrepareQuestObject(overseerQuest, 0x004E49FC, 62)
    PrepareQuestObject(overseerQuest, 0x004EC630, 63)
    PrepareQuestObject(overseerQuest, 0x004E49F9, 64)
    PrepareQuestObject(overseerQuest, 0x004E49F4, 65)
    PrepareQuestObject(overseerQuest, 0x004EC62F, 66)
    PrepareQuestObject(overseerQuest, 0x003D1138, 74)
    PrepareQuestObject(overseerQuest, 0x004E49FB, 67)
    PrepareQuestObject(overseerQuest, 0x004E49F7, 68)
    PrepareQuestObject(overseerQuest, 0x004E49F3, 69)
    PrepareQuestObject(overseerQuest, 0x00528081, 70)
    PrepareQuestObject(overseerQuest, 0x00528086, 71)
EndFunction

Function PrepareQuestObject(Quest overseerQuest, Int holotapeFormId, Int aliasId)
    Holotape holotapeBase = Game.GetFormFromFile(holotapeFormId, "SeventySix.esm") as Holotape
    If holotapeBase == None || GetItemCount(holotapeBase) == 0
        Return
    EndIf

    ReferenceAlias questObjectAlias = overseerQuest.GetAlias(aliasId) as ReferenceAlias
    If questObjectAlias == None || questObjectAlias.GetReference() != None
        Return
    EndIf

    ObjectReference itemReference = PlaceAtMe(holotapeBase, 1, false, true, false)
    If itemReference == None
        Return
    EndIf
    itemReference.Enable()

    RemoveItem(holotapeBase, 1, true)
    questObjectAlias.ForceRefTo(itemReference)
    AddItem(itemReference, 1, true)
EndFunction
