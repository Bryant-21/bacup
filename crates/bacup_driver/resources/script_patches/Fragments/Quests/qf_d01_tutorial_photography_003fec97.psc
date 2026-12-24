Function Fragment_Stage_0100_Item_00()
    Actor playerActor = Alias_Player.GetActorReference()
    ActorValue craftFlag = D01_Photography_Tutorial_Craft
    ; The converted VMAD binds PD01_Photography_Tutorial_Craft instead of the declared property.
    If craftFlag == None
        craftFlag = Game.GetFormFromFile(0x0041FF76, "SeventySix.esm") as ActorValue
    EndIf
    If playerActor != None && craftFlag != None
        playerActor.SetValue(craftFlag, 1.0)
    EndIf
    D01_Tutorial_Photography01.Show()
    D01_Tutorial_Photography02.Show()
    D01_Tutorial_Photography03.Show()
    Stop()
EndFunction
