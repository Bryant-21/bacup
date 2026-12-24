; Each wall-map light brings its fissure site's map marker into the world when it spawns; four of
; the thirteen markers (Delta, Kappa, Tau, Theta) are authored initially disabled.
Event OnInit()
    If myMapMarker && myMapMarker.IsDisabled()
        myMapMarker.Enable()
    EndIf
EndEvent
