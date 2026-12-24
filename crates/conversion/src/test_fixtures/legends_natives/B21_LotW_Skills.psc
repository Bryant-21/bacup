Scriptname B21_LotW_Skills Native Hidden
{FNV/FO3 skills for BACUP-converted scripts: the converted skill actor values (FO3 Small Guns is Guns), which
B21_LegendsOfTheWasteland keeps on the player.}

ActorValue Function Barter() Global Native
ActorValue Function BigGuns() Global Native
ActorValue Function EnergyWeapons() Global Native
ActorValue Function Explosives() Global Native
ActorValue Function Lockpick() Global Native
ActorValue Function Medicine() Global Native
ActorValue Function MeleeWeapons() Global Native
ActorValue Function Repair() Global Native
ActorValue Function Science() Global Native
ActorValue Function Guns() Global Native
ActorValue Function Sneak() Global Native
ActorValue Function Speech() Global Native
ActorValue Function Survival() Global Native
ActorValue Function Unarmed() Global Native

; GECK GetPermanentActorValue: base value plus permanent modifiers.
Float Function GetPermanentValue(Actor akActor, ActorValue akValue) Global Native
; GECK ForceActorValue: sets the current value through the temporary modifier.
Function ForceValue(Actor akActor, ActorValue akValue, Float afValue) Global Native
; GECK ModPCSkill: a permanent change to the player's skill.
Function ModPCSkill(ActorValue akValue, Float afAmount) Global Native
