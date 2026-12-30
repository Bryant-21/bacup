; GHL00 confrontation triggers (Asher at the ghoul camp, Madeline at Emmett): re-entering the trigger restarts the
; confrontation scene if it stopped before its TurnOffStage. Without a PrereqStage the scene must already have been
; started by the trigger's own DefaultAliasOnTriggerEnter stage.
Event OnTriggerEnter(ObjectReference akActionRef)
    If akActionRef != Game.GetPlayer()
        Return
    EndIf
    Scene confrontation = SceneToStart
    If confrontation == None
        ; Saves from plugins without the header's scene list keep this property empty.
        If TurnOffStage == 405
            confrontation = Game.GetFormFromFile(0x00797EF2, "SeventySix.esm") as Scene
        ElseIf TurnOffStage == 955
            confrontation = Game.GetFormFromFile(0x007980A8, "SeventySix.esm") as Scene
        EndIf
    EndIf
    If confrontation == None || confrontation.IsPlaying()
        Return
    EndIf
    Quest owner = GetOwningQuest()
    Int prereq = PrereqStage
    If prereq < 0
        DefaultAliasOnTriggerEnter stageTrigger = (Self as ReferenceAlias) as DefaultAliasOnTriggerEnter
        If stageTrigger != None
            prereq = stageTrigger.StageToSet
        EndIf
    EndIf
    If prereq >= 0 && !owner.IsStageDone(prereq)
        Return
    EndIf
    If TurnOffStage >= 0 && owner.IsStageDone(TurnOffStage)
        Return
    EndIf
    confrontation.Start()
EndEvent
