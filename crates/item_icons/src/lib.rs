pub mod assets;
pub mod error;
pub mod geometry;
pub mod records;
pub mod render;
pub mod ui_icon;

pub use error::Error;

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::time::Instant;

use base64::Engine;
use nif_core_native::model::NifFile;
use rayon::prelude::*;
use serde::Deserialize;
use serde_json::{Value, json};

use assets::{Assets, GameData};
use records::{Item, icon_model};

#[derive(Deserialize)]
pub struct Request {
    pub plugins: Vec<(String, Option<String>)>,
    pub data: GameData,
    pub output: PathBuf,
    pub workers: Option<usize>,
    pub report: Option<PathBuf>,
    /// Emit only items a listed plugin owns or overrides last (case-insensitive); every plugin is still read.
    #[serde(default)]
    pub only_plugins: Option<Vec<String>>,
}

struct Rendered {
    detail: Value,
    alpha: Option<Vec<u8>>,
}

pub fn encoded(alpha: &[u8]) -> Result<String, Error> {
    let mut size = unsafe { libz_sys::compressBound(alpha.len() as libz_sys::uLong) };
    let mut output = vec![0; size as usize];
    let result = unsafe {
        libz_sys::compress2(
            output.as_mut_ptr(),
            &mut size,
            alpha.as_ptr(),
            alpha.len() as libz_sys::uLong,
            9,
        )
    };
    if result != libz_sys::Z_OK {
        return Err(Error::InvalidData(format!("icon compression failed: {result}")));
    }
    output.truncate(size as usize);
    Ok(base64::engine::general_purpose::STANDARD.encode(output))
}

fn render_model(model: &str, kind: &str, assets: &Assets) -> Result<Rendered, Error> {
    let names: Option<Vec<_>> = model.split('|').map(|part| assets.model(part)).collect();
    let Some(names) = names else {
        return Ok(Rendered {
            detail: json!({"error":"missing model"}),
            alpha: None,
        });
    };
    let path = names.join("|");
    let mut triangles = Vec::new();
    let mut skipped = Vec::new();
    let prepared = (|| -> Result<(), Error> {
        for name in names {
            let bytes = assets
                .read(&name)?
                .ok_or_else(|| Error::Missing(format!("missing model: {name}")))?;
            let nif = NifFile::from_bytes(&bytes, None).map_err(Error::external)?;
            let (points, reasons) = geometry::visible_triangles(&nif, assets)?;
            triangles.extend(points);
            skipped.extend(reasons);
        }
        Ok(())
    })();
    if let Err(error) = prepared {
        return Ok(Rendered {
            detail: json!({"path":path,"error":format!("unreadable model: {error}")}),
            alpha: None,
        });
    }
    let mut detail = json!({"path":path,"skipped":skipped,"triangles":triangles.len()});
    if triangles.is_empty() {
        detail["error"] = "no drawable geometry".into();
        return Ok(Rendered {
            detail,
            alpha: None,
        });
    }
    let (view, alpha) = render::item_icon(&triangles, kind)?;
    if alpha.iter().any(|&v| v != 0) {
        detail["view"] = view.into();
        Ok(Rendered {
            detail,
            alpha: Some(alpha),
        })
    } else {
        detail["error"] = "empty render".into();
        Ok(Rendered {
            detail,
            alpha: None,
        })
    }
}

fn kind(item: &Item) -> &str {
    if matches!(item.signature.as_str(), "WEAP" | "ARMO" | "ALCH") {
        &item.signature
    } else {
        "item"
    }
}

