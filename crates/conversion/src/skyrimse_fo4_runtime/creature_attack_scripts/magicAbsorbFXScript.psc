Scriptname magicAbsorbFXScript extends ActiveMagicEffect

ImageSpaceModifier Property TrapImod Auto
VisualEffect Property TargetVFX Auto
VisualEffect Property CasterVFX Auto
Float Property fEffectDurationMax = 40.0 Auto
Float Property fImodFadeDistance = 2048.0 Auto

Bool finishing = False

Event OnEffectStart(Actor akTarget, Actor akCaster)
    If TrapImod
        If akCaster == Game.GetPlayer()
            TrapImod.Apply(1.0)
        Else
            Float strength = 1.0 - akCaster.GetDistance(Game.GetPlayer()) / fImodFadeDistance
            If strength > 0.25
                TrapImod.Apply(strength)
            Else
                TrapImod.Apply(0.25)
            EndIf
        EndIf
    EndIf

    If finishing
        TargetVFX.Play(akTarget, 2.0, akCaster)
        CasterVFX.Play(akCaster, 2.0, akTarget)
    Else
        TargetVFX.Play(akTarget, fEffectDurationMax, akCaster)
        CasterVFX.Play(akCaster, fEffectDurationMax, akTarget)
    EndIf
EndEvent

Event OnEffectFinish(Actor akTarget, Actor akCaster)
    finishing = True
    TargetVFX.Stop(akTarget)
    CasterVFX.Stop(akCaster)
EndEvent
