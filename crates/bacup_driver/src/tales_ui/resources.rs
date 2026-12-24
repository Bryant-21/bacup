// One entry per file under resources/tales_ui. Regenerate when files are added or removed;
// the test below fails until the table matches the directory.

pub const FILES: &[(&str, &[u8])] = &[
    ("casino/CasinoModalManager.as", include_bytes!("../../resources/tales_ui/casino/CasinoModalManager.as")),
    ("daily_ops/Bridge.as", include_bytes!("../../resources/tales_ui/daily_ops/Bridge.as")),
    ("daily_ops/HUDMenu.as", include_bytes!("../../resources/tales_ui/daily_ops/HUDMenu.as")),
    ("daily_ops/VOFlyoutManager.as", include_bytes!("../../resources/tales_ui/daily_ops/VOFlyoutManager.as")),
    ("daily_ops/radio_topics.json", include_bytes!("../../resources/tales_ui/daily_ops/radio_topics.json")),
    ("emotes/B21EmoteMenu.as", include_bytes!("../../resources/tales_ui/emotes/B21EmoteMenu.as")),
    ("emotes/Entry.as", include_bytes!("../../resources/tales_ui/emotes/Entry.as")),
    ("emotes/Ring.as", include_bytes!("../../resources/tales_ui/emotes/Ring.as")),
    ("expedition_results/ExpeditionsPostMatchMenu.as", include_bytes!("../../resources/tales_ui/expedition_results/ExpeditionsPostMatchMenu.as")),
    ("favorites/ResolveIcon.as", include_bytes!("../../resources/tales_ui/favorites/ResolveIcon.as")),
    ("fishing/Bridge.as", include_bytes!("../../resources/tales_ui/fishing/Bridge.as")),
    ("fishing/MinigameDial.as", include_bytes!("../../resources/tales_ui/fishing/MinigameDial.as")),
    ("legendary_perks/MainTimeline.as", include_bytes!("../../resources/tales_ui/legendary_perks/MainTimeline.as")),
    ("menu_presentation/B21_MainRows.as", include_bytes!("../../resources/tales_ui/menu_presentation/B21_MainRows.as")),
    ("menu_presentation/LoadingMenu.as", include_bytes!("../../resources/tales_ui/menu_presentation/LoadingMenu.as")),
    ("menu_presentation/LoadingPreview.as", include_bytes!("../../resources/tales_ui/menu_presentation/LoadingPreview.as")),
    ("menu_presentation/MainMenu.as", include_bytes!("../../resources/tales_ui/menu_presentation/MainMenu.as")),
    ("menu_presentation/MainPreview.as", include_bytes!("../../resources/tales_ui/menu_presentation/MainPreview.as")),
    ("menu_presentation/Vault4.svg", include_bytes!("../../resources/tales_ui/menu_presentation/Vault4.svg")),
    ("perk_cards/Bridge.as", include_bytes!("../../resources/tales_ui/perk_cards/Bridge.as")),
    ("perk_cards/FilteredCarousel.as", include_bytes!("../../resources/tales_ui/perk_cards/FilteredCarousel.as")),
    ("perk_cards/PackPrompt.as", include_bytes!("../../resources/tales_ui/perk_cards/PackPrompt.as")),
    ("perk_cards/RankBridge.as", include_bytes!("../../resources/tales_ui/perk_cards/RankBridge.as")),
    ("perk_vaultboys/B21PerkVaultBoy.as", include_bytes!("../../resources/tales_ui/perk_vaultboys/B21PerkVaultBoy.as")),
    ("pets/PetProgressionTrackMenu.as", include_bytes!("../../resources/tales_ui/pets/PetProgressionTrackMenu.as")),
    ("photo_mode/OptionSliderWithLabel.as", include_bytes!("../../resources/tales_ui/photo_mode/OptionSliderWithLabel.as")),
    ("photo_mode/OptionStepperWithLabel.as", include_bytes!("../../resources/tales_ui/photo_mode/OptionStepperWithLabel.as")),
    ("photo_mode/Panel.as", include_bytes!("../../resources/tales_ui/photo_mode/Panel.as")),
    ("photo_mode/PanelPreview.as", include_bytes!("../../resources/tales_ui/photo_mode/PanelPreview.as")),
    ("photo_mode/Preview.as", include_bytes!("../../resources/tales_ui/photo_mode/Preview.as")),
    ("photo_mode/SelfieMenu.as", include_bytes!("../../resources/tales_ui/photo_mode/SelfieMenu.as")),
    ("raid_rewards/ItemRewardListEntry.as", include_bytes!("../../resources/tales_ui/raid_rewards/ItemRewardListEntry.as")),
    ("raid_rewards/UniversalRewardsMenu.as", include_bytes!("../../resources/tales_ui/raid_rewards/UniversalRewardsMenu.as")),
    ("respawn/index.html", include_bytes!("../../resources/tales_ui/respawn/index.html")),
    ("respawn/map-extension.js", include_bytes!("../../resources/tales_ui/respawn/map-extension.js")),
    ("respawn/reputation.js", include_bytes!("../../resources/tales_ui/respawn/reputation.js")),
    ("respawn/respawn.css", include_bytes!("../../resources/tales_ui/respawn/respawn.css")),
    ("respawn/respawn.js", include_bytes!("../../resources/tales_ui/respawn/respawn.js")),
    ("shared/B21ButtonHints.as", include_bytes!("../../resources/tales_ui/shared/B21ButtonHints.as")),
    ("shared/B21HintKeys.as", include_bytes!("../../resources/tales_ui/shared/B21HintKeys.as")),
    ("shared/B21InventoryControls.as", include_bytes!("../../resources/tales_ui/shared/B21InventoryControls.as")),
    ("shared/B21InventoryEntry.as", include_bytes!("../../resources/tales_ui/shared/B21InventoryEntry.as")),
    ("shared/B21InventoryIcon.as", include_bytes!("../../resources/tales_ui/shared/B21InventoryIcon.as")),
    ("shared/B21InventoryList.as", include_bytes!("../../resources/tales_ui/shared/B21InventoryList.as")),
    ("shared/B21InventoryRules.as", include_bytes!("../../resources/tales_ui/shared/B21InventoryRules.as")),
    ("shared/B21RewardStars.as", include_bytes!("../../resources/tales_ui/shared/B21RewardStars.as")),
    ("shared/inventory_icons/alcohol.svg", include_bytes!("../../resources/tales_ui/shared/inventory_icons/alcohol.svg")),
    ("shared/inventory_icons/ammo.svg", include_bytes!("../../resources/tales_ui/shared/inventory_icons/ammo.svg")),
    ("shared/inventory_icons/apparel.svg", include_bytes!("../../resources/tales_ui/shared/inventory_icons/apparel.svg")),
    ("shared/inventory_icons/armor.svg", include_bytes!("../../resources/tales_ui/shared/inventory_icons/armor.svg")),
    ("shared/inventory_icons/armorarm.svg", include_bytes!("../../resources/tales_ui/shared/inventory_icons/armorarm.svg")),
    ("shared/inventory_icons/armorleg.svg", include_bytes!("../../resources/tales_ui/shared/inventory_icons/armorleg.svg")),
    ("shared/inventory_icons/arrow.svg", include_bytes!("../../resources/tales_ui/shared/inventory_icons/arrow.svg")),
    ("shared/inventory_icons/backpack.svg", include_bytes!("../../resources/tales_ui/shared/inventory_icons/backpack.svg")),
    ("shared/inventory_icons/blade.svg", include_bytes!("../../resources/tales_ui/shared/inventory_icons/blade.svg")),
    ("shared/inventory_icons/blunt.svg", include_bytes!("../../resources/tales_ui/shared/inventory_icons/blunt.svg")),
    ("shared/inventory_icons/bobblehead.svg", include_bytes!("../../resources/tales_ui/shared/inventory_icons/bobblehead.svg")),
    ("shared/inventory_icons/bobbypin.svg", include_bytes!("../../resources/tales_ui/shared/inventory_icons/bobbypin.svg")),
    ("shared/inventory_icons/book.svg", include_bytes!("../../resources/tales_ui/shared/inventory_icons/book.svg")),
    ("shared/inventory_icons/bow.svg", include_bytes!("../../resources/tales_ui/shared/inventory_icons/bow.svg")),
    ("shared/inventory_icons/catalog.json", include_bytes!("../../resources/tales_ui/shared/inventory_icons/catalog.json")),
    ("shared/inventory_icons/cell.svg", include_bytes!("../../resources/tales_ui/shared/inventory_icons/cell.svg")),
    ("shared/inventory_icons/cooked.svg", include_bytes!("../../resources/tales_ui/shared/inventory_icons/cooked.svg")),
    ("shared/inventory_icons/currency.svg", include_bytes!("../../resources/tales_ui/shared/inventory_icons/currency.svg")),
    ("shared/inventory_icons/device.svg", include_bytes!("../../resources/tales_ui/shared/inventory_icons/device.svg")),
    ("shared/inventory_icons/drink.svg", include_bytes!("../../resources/tales_ui/shared/inventory_icons/drink.svg")),
    ("shared/inventory_icons/energy.svg", include_bytes!("../../resources/tales_ui/shared/inventory_icons/energy.svg")),
    ("shared/inventory_icons/eyewear.svg", include_bytes!("../../resources/tales_ui/shared/inventory_icons/eyewear.svg")),
    ("shared/inventory_icons/fist.svg", include_bytes!("../../resources/tales_ui/shared/inventory_icons/fist.svg")),
    ("shared/inventory_icons/food.svg", include_bytes!("../../resources/tales_ui/shared/inventory_icons/food.svg")),
    ("shared/inventory_icons/fusioncore.svg", include_bytes!("../../resources/tales_ui/shared/inventory_icons/fusioncore.svg")),
    ("shared/inventory_icons/gloves.svg", include_bytes!("../../resources/tales_ui/shared/inventory_icons/gloves.svg")),
    ("shared/inventory_icons/grenade.svg", include_bytes!("../../resources/tales_ui/shared/inventory_icons/grenade.svg")),
    ("shared/inventory_icons/hat.svg", include_bytes!("../../resources/tales_ui/shared/inventory_icons/hat.svg")),
    ("shared/inventory_icons/heavy.svg", include_bytes!("../../resources/tales_ui/shared/inventory_icons/heavy.svg")),
    ("shared/inventory_icons/helmet.svg", include_bytes!("../../resources/tales_ui/shared/inventory_icons/helmet.svg")),
    ("shared/inventory_icons/holotape.svg", include_bytes!("../../resources/tales_ui/shared/inventory_icons/holotape.svg")),
    ("shared/inventory_icons/inhaler.svg", include_bytes!("../../resources/tales_ui/shared/inventory_icons/inhaler.svg")),
    ("shared/inventory_icons/jumpsuit.svg", include_bytes!("../../resources/tales_ui/shared/inventory_icons/jumpsuit.svg")),
    ("shared/inventory_icons/junk.svg", include_bytes!("../../resources/tales_ui/shared/inventory_icons/junk.svg")),
    ("shared/inventory_icons/key.svg", include_bytes!("../../resources/tales_ui/shared/inventory_icons/key.svg")),
    ("shared/inventory_icons/keycard.svg", include_bytes!("../../resources/tales_ui/shared/inventory_icons/keycard.svg")),
    ("shared/inventory_icons/launcher.svg", include_bytes!("../../resources/tales_ui/shared/inventory_icons/launcher.svg")),
    ("shared/inventory_icons/magazine.svg", include_bytes!("../../resources/tales_ui/shared/inventory_icons/magazine.svg")),
    ("shared/inventory_icons/mask.svg", include_bytes!("../../resources/tales_ui/shared/inventory_icons/mask.svg")),
    ("shared/inventory_icons/material.svg", include_bytes!("../../resources/tales_ui/shared/inventory_icons/material.svg")),
    ("shared/inventory_icons/meat.svg", include_bytes!("../../resources/tales_ui/shared/inventory_icons/meat.svg")),
    ("shared/inventory_icons/medicine.svg", include_bytes!("../../resources/tales_ui/shared/inventory_icons/medicine.svg")),
    ("shared/inventory_icons/mine.svg", include_bytes!("../../resources/tales_ui/shared/inventory_icons/mine.svg")),
    ("shared/inventory_icons/misc.svg", include_bytes!("../../resources/tales_ui/shared/inventory_icons/misc.svg")),
    ("shared/inventory_icons/missile.svg", include_bytes!("../../resources/tales_ui/shared/inventory_icons/missile.svg")),
    ("shared/inventory_icons/mod.svg", include_bytes!("../../resources/tales_ui/shared/inventory_icons/mod.svg")),
    ("shared/inventory_icons/note.svg", include_bytes!("../../resources/tales_ui/shared/inventory_icons/note.svg")),
    ("shared/inventory_icons/packaged.svg", include_bytes!("../../resources/tales_ui/shared/inventory_icons/packaged.svg")),
    ("shared/inventory_icons/pills.svg", include_bytes!("../../resources/tales_ui/shared/inventory_icons/pills.svg")),
    ("shared/inventory_icons/pistol.svg", include_bytes!("../../resources/tales_ui/shared/inventory_icons/pistol.svg")),
    ("shared/inventory_icons/plan.svg", include_bytes!("../../resources/tales_ui/shared/inventory_icons/plan.svg")),
    ("shared/inventory_icons/powerarmor.svg", include_bytes!("../../resources/tales_ui/shared/inventory_icons/powerarmor.svg")),
    ("shared/inventory_icons/produce.svg", include_bytes!("../../resources/tales_ui/shared/inventory_icons/produce.svg")),
    ("shared/inventory_icons/radaway.svg", include_bytes!("../../resources/tales_ui/shared/inventory_icons/radaway.svg")),
    ("shared/inventory_icons/rifle.svg", include_bytes!("../../resources/tales_ui/shared/inventory_icons/rifle.svg")),
    ("shared/inventory_icons/ring.svg", include_bytes!("../../resources/tales_ui/shared/inventory_icons/ring.svg")),
    ("shared/inventory_icons/shells.svg", include_bytes!("../../resources/tales_ui/shared/inventory_icons/shells.svg")),
    ("shared/inventory_icons/shotgun.svg", include_bytes!("../../resources/tales_ui/shared/inventory_icons/shotgun.svg")),
    ("shared/inventory_icons/soda.svg", include_bytes!("../../resources/tales_ui/shared/inventory_icons/soda.svg")),
    ("shared/inventory_icons/star.svg", include_bytes!("../../resources/tales_ui/shared/inventory_icons/star.svg")),
    ("shared/inventory_icons/syringe.svg", include_bytes!("../../resources/tales_ui/shared/inventory_icons/syringe.svg")),
    ("shared/inventory_icons/water.svg", include_bytes!("../../resources/tales_ui/shared/inventory_icons/water.svg")),
    ("shared/inventory_icons/weapon.svg", include_bytes!("../../resources/tales_ui/shared/inventory_icons/weapon.svg")),
    ("special_builds/Bridge.as", include_bytes!("../../resources/tales_ui/special_builds/Bridge.as")),
    ("special_builds/EditBridge.as", include_bytes!("../../resources/tales_ui/special_builds/EditBridge.as")),
    ("special_builds/EditPreview.as", include_bytes!("../../resources/tales_ui/special_builds/EditPreview.as")),
    ("special_builds/Preview.as", include_bytes!("../../resources/tales_ui/special_builds/Preview.as")),
    ("special_builds/PreviewLoader.as", include_bytes!("../../resources/tales_ui/special_builds/PreviewLoader.as")),
    ("special_builds/Shared.as", include_bytes!("../../resources/tales_ui/special_builds/Shared.as")),
];

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::FILES;

    #[test]
    fn every_resource_file_is_listed() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("resources/tales_ui");
        let mut on_disk: Vec<String> = walkdir::WalkDir::new(&root)
            .into_iter()
            .map(|entry| entry.expect("walk resources/tales_ui"))
            .filter(|entry| entry.file_type().is_file())
            .map(|entry| {
                entry
                    .path()
                    .strip_prefix(&root)
                    .expect("entry under root")
                    .to_string_lossy()
                    .replace('\\', "/")
            })
            .collect();
        on_disk.sort();
        let mut listed: Vec<String> = FILES.iter().map(|(path, _)| path.to_string()).collect();
        listed.sort();
        assert_eq!(listed, on_disk);
    }
}
