use regex::Regex;
use serde_json::{Map, Value, json};

use super::source::*;

type Node = Map<String, Value>;

fn fail<T>(message: impl Into<String>) -> Result<T> {
    invalid(message)
}

fn key_error<T>(key: &str) -> Result<T> {
    invalid(format!("'{key}'"))
}

fn node_id(node: &Node, key: &str) -> Result<u32> {
    match node.get(key).and_then(Value::as_u64) {
        Some(id) => Ok(id as u32),
        None => key_error(key),
    }
}

fn integral(value: &Value) -> Option<f64> {
    value.as_f64().filter(|v| v.fract() == 0.0)
}

fn magnitude(reader: &dyn RecordSource, object_id: Option<u32>) -> Result<Value> {
    let Some(object_id) = object_id else { return fail("TypeError: record id is unset") };
    let (signature, _, fields) = reader.fields(object_id)?;
    let value = first(&fields, "Value");
    match value {
        Value::Number(n) if signature == "GLOB" && n.as_f64().is_some_and(|v| v.is_finite() && v > 0.0) => Ok(value.clone()),
        _ => fail("Invalid pet reward magnitude"),
    }
}

fn item(reader: &dyn RecordSource, resolver: &dyn FormResolver, object_id: Option<u32>, count: &Value) -> Result<Value> {
    let Some(object_id) = object_id else { return fail("TypeError: record id is unset") };
    let (signature, editor_id, _) = reader.fields(object_id)?;
    let valid = integral(count).filter(|&c| c > 0.0 && c <= 2_147_483_647.0);
    let Some(count) = valid else { return fail("Invalid pet reward count") };
    let count = count as i64;
    let (signature, editor_id) = (signature.as_str(), editor_id.as_str());
    if signature == "CNCY" && editor_id == "PerkScrapCurrency" {
        return Ok(json!({"kind": "perk_coins", "count": count}));
    }
    if signature == "PPAK" && editor_id == "PerkCardPack_Pack001" {
        return Ok(json!({"kind": "perk_packs", "count": count}));
    }
    if !["ALCH", "AMMO", "ARMO", "BOOK", "MISC", "WEAP", "CNCY"].contains(&signature) {
        return fail(format!("Unsupported pet reward item: {signature} {editor_id}"));
    }
    let base = match (signature, editor_id) {
        ("MISC" | "CNCY", "Caps001") => Some("Fallout4.esm:00000F".to_string()),
        ("ALCH", "Stimpak") => Some("Fallout4.esm:023736".to_string()),
        _ => None,
    };
    let form = match base {
        Some(form) => Some(form),
        None => resolver.resolve(if signature == "CNCY" { "MISC" } else { signature }, editor_id)?,
    };
    match form {
        Some(form) => Ok(json!({"kind": "item", "form": form, "count": count})),
        None => fail(format!("Pet reward not converted: {editor_id}")),
    }
}

