; Elevators ride FO4's PlatformHelperFree01: fValue is the target (0 bottom, 1 top), fSpeed the seconds to get there.
; Starfield's own helper took "Position", "CurrentPosition" and "Speed", which FO4's graph does not have.

Function PlacePlatform()
	ObjectReference platform = GetLinkedRef(Elevator_PlatformHelper)
	If !platform.Is3DLoaded()
		platform.WaitFor3DLoad()
	EndIf
	platform.SetAnimationVariableFloat("fSpeed", 0.0)
	platform.SetAnimationVariableFloat("fValue", bStartAtTop as Float)
	platform.PlayAnimation("Play01")
EndFunction

; Before the setup, which takes away the floor that holds the player at the top.
Event OnCellLoad()
	If !bHasAlreadyLoaded
		PlacePlatform()
	EndIf
	ElevatorSetupFunction()
EndEvent

Function ResetElevator()
	bHasAlreadyLoaded = False
	PlacePlatform()
	ElevatorSetupFunction()
EndFunction

; Runs right before MoveElevator plays "Play01" on the platform.
Function MoveElevatorFloorPlatHandler(Int PlatformHelperAnimVar)
	ObjectReference platform = GetLinkedRef(Elevator_PlatformHelper)
	platform.SetAnimationVariableFloat("fSpeed", fTimeTakenToMove)
	platform.SetAnimationVariableFloat("fValue", PlatformHelperAnimVar as Float)
	bElevatorIsAtTop = PlatformHelperAnimVar as Bool
EndFunction
