; The FO76 alias script is empty; the server reported the craft. In single player
; a weapon that arrives from no container while the crafting list is open came from
; a workbench. That list is not menu mode, but a terminal that hands out a reward is.
Event OnAliasInit()
    WatchCraftingList()
EndEvent

Event OnPlayerLoadGame()
    WatchCraftingList()
EndEvent

Function WatchCraftingList()
    RemoveAllInventoryEventFilters()
    RegisterForMenuOpenCloseEvent("CookingMenu")
EndFunction

Event OnMenuOpenCloseEvent(String asMenuName, Bool abOpening)
    If abOpening
        AddInventoryEventFilter(None)
    Else
        RemoveAllInventoryEventFilters()
    EndIf
EndEvent

Event OnItemAdded(Form akBaseItem, Int aiItemCount, ObjectReference akItemReference, ObjectReference akSourceContainer)
    If akSourceContainer != None || !(akBaseItem is Weapon)
        Return
    EndIf
    Quest owningQuest = GetOwningQuest()
    If owningQuest && owningQuest.IsStageDone(10) && !owningQuest.IsStageDone(20)
        owningQuest.SetStage(20)
    EndIf
EndEvent