pub fn generate(request: Request) -> Result<Value, Error> {
    let started = Instant::now();
    let assets = Assets::new(&request.data)?;
    let inventory_seconds = started.elapsed().as_secs_f64();
    let collect_started = Instant::now();
    let mut items = records::collect(&request.plugins)?;
    if let Some(only) = &request.only_plugins {
        retain_plugins(&mut items, only);
    }
    let collect_seconds = collect_started.elapsed().as_secs_f64();
    let jobs: Vec<_> = items
        .iter()
        .filter_map(|item| icon_model(item).map(|model| (model, kind(item).to_string())))
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    let render_started = Instant::now();
    let results: Vec<_> = mk_core::worker_pool::install(request.workers, || {
        jobs.par_iter()
            .map(|(model, kind)| render_model(model, kind, &assets))
            .collect::<Result<Vec<_>, Error>>()
    }).map_err(Error::external)??;
    let render_seconds = render_started.elapsed().as_secs_f64();
    let catalog_started = Instant::now();
    let (catalog, index) = catalog(&items, &jobs, &results)?;
    let output = request.output;
    write_json(&output, &catalog, false)?;
    if let Some(path) = request.report {
        let reports: BTreeMap<_, _> = jobs.iter().zip(&results).collect();
        let flags: BTreeMap<_, _> = jobs
            .iter()
            .zip(&results)
            .filter_map(|(job, result)| {
                result
                    .alpha
                    .as_deref()
                    .map(|alpha| (job, icon_flags(alpha)))
            })
            .collect();
        let mut rows = Vec::new();
        let mut report_items: Vec<_> = items.iter().collect();
        report_items.sort_by(|a, b| a.form.cmp(&b.form));
        for item in report_items {
            let model = icon_model(item);
            let job = (model.clone().unwrap_or_default(), kind(item).into());
            let result = reports.get(&job).copied();
            let detail = result
                .map(|r| r.detail.clone())
                .unwrap_or_else(|| json!({"error":"category glyph"}));
            let mut row = serde_json::to_value(item).map_err(Error::external)?;
            row["icon"] = index.get(&job).map(|v| json!(v)).unwrap_or(Value::Null);
            for key in ["view", "error", "path", "triangles"] {
                row[key] = detail[key].clone();
            }
            row["skipped"] = detail.get("skipped").cloned().unwrap_or_else(|| json!([]));
            row["flags"] = json!(flags.get(&job).cloned().unwrap_or_default());
            rows.push(row);
        }
        write_json(&path, &json!(rows), true)?;
    }
    Ok(
        json!({"output":output,"icons":catalog["icons"].as_array().map_or(0, Vec::len),
        "primary_forms":form_count(&catalog["forms"]),"fallback_forms":form_count(&catalog["fallback_forms"]),
        "eligible_forms":items.len(),
        "timings":{"inventory":inventory_seconds,"records":collect_seconds,"render":render_seconds,
        "catalog":catalog_started.elapsed().as_secs_f64(),"total":started.elapsed().as_secs_f64()}}),
    )
}

pub const FO4_MASTERS: &[&str] = &[
    "Fallout4.esm",
    "DLCRobot.esm",
    "DLCworkshop01.esm",
    "DLCCoast.esm",
    "DLCworkshop02.esm",
    "DLCworkshop03.esm",
    "DLCNukaWorld.esm",
];

/// Copies each plugin's English string tables to `directory`; FO4 keeps its masters' tables in their BA2s.
pub fn master_strings(data: &GameData, masters: &[PathBuf], directory: &Path) -> Result<PathBuf, Error> {
    std::fs::create_dir_all(directory).map_err(Error::external)?;
    let assets = Assets::new(data)?;
    for plugin in masters {
        let stem = plugin.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
        for suffix in ["strings", "dlstrings", "ilstrings"] {
            let file = format!("{stem}_en.{suffix}");
            if let Some(raw) = assets.read(&format!("strings/{file}"))? {
                std::fs::write(directory.join(file), raw).map_err(Error::external)?;
            }
        }
    }
    Ok(directory.to_path_buf())
}

/// Keeps the forms a listed plugin owns or overrides last: a mod's catalog loads after its masters', so its
/// override's icon wins.
fn retain_plugins(items: &mut Vec<Item>, only: &[String]) {
    let listed = |plugin: &str| only.iter().any(|name| name.eq_ignore_ascii_case(plugin));
    items.retain(|item| listed(&item.plugin) || item.form.split_once(':').is_some_and(|(_, plugin)| listed(plugin)));
}

fn form_count(section: &Value) -> usize {
    section.as_object().map_or(0, |plugins| {
        plugins.values().filter_map(Value::as_object).map(serde_json::Map::len).sum()
    })
}

type Job = (String, String);

