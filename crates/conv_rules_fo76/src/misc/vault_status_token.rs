//! Fills the Vault 94 exterior terminal's `<Token.Name=StatusBar>` with fixed text. FO76's
//! `V94TerminalScript` chose one of the VaultSystem status messages from raid state. FO4 runs a Terminal
//! script only on `OnMenuItemRun`, after the body text is already on screen, and the raids are retired, so
//! the token would print raw.

use conv_core::error::ConversionError;
use conv_core::world::World;

use crate::family::{Ctx, Tally};

const V94_EXTERIOR_TERMINAL: u32 = 0x14_FA8D;
const VAULT_STATUS_NORMAL_BAR: u32 = 0x2F_B4AD;
const STATUS_TOKEN: &str = "<Token.Name=StatusBar>";

pub fn run(world: &mut World<'_>, _ctx: &Ctx) -> Result<Tally, ConversionError> {
    let mut tally = Tally::default();
    if !world.target.is_localized() {
        tally.message = Some("fo76_vault_status_token:skipped=target_not_localized".into());
        return Ok(tally);
    }
    let own = world.target.own_index() << 24;
    let ids = |raw: u32, sig: &[u8; 4]| -> Vec<u32> {
        world.target_record(raw).map_or_else(Vec::new, |rec| {
            rec.subs
                .iter()
                .filter(|s| s.sig == *sig)
                .filter_map(|s| Some(u32::from_le_bytes(s.data.as_slice().try_into().ok()?)))
                .filter(|id| *id != 0)
                .collect()
        })
    };
    let body_ids = ids(own | V94_EXTERIOR_TERMINAL, b"BTXT");
    let Some(status_id) = ids(own | VAULT_STATUS_NORMAL_BAR, b"FULL").into_iter().next() else {
        tally.message = Some("fo76_vault_status_token:skipped=no_status_message".into());
        return Ok(tally);
    };
    let mut rewritten = 0u32;
    if let Some(strings) = world.strings_mut() {
        for language in strings.language_order() {
            let Some(status) = strings.get(&language, status_id).map(str::to_string) else { continue };
            for body_id in &body_ids {
                let Some(body) = strings.get(&language, *body_id).filter(|b| b.contains(STATUS_TOKEN)) else { continue };
                let text = body.replace(STATUS_TOKEN, &status);
                strings.set(&language, *body_id, text);
                rewritten += 1;
            }
        }
    }
    tally.message = Some(format!("fo76_vault_status_token:bodies={};strings_rewritten={rewritten}", body_ids.len()));
    Ok(tally)
}

#[cfg(test)]
mod tests {
    use super::*;
    use conv_core::plugin::{Plugin, Rec, Sub};
    use conv_core::strings::{Kind, StringTables};

    #[test]
    fn exterior_terminal_status_token_becomes_normal_bar_in_every_language() {
        let rec = |sig: &[u8; 4], id: u32, text_sig: &[u8; 4], string: u32| Rec {
            sig: *sig,
            form_id: 0x0100_0000 | id,
            flags: 0,
            version_control: 0,
            form_version: 131,
            version2: 0,
            subs: vec![Sub { sig: *text_sig, data: string.to_le_bytes().to_vec() }],
        };
        let mut plugin = Plugin::from_records(
            "SeventySix.esm",
            &["Fallout4.esm"],
            &[rec(b"TERM", V94_EXTERIOR_TERMINAL, b"BTXT", 1), rec(b"MESG", VAULT_STATUS_NORMAL_BAR, b"FULL", 2)],
        )
        .unwrap();
        plugin.flags |= 0x80;
        let tables = StringTables::new(
            "en",
            [
                ("en".to_string(), vec![(1, "|Status: <Token.Name=StatusBar>\n".to_string()), (2, "NORMAL |".to_string())]),
                ("de".to_string(), vec![(1, "|Status-de: <Token.Name=StatusBar>\n".to_string()), (2, "NORMAL (de) |".to_string())]),
            ],
            [(1, Kind::Strings), (2, Kind::Strings)],
        );
        let mut world = World::new(plugin, Vec::new(), None).with_strings(move || Some(tables));
        let tally = run(&mut world, &Ctx::default()).unwrap();
        assert_eq!(tally.message.as_deref(), Some("fo76_vault_status_token:bodies=1;strings_rewritten=2"));
        let strings = world.strings().unwrap();
        assert_eq!(strings.get("en", 1), Some("|Status: NORMAL |\n"));
        assert_eq!(strings.get("de", 1), Some("|Status-de: NORMAL (de) |\n"));
    }
}