fn delivery(node: &Node, reader: &dyn RecordSource, resolver: &dyn FormResolver) -> Result<Value> {
    let image = reader.fields(node_id(node, "image_id")?)?.1;
    let reward_id = node.get("reward_id").filter(|v| truthy(Some(v))).and_then(Value::as_u64).map(|id| id as u32);

    let carrier = Regex::new(r"^WorldPets_Img_All_(PetCarrier|PetProwess)(\d{2})$").unwrap();
    if let Some(captures) = carrier.captures(&image) {
        let (family, rank) = (&captures[1], &captures[2]);
        if let Some(reward) = reward_id {
            let (_, _, fields) = reader.fields(reward)?;
            if first(&fields, "RewardsCount").as_f64() != Some(0.0) {
                return fail("Unexpected reward attached to a passive node");
            }
        }
        let suffix = if family == "PetProwess" { "_Damage" } else { "" };
        let (magnitude_id, _) = reader.lookup("GLOB", &format!("WorldPets_Buff_All_{family}{rank}{suffix}"))?;
        return Ok(json!({
            "kind": "passive",
            "family": if family == "PetCarrier" { "carry" } else { "prowess" },
            "rank": rank.parse::<i64>().unwrap(),
            "magnitude": magnitude(reader, Some(magnitude_id))?,
        }));
    }

    if let Some(reward) = reward_id {
        let (_, _, fields) = reader.fields(reward)?;
        if truthy(first_set(&fields, "Entitlement")) || truthy(first_set(&fields, "UnknownGlobal")) {
            return fail("This reward requires an unavailable entitlement or Atoms service");
        }
        let mut rewards = Vec::new();
        if let Some(currency) = reference_id(first(&fields, "QuestRewardCurrencyObject")) {
            let amount = magnitude(reader, reference_id(first(&fields, "CurrencyAmountGlobal")))?;
            rewards.push(item(reader, resolver, Some(currency), &amount)?);
        }
        for row in values(&fields, "RewardedItem") {
            let count = row.get("Count").cloned().unwrap_or(json!(0));
            rewards.push(item(reader, resolver, reference_of(row.get("Item")), &count)?);
        }
        let xp = first(&fields, "XPAmount");
        let xp_zero = xp.is_null() || xp.as_f64() == Some(0.0);
        if rewards.len() != 1 || !xp_zero {
            return fail("Unsupported compound pet reward");
        }
        return Ok(rewards.remove(0));
    }

    let gift = Regex::new(
        r"^WorldPets_Img_(Dog_StimpakFetcher|Cat_BaitsFinder|Radhog_RadMagnet|Deathclaw_MeatLover|Cat_MegaBits|Radhog_NukeHarvest)(\d{2})$",
    )
    .unwrap();
    if let Some(captures) = gift.captures(&image) {
        let (family, rank) = (&captures[1], &captures[2]);
        let species = family.split('_').next().unwrap();
        let special = family == "Cat_MegaBits" || family == "Radhog_NukeHarvest";
        let quantity = if special {
            format!("WorldPets_Buff_{}{rank}", if species == "Cat" { "Cat_MegaBits" } else { "Radhog_RadDration" })
        } else {
            format!("WorldPets_ConsumableBuff_{species}{rank}")
        };
        let (quantity_id, _) = reader.lookup("GLOB", &quantity)?;
        let list = if special { "Buff2" } else { "ConsumableBuff" };
        let (_, list_record) = reader.lookup("LVLI", &format!("WorldPets_LL_{list}_{species}"))?;
        let entries = values(&list_record, "LVLO").to_vec();
        let quantities = values(&list_record, "QuantityGlobal").to_vec();
        if entries.len() != quantities.len() {
            return fail("Pet gift list has ambiguous quantities");
        }
        let matches: Vec<&Value> =
            entries.iter().zip(&quantities).filter(|(_, global)| reference_id(global) == Some(quantity_id)).map(|p| p.0).collect();
        if matches.len() != 1 {
            return fail("Pet gift rank is missing or ambiguous");
        }
        let amount = magnitude(reader, Some(quantity_id))?;
        let reward = item(reader, resolver, reference_of(matches[0].get("value")), &amount)?;
        if reward["kind"] != "item" {
            return fail("Pet gift is not an inventory item");
        }
        let event = if family == "Cat_MegaBits" {
            "fish"
        } else if special {
            "nuke"
        } else {
            "fetch"
        };
        let mut result = Map::new();
        result.insert("kind".into(), json!("passive"));
        result.insert("family".into(), json!(event));
        result.insert("rank".into(), json!(rank.parse::<i64>().unwrap()));
        result.insert("reward".into(), reward);
        if event != "fish" {
            let interval = if event == "nuke" { "WorldPets_Radhog_Buff2GiftInterval" } else { "WorldPets_ConsumableGiftInterval" };
            let (interval_id, _) = reader.lookup("GLOB", interval)?;
            result.insert("interval".into(), magnitude(reader, Some(interval_id))?);
        }
        return Ok(Value::Object(result));
    }

    let legendary = Regex::new(r"^WorldPets_Img_(Dog_BountySniffer|Deathclaw_FunFestation)(0[1-3])$").unwrap();
    if let Some(captures) = legendary.captures(&image) {
        let (family, rank) = (&captures[1], &captures[2]);
        let (quantity_id, _) = reader.lookup("GLOB", &format!("WorldPets_Buff_{family}{rank}"))?;
        let count = magnitude(reader, Some(quantity_id))?;
        let Some(whole) = integral(&count).filter(|&c| c > 0.0 && c <= 10.0) else {
            return fail("Invalid legendary pet reward count");
        };
        return Ok(json!({
            "kind": "passive",
            "family": if family.starts_with("Dog_") { "grunt" } else { "infestation" },
            "rank": rank.parse::<i64>().unwrap(),
            "count": whole as i64,
        }));
    }
    fail("This passive requires an unavailable gameplay reward route")
}

