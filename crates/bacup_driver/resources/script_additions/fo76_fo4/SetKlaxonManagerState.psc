Scriptname SetKlaxonManagerState extends ObjectReference

Int Property KlaxonState Auto mandatory

Event OnActivate(ObjectReference akActionRef)
    KlaxonManagerScript manager = GetLinkedRef() as KlaxonManagerScript
    If manager != None && manager.KlaxonState != KlaxonState
        manager.KlaxonState = KlaxonState
        manager.NotifyKlaxonStateChanged()
    EndIf
EndEvent
