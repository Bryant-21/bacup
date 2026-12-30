Scriptname B21_ShowMessageOnActivateRef_AV Extends ObjectReference Default Const
{DefaultShowMessageOnActivateRef that also stores the chosen button in a player value.}

Message Property MessageToShow Auto Const
Quest Property MyQuest Auto Const
Int Property Button0StageToSet = -1 Auto Const
Int Property Button1StageToSet = -1 Auto Const
Int Property Button2StageToSet = -1 Auto Const
Int Property Button3StageToSet = -1 Auto Const
Int Property StageToCheck = -1 Auto Const
Bool Property ShowIfStageIsSet = False Auto Const
Bool Property ShowTraces = False Auto Const
ActorValue Property AV_toSet Auto Const
Float Property Button0_AV_Value = 0.0 Auto Const
Float Property Button1_AV_Value = 0.0 Auto Const
Float Property Button2_AV_Value = 0.0 Auto Const
Float Property Button3_AV_Value = -1.0 Auto Const
{The fourth button is the way out unless it has a value of its own.}

Event OnActivate(ObjectReference akActionRef)
    If MessageToShow == None || akActionRef != Game.GetPlayer()
        Return
    EndIf
    If MyQuest != None && StageToCheck >= 0 && MyQuest.IsStageDone(StageToCheck) != ShowIfStageIsSet
        Return
    EndIf
    Int button = MessageToShow.Show()
    If button == 0
        ApplyChoice(Button0StageToSet, Button0_AV_Value)
    ElseIf button == 1
        ApplyChoice(Button1StageToSet, Button1_AV_Value)
    ElseIf button == 2
        ApplyChoice(Button2StageToSet, Button2_AV_Value)
    ElseIf button == 3
        ApplyChoice(Button3StageToSet, Button3_AV_Value)
    EndIf
EndEvent

Function ApplyChoice(Int aiStage, Float afValue)
    If MyQuest != None && aiStage >= 0
        MyQuest.SetStage(aiStage)
    EndIf
    If AV_toSet != None && afValue >= 0.0
        Game.GetPlayer().SetValue(AV_toSet, afValue)
    EndIf
EndFunction
