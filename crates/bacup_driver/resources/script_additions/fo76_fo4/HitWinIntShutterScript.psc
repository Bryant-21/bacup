Scriptname HitWinIntShutterScript extends ObjectReference

Bool Property isOpen Auto
Int Property ShutterOpenType Auto

Event OnInit()
    B21TwoStateActivator76 shutter = (Self as ObjectReference) as B21TwoStateActivator76
    If shutter == None
        Return
    EndIf

    ; The FO4 shutter graph uses one event per opening angle in both directions.
    ; The base activator already handles loading, activation and subsequent toggles.
    String toggleAnim = "Play01"
    If ShutterOpenType == 1
        toggleAnim = "Play02"
    ElseIf ShutterOpenType == 2
        toggleAnim = "Play03"
    EndIf
    shutter.openAnim = toggleAnim
    shutter.closeAnim = toggleAnim
    shutter.SetOpenAnim = toggleAnim
    shutter.isOpen = isOpen
EndEvent
