//! Several pairs converted in order, each as its own run with its own default mod name and output. A pair listed
//! earlier satisfies the later pair's `legacy_pair::check_pair_dependency`: its output is written first.

use crate::api::{PairId, RunRequest};
use crate::model::source_pairs::{get_pair, source_pairs};

/// `--pair legends`: Legends of the Wasteland, Fallout: New Vegas then Fallout 3 on top of it.
pub const LEGENDS: &str = "legends";
pub const LEGENDS_PAIRS: [PairId; 2] = [PairId::FnvFo4, PairId::Fo3Fo4];

/// `--pair`'s value: one pair id, a comma-separated list run in order, or [`LEGENDS`].
pub fn parse_pairs(text: &str) -> Result<Vec<PairId>, String> {
    let text = text.trim();
    if text.eq_ignore_ascii_case(LEGENDS) {
        return Ok(LEGENDS_PAIRS.to_vec());
    }
    let pairs = text
        .split(',')
        .map(|id| {
            let id = id.trim();
            id.parse::<PairId>().map_err(|_| {
                let known: Vec<&str> = source_pairs().iter().map(|pair| pair.pair_id.as_str()).collect();
                format!("unknown pair {id:?} (choose from {}, or {LEGENDS})", known.join(", "))
            })
        })
        .collect::<Result<Vec<_>, _>>()?;
    validate_order(&pairs)?;
    Ok(pairs)
}

/// The list names each pair once, and every listed pair comes after the listed pair it depends on.
pub fn validate_order(pairs: &[PairId]) -> Result<(), String> {
    if pairs.is_empty() {
        return Err("no pair given".into());
    }
    for (index, pair) in pairs.iter().enumerate() {
        if pairs[..index].contains(pair) {
            return Err(format!("{} is listed twice", pair.as_str()));
        }
        if let Some(dep) = get_pair(*pair).depends_on
            && pairs[index + 1..].contains(&dep)
        {
            return Err(format!(
                "{} builds on {}'s output, so {} must come first (e.g. {},{})",
                pair.as_str(),
                dep.as_str(),
                dep.as_str(),
                dep.as_str(),
                pair.as_str()
            ));
        }
    }
    Ok(())
}

/// The request-level checks a chained run adds: a valid order, and nothing that names one pair's
/// output (a chained run writes each pair's default mod).
pub fn check_request(request: &RunRequest) -> Result<(), String> {
    if request.chain.is_empty() {
        return Ok(());
    }
    validate_order(&request.pairs())?;
    if request.mod_name.is_some() {
        return Err("a mod name applies to one pair: a chained run writes each pair's default mod".into());
    }
    if request.user_mod.is_some() {
        return Err("a user mod converts through one pair: it cannot be chained".into());
    }
    Ok(())
}

pub fn step_request(request: &RunRequest, pair: PairId) -> RunRequest {
    RunRequest { pair, chain: Vec::new(), ..request.clone() }
}

pub fn run_chain<E>(pairs: &[PairId], mut step: impl FnMut(usize, PairId) -> Result<(), E>) -> Result<(), E> {
    pairs.iter().enumerate().try_for_each(|(index, pair)| step(index, *pair))
}

/// A chained run's phase names carry the pair's mod name (`FNV: Translate Records`), so the two runs'
/// phases stay apart in the progress view.
pub fn chain_phase_name(pair: PairId, phase: &str) -> String {
    format!("{}: {phase}", get_pair(pair).output_mod_name)
}

pub fn split_chain_phase(name: &str) -> Option<(PairId, &str)> {
    let (prefix, phase) = name.split_once(": ")?;
    source_pairs().iter().find(|pair| pair.output_mod_name == prefix).map(|pair| (pair.pair_id, phase))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lists_parse_in_order_and_dependencies_come_first() {
        assert_eq!(parse_pairs("fnv:fo4,fo3:fo4").unwrap(), LEGENDS_PAIRS);
        assert_eq!(parse_pairs(" fnv:fo4 , fo3:fo4 ").unwrap(), LEGENDS_PAIRS);
        assert_eq!(parse_pairs("legends").unwrap(), LEGENDS_PAIRS);
        assert_eq!(parse_pairs("fo3:fo4").unwrap(), [PairId::Fo3Fo4]);
        assert_eq!(parse_pairs("skyrimse:fo4,fnv:fo4").unwrap(), [PairId::SkyrimSeFo4, PairId::FnvFo4]);
        let error = parse_pairs("fo3:fo4,fnv:fo4").unwrap_err();
        assert!(error.contains("fnv:fo4 must come first"), "{error}");
        assert!(parse_pairs("fnv:fo4,fnv:fo4").unwrap_err().contains("twice"));
        assert!(parse_pairs("fnv:fo4,nope:fo4").unwrap_err().contains("unknown pair"));
        assert!(parse_pairs("").is_err());
    }

    #[test]
    fn chained_requests_take_no_mod_name_or_user_mod() {
        let request = RunRequest { pair: PairId::FnvFo4, chain: vec![PairId::Fo3Fo4], ..RunRequest::default() };
        assert_eq!(check_request(&request), Ok(()));
        assert!(check_request(&RunRequest { mod_name: Some("X".into()), ..request.clone() }).is_err());
        let reversed = RunRequest { pair: PairId::Fo3Fo4, chain: vec![PairId::FnvFo4], ..RunRequest::default() };
        assert!(check_request(&reversed).is_err());
        let step = step_request(&request, PairId::Fo3Fo4);
        assert_eq!((step.pair, step.chain.len()), (PairId::Fo3Fo4, 0));
    }
}