/// A node's reward, or `{"kind": "unavailable", "reason": ...}` when it cannot be delivered.
pub fn node_delivery(node: &Node, reader: &dyn RecordSource, resolver: &dyn FormResolver) -> Value {
    match delivery(node, reader, resolver) {
        Ok(value) => value,
        Err(error) => json!({"kind": "unavailable", "reason": error.to_string()}),
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use super::*;

    struct Records(HashMap<u32, (&'static str, &'static str, Value)>);

    fn record(signature: &str, editor_id: &str, fields: Value) -> Record {
        (signature.into(), editor_id.into(), fields.as_object().unwrap().clone())
    }

    impl RecordSource for Records {
        fn lookup(&self, signature: &str, editor_id: &str) -> Result<(u32, Fields)> {
            for (id, (sig, name, fields)) in &self.0 {
                if (*sig, *name) == (signature, editor_id) {
                    return Ok((*id, record(sig, name, fields.clone()).2));
                }
            }
            fail("missing source record")
        }

        fn fields(&self, object_id: u32) -> Result<Record> {
            match self.0.get(&object_id) {
                Some((sig, name, fields)) => Ok(record(sig, name, fields.clone())),
                None => fail(format!("{object_id}")),
            }
        }
    }

    struct Converted;

    impl FormResolver for Converted {
        fn resolve(&self, _: &str, editor_id: &str) -> Result<Option<String>> {
            Ok((editor_id == "TestItem").then(|| "Test.esm:000123".to_string()))
        }
    }

    fn reference(id: u32) -> Value {
        json!({"reference": {"object_id": format!("{id:06X}")}})
    }

    fn node(reward: bool) -> Node {
        let mut node = Node::new();
        node.insert("image_id".into(), json!(1));
        if reward {
            node.insert("reward_id".into(), json!(2));
        }
        node
    }

    fn reward(fields: Value, extra: Vec<(u32, (&'static str, &'static str, Value))>) -> Value {
        let mut records = HashMap::from([(1, ("KYWD", "TestImage", json!({}))), (2, ("GMRW", "TestReward", fields))]);
        records.extend(extra);
        node_delivery(&node(true), &Records(records), &Converted)
    }

    #[test]
    fn perk_coins_use_the_native_balance_instead_of_inventory() {
        let result = reward(
            json!({"QuestRewardCurrencyObject": [reference(3)], "CurrencyAmountGlobal": [reference(4)]}),
            vec![(3, ("CNCY", "PerkScrapCurrency", json!({}))), (4, ("GLOB", "TestQuantity", json!({"Value": [17]})))],
        );
        assert_eq!(result, json!({"kind": "perk_coins", "count": 17}));
    }

    #[test]
    fn inventory_rewards_require_a_converted_form() {
        let fields = json!({"RewardedItem": [{"Item": reference(3), "Count": 7}]});
        let found = reward(fields.clone(), vec![(3, ("MISC", "TestItem", json!({})))]);
        assert_eq!(found, json!({"kind": "item", "form": "Test.esm:000123", "count": 7}));
        assert_eq!(reward(fields, vec![(3, ("MISC", "Missing", json!({})))])["kind"], "unavailable");
    }

    #[test]
    fn rewards_that_cannot_be_delivered_exactly_fail_closed() {
        for field in ["Entitlement", "UnknownGlobal"] {
            assert_eq!(reward(json!({ field: [reference(3)] }), vec![])["kind"], "unavailable");
        }
        for count in [json!(-1), json!(0), json!(0.5), json!(2147483648u64)] {
            let fields = json!({"RewardedItem": [{"Item": reference(3), "Count": count}]});
            assert_eq!(reward(fields, vec![(3, ("MISC", "TestItem", json!({})))])["kind"], "unavailable");
        }
        let fields = json!({"RewardedItem": [{"Item": reference(3), "Count": 1}, {"Item": reference(3), "Count": 1}]});
        assert_eq!(reward(fields, vec![(3, ("MISC", "TestItem", json!({})))])["kind"], "unavailable");
    }

    #[test]
    fn passive_rank_comes_from_source_image_and_magnitude() {
        let records = HashMap::from([
            (1, ("KYWD", "WorldPets_Img_All_PetCarrier02", json!({}))),
            (2, ("GLOB", "WorldPets_Buff_All_PetCarrier02", json!({"Value": [27]}))),
        ]);
        let mut passive = node(false);
        passive.insert("level".into(), json!(99));
        let result = node_delivery(&passive, &Records(records), &Converted);
        assert_eq!(result, json!({"kind": "passive", "family": "carry", "rank": 2, "magnitude": 27}));
    }

    #[test]
    fn fetch_joins_quantity_globals() {
        let records = HashMap::from([
            (1, ("KYWD", "WorldPets_Img_Dog_StimpakFetcher02", json!({}))),
            (2, ("GLOB", "WorldPets_ConsumableBuff_Dog02", json!({"Value": [7]}))),
            (3, ("LVLI", "WorldPets_LL_ConsumableBuff_Dog", json!({"LVLO": [{"value": reference(4)}], "QuantityGlobal": [reference(2)]}))),
            (4, ("ALCH", "TestItem", json!({}))),
            (5, ("GLOB", "WorldPets_ConsumableGiftInterval", json!({"Value": [31]}))),
        ]);
        let result = node_delivery(&node(false), &Records(records), &Converted);
        assert_eq!(
            result,
            json!({"kind": "passive", "family": "fetch", "rank": 2, "interval": 31,
                   "reward": {"kind": "item", "form": "Test.esm:000123", "count": 7}})
        );
    }
}