fn catalog(
    items: &[Item],
    jobs: &[Job],
    results: &[Rendered],
) -> Result<(Value, BTreeMap<Job, usize>), Error> {
    let mut icons = Vec::new();
    let mut shared = HashMap::new();
    let mut index = BTreeMap::new();
    for (job, result) in jobs.iter().zip(results) {
        if let Some(alpha) = &result.alpha {
            let view = result.detail["view"].as_str().unwrap_or_default();
            index.insert(job.clone(), add_icon(&mut icons, &mut shared, view, alpha)?);
        }
    }
    let mut sorted: Vec<_> = items.iter().collect();
    sorted.sort_by(|a, b| a.form.cmp(&b.form));
    let mut forms = Forms::new();
    let mut fallback_forms = BTreeMap::new();
    for item in sorted {
        let Some(model) = icon_model(item) else {
            continue;
        };
        let Some(&number) = index.get(&(model, kind(item).into())) else {
            continue;
        };
        let Some((object, plugin)) = item.form.split_once(':') else {
            return Err(Error::InvalidData(format!("Invalid icon form: {}", item.form)));
        };
        let section = if item.signature == "WEAP" && !item.thrown {
            &mut fallback_forms
        } else {
            &mut forms
        };
        section
            .entry(plugin.to_string())
            .or_insert_with(BTreeMap::new)
            .insert(object.to_string(), number);
    }
    Ok((v2_catalog(icons, &forms, &fallback_forms), index))
}

pub type Forms = BTreeMap<String, BTreeMap<String, usize>>;

/// Index of `alpha` in `icons`, appending it once per distinct image.
pub fn add_icon(
    icons: &mut Vec<Value>,
    shared: &mut HashMap<Vec<u8>, usize>,
    view: &str,
    alpha: &[u8],
) -> Result<usize, Error> {
    if let Some(&number) = shared.get(alpha) {
        return Ok(number);
    }
    icons.push(json!({"view":view,"alpha":encoded(alpha)?}));
    shared.insert(alpha.to_vec(), icons.len() - 1);
    Ok(icons.len() - 1)
}

pub fn v2_catalog(icons: Vec<Value>, forms: &Forms, fallback_forms: &Forms) -> Value {
    json!({"format":"fusion-item-icons","version":2,"width":128,"height":128,
        "encoding":"zlib-alpha8","icons":icons,"forms":forms,"fallback_forms":fallback_forms})
}

pub fn write_json(path: &Path, value: &Value, pretty: bool) -> Result<(), Error> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(Error::external)?;
    }
    let bytes = if pretty {
        serde_json::to_vec_pretty(value)
    } else {
        serde_json::to_vec(value)
    }.map_err(Error::external)?;
    std::fs::write(path, bytes).map_err(Error::external)
}

