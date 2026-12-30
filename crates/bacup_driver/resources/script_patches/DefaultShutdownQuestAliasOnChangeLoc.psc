; Bunker Buster, the only quest with this script, must survive a trip outside: its progress would be lost, and a run-once
; quest never starts again. Its last stage stops it.
Event OnLocationChange(Location akOldLoc, Location akNewLoc)
EndEvent
