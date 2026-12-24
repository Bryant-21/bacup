; A disabled reference has no 3D, so FO4 never sends it OnLoad; enable the collection when it fills
; (the XPD modules' AllowDisabled EnableRefrs collections start disabled until the module runs).
Event OnAliasInit()
	Self.EnableAll()
EndEvent
