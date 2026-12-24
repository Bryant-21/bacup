; Added hook, not a restored FO76 body: this alias is Wayward's owningPlayer, the only Wayward
; script the engine calls on load, so saves already parked at 625 get the Duchess handoff guards.
Event OnPlayerLoadGame()
    W05_001P_Wayward_QuestScript wayward = GetOwningQuest() as W05_001P_Wayward_QuestScript
    If wayward && wayward.IsRunning()
        wayward.RunDuchessHandoffGuards()
    EndIf
EndEvent
