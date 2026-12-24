; RE_SceneTS07 bandit Handy hold-up. While held up (100, before the bag stage 300) an item the player drops is
; gathered into a FO76-style brown bag (BrownBagContainer) at the player's feet, filling BrownBag and setting 300;
; the robot tells them to scram and takes the bag once they leave (400).
Event OnAliasInit()
    RemoveAllInventoryEventFilters()
    AddInventoryEventFilter(None)
EndEvent

Event OnItemRemoved(Form akBaseItem, Int aiItemCount, ObjectReference akItemReference, ObjectReference akDestContainer)
    Quest owner = GetOwningQuest()
    If akDestContainer != None || akItemReference == None || owner == None || !owner.IsRunning() || !owner.IsStageDone(100) || owner.IsStageDone(300) || owner.IsStageDone(200)
        Return
    EndIf
    Actor player = GetActorReference()
    If player == None || BrownBagContainer == None || BrownBag == None
        Return
    EndIf
    ObjectReference bag = BrownBag.GetReference()
    If bag == None
        bag = player.PlaceAtMe(BrownBagContainer)
        If bag == None
            Return
        EndIf
        BrownBag.ForceRefTo(bag)
        If BrownBag.GetReference() != bag
            bag.Delete()
            Return
        EndIf
    EndIf
    Int priorCount = bag.GetItemCount(akBaseItem)
    bag.AddItem(akItemReference)
    If bag.GetItemCount(akBaseItem) > priorCount && !owner.IsStageDone(200) && !owner.IsStageDone(300)
        owner.SetStage(300)
    EndIf
EndEvent
