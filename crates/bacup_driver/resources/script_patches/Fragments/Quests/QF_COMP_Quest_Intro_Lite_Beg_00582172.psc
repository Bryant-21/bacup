; The caps change hands on the INFO TIQS stages: 582208 sets 10, 582218 sets 100,
; 582209 sets 50. CurrencyCaps is typed as FO76's Currency, which binds None in FO4,
; so the caps form comes from Game.GetCaps().

Function Fragment_Stage_0010_Item_00()
    Game.GetPlayer().RemoveItem(Game.GetCaps(), 10)
EndFunction

Function Fragment_Stage_0050_Item_00()
    Game.GetPlayer().AddItem(Game.GetCaps(), 50)
EndFunction

Function Fragment_Stage_0100_Item_00()
    Game.GetPlayer().RemoveItem(Game.GetCaps(), 100)
EndFunction
