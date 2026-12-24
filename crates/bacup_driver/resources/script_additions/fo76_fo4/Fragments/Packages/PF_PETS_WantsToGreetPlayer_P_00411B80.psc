Scriptname Fragments:Packages:PF_PETS_WantsToGreetPlayer_P_00411B80 Extends Package Hidden Const

Function Fragment_End(Actor akActor)
	; The package stays eligible while the pet wants to greet its linked player.
	ActorValue wantsToGreet = Game.GetFormFromFile(0x00411B7F, "SeventySix.esm") as ActorValue
	If akActor != None && wantsToGreet != None && akActor.GetValue(wantsToGreet) == 1.0
		akActor.SetValue(wantsToGreet, 0.0)
	EndIf
EndFunction
