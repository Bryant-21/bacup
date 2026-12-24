Function Fragment_End(Actor akActor)
    If akActor == None || E05_Radiation == None
        Return
    EndIf
    If E05_Radiation.IsStageDone(9000) || E05_Radiation.IsStageDone(9991) || E05_Radiation.IsStageDone(9992) || E05_Radiation.IsStageDone(9993)
        akActor.DisableNoWait()
    EndIf
EndFunction
