Scriptname InstanceData Native Hidden
{F4SE InstanceData: the per-instance weapon / armor data, addressed through an Owner (actor + biped slot, or a base form).}

Struct Owner
    Form owner
    Int slotIndex
EndStruct

Int Function GetAmmoCapacity(Owner akOwner) Native Global
Function SetAmmoCapacity(Owner akOwner, Int capacity) Native Global
Int Function GetAttackDamage(Owner akOwner) Native Global
Function SetAttackDamage(Owner akOwner, Int damage) Native Global
Float Function GetSpeed(Owner akOwner) Native Global
Function SetSpeed(Owner akOwner, Float speed) Native Global
Ammo Function GetAmmo(Owner akOwner) Native Global
Function SetAmmo(Owner akOwner, Ammo akAmmo) Native Global
Projectile Function GetProjectileOverride(Owner akOwner) Native Global
Function SetProjectileOverride(Owner akOwner, Projectile proj) Native Global
