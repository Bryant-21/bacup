Scriptname B21:RSVP01WaterSamplePerk Extends Perk

Quest Property SampleQuest Auto Const
Form Property TestingKit Auto Const
Form Property WaterDirty Auto Const
ReferenceAlias Property WellPump01 Auto Const
ReferenceAlias Property WellPump02 Auto Const
Bool Sampling = False

Event OnEntryRun(Int auiEntryID, ObjectReference akTarget, Actor akOwner)
    If auiEntryID != 0 || akOwner != Game.GetPlayer() || SampleQuest == None || TestingKit == None || WaterDirty == None
        Return
    EndIf
    If Sampling || !SampleQuest.IsRunning() || !SampleQuest.IsStageDone(600) || SampleQuest.IsStageDone(605) || SampleQuest.GetStage() >= 700 || akOwner.GetItemCount(TestingKit) < 1
        Return
    EndIf
    If akTarget != None
        If WellPump01 != None && akTarget == WellPump01.GetReference()
            Return
        EndIf
        If WellPump02 != None && akTarget == WellPump02.GetReference()
            Return
        EndIf
    EndIf
    ; The perk entry retains FO4's water-target conditions; this event follows that activation.
    Sampling = True
    akOwner.AddItem(WaterDirty, 1, False)
    If !SampleQuest.IsStageDone(605)
        SampleQuest.SetStage(605)
    EndIf
    Sampling = False
EndEvent
