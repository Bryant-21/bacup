Scriptname B21:HolotapeStageOnScene Extends Scene

Quest Property TargetQuest Auto Const
Int Property PrereqStage = -1 Auto Const
Int Property StageToSet Auto Const
Int Property TurnOffStage = -1 Auto Const

Struct StageTarget
	Quest TargetQuest
	Int PrereqStage = -1
	Int StageToSet
	Int TurnOffStage = -1
EndStruct

StageTarget[] Property AdditionalStages Auto Const

; shortcut: paused scene resumes emit no OnBegin; extend only for a proven resume-dependent quest.
Event OnBegin()
	TrySetStage(TargetQuest, PrereqStage, StageToSet, TurnOffStage)
	Int index = 0
	While AdditionalStages != None && index < AdditionalStages.Length
		StageTarget target = AdditionalStages[index]
		TrySetStage(target.TargetQuest, target.PrereqStage, target.StageToSet, target.TurnOffStage)
		index += 1
	EndWhile
EndEvent

Function TrySetStage(Quest questToSet, Int prerequisite, Int stage, Int shutdownStage)
	If questToSet == None || !questToSet.IsRunning() || questToSet.IsStageDone(stage)
		Return
	EndIf
	If prerequisite >= 0 && !questToSet.IsStageDone(prerequisite)
		Return
	EndIf
	If shutdownStage >= 0 && questToSet.GetStage() >= shutdownStage
		Return
	EndIf
	questToSet.SetStage(stage)
EndFunction