pub fn icon_flags(alpha: &[u8]) -> Vec<&'static str> {
    let covered: Vec<_> = alpha
        .iter()
        .enumerate()
        .filter(|(_, v)| **v > 0)
        .map(|(i, _)| i)
        .collect();
    if covered.is_empty() {
        return vec!["empty"];
    }
    let bounds = |pixels: &[usize]| {
        let minx = pixels.iter().map(|i| i % 128).min().unwrap();
        let maxx = pixels.iter().map(|i| i % 128).max().unwrap();
        let miny = pixels.iter().map(|i| i / 128).min().unwrap();
        let maxy = pixels.iter().map(|i| i / 128).max().unwrap();
        (maxx - minx + 1, maxy - miny + 1)
    };
    let (width, height) = bounds(&covered);
    let count = covered.len() as f64;
    let meanx = covered.iter().map(|i| (i % 128) as f64).sum::<f64>() / count;
    let meany = covered.iter().map(|i| (i / 128) as f64).sum::<f64>() / count;
    let mut xx = 0.;
    let mut yy = 0.;
    let mut xy = 0.;
    if covered.len() > 2 {
        for i in &covered {
            let x = (*i % 128) as f64 - meanx;
            let y = (*i / 128) as f64 - meany;
            xx += x * x;
            yy += y * y;
            xy += x * y;
        }
    }
    let disc = ((xx - yy).powi(2) + 4. * xy * xy).sqrt();
    let mut flags = Vec::new();
    if (width.min(height) as f64) < 0.15 * width.max(height) as f64
        || xx + yy - disc < 0.15f64.powi(2) * (xx + yy + disc)
    {
        flags.push("thin");
    }
    if count < 0.03 * 128. * 128. {
        flags.push("tiny");
    }
    if count < 0.08 * (width * height) as f64 {
        flags.push("sparse");
    }
    let mut seen = vec![false; alpha.len()];
    let mut largest = Vec::new();
    for &start in &covered {
        if seen[start] {
            continue;
        }
        let mut pixels = vec![start];
        seen[start] = true;
        let mut at = 0;
        while at < pixels.len() {
            let i = pixels[at];
            at += 1;
            for neighbor in [
                i.checked_sub(128),
                (i + 128 < alpha.len()).then_some(i + 128),
                (i % 128 > 0).then(|| i - 1),
                (i % 128 < 127).then_some(i + 1),
            ]
            .into_iter()
            .flatten()
            {
                if !seen[neighbor] && alpha[neighbor] > 0 {
                    seen[neighbor] = true;
                    pixels.push(neighbor);
                }
            }
        }
        if pixels.len() > largest.len() {
            largest = pixels;
        }
    }
    if (largest.len() as f64) < 0.9 * count {
        flags.push("fragmented");
    }
    let (main_width, main_height) = bounds(&largest);
    if (main_width.max(main_height) as f64) < 0.5 * width.max(height) as f64 {
        flags.push("scattered");
    }
    flags
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(form: &str, signature: &str, model: &str) -> Item {
        Item {
            form: form.into(),
            signature: signature.into(),
            editor_id: String::new(),
            name: "x".into(),
            model: model.into(),
            plugin: String::new(),
            playable: true,
            thrown: false,
            addons: Vec::new(),
            worn: Vec::new(),
        }
    }

    fn rendered(fill: u8) -> Rendered {
        Rendered { detail: json!({"view":"side"}), alpha: Some(vec![fill; 128 * 128]) }
    }

    #[test]
    fn v2_catalog_keys_dedupes_and_splits_weapons() {
        let items = [
            item("000801:MyMod.esp", "MISC", "a.nif"),
            item("000802:MyMod.esp", "MISC", "b.nif"),
            item("000803:MyMod.esp", "WEAP", "c.nif"),
            item("00000F:Fallout4.esm", "MISC", "missing.nif"),
        ];
        let jobs: Vec<Job> = [("a.nif", "item"), ("b.nif", "item"), ("c.nif", "WEAP"), ("missing.nif", "item")]
            .map(|(m, k)| (m.into(), k.into()))
            .into();
        let results = [rendered(255), rendered(255), rendered(40), Rendered { detail: json!({}), alpha: None }];
        let (catalog, _) = catalog(&items, &jobs, &results).unwrap();
        let keys: Vec<_> = catalog.as_object().unwrap().keys().cloned().collect();
        assert_eq!(keys, ["format", "version", "width", "height", "encoding", "icons", "forms", "fallback_forms"]);
        assert_eq!(
            (&catalog["format"], &catalog["version"], &catalog["width"], &catalog["encoding"]),
            (&json!("fusion-item-icons"), &json!(2), &json!(128), &json!("zlib-alpha8"))
        );
        assert_eq!(catalog["icons"].as_array().unwrap().len(), 2);
        assert_eq!(catalog["forms"], json!({"MyMod.esp": {"000801": 0, "000802": 0}}));
        assert_eq!(catalog["fallback_forms"], json!({"MyMod.esp": {"000803": 1}}));
        let alpha = base64::engine::general_purpose::STANDARD.decode(catalog["icons"][1]["alpha"].as_str().unwrap()).unwrap();
        let mut inflated = vec![0u8; 128 * 128 + 1];
        let mut size = inflated.len() as libz_sys::uLongf;
        let status = unsafe { libz_sys::uncompress(inflated.as_mut_ptr(), &mut size, alpha.as_ptr(), alpha.len() as _) };
        assert_eq!((status, size as usize, inflated[0]), (libz_sys::Z_OK, 128 * 128, 40));
    }

    #[test]
    fn plugin_filter_keeps_listed_plugins_forms_and_overrides() {
        let mut overridden = item("000804:Fallout4.esm", "MISC", "b.nif");
        overridden.plugin = "SeventySix.esm".into();
        let mut items = vec![
            item("000801:SeventySix.esm", "MISC", "a.nif"),
            item("000802:Fallout4.esm", "MISC", "a.nif"),
            item("000803:seventysix.ESM", "MISC", "a.nif"),
            overridden,
        ];
        retain_plugins(&mut items, &["SeventySix.esm".into()]);
        let forms: Vec<_> = items.iter().map(|i| i.form.as_str()).collect();
        assert_eq!(forms, ["000801:SeventySix.esm", "000803:seventysix.ESM", "000804:Fallout4.esm"]);
    }
}
