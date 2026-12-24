Scriptname FO4:ActivateParents Extends ObjectReference
{Activates this object when one of its Fallout 4 activate parents is activated. Starfield's engine has no such link.}

ObjectReference[] Property Parents Auto Const
Float[] Property Delays Auto Const
{Seconds from each parent's activation to this object's.}
Bool Property ParentsOnly = False Auto Const
{Only a parent can activate this object.}

Event OnInit()
	If ParentsOnly
		BlockActivation(True, True)
	EndIf
	Int i = 0
	While i < Parents.Length
		If Parents[i]
			RegisterForRemoteEvent(Parents[i], "OnActivate")
		EndIf
		i += 1
	EndWhile
EndEvent

Event ObjectReference.OnActivate(ObjectReference akSender, ObjectReference akActionRef)
	Int i = Parents.Find(akSender)
	If i < 0
		Return
	EndIf
	If Delays[i] > 0.0
		Utility.Wait(Delays[i])
	EndIf
	If ParentsOnly
		BlockActivation(False)
		Activate(akActionRef)
		BlockActivation(True, True)
	Else
		Activate(akActionRef)
	EndIf
EndEvent
