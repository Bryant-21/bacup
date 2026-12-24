use keyvalues_parser::{Obj, Value, Vdf};
use std::collections::BTreeMap;
use std::str;

use crate::error::Error;

#[derive(Debug)]
pub struct Manifest {
    pub branch: String,
    pub gid: String,
    pub size: String,
    pub download: String,
    pub encrypted: bool,
}

impl Manifest {
    pub fn gid(&self) -> Option<u64> {
        self.gid.parse::<u64>().ok()
    }
}

#[derive(Debug)]
pub struct Branch {
    pub name: String,
    pub description: Option<String>,
    pub build_id: u32,
    pub time_updated: Option<u64>,
}

#[derive(Debug)]
pub struct Depot {
    pub depot_id: u32,
    pub manifests: Vec<Manifest>,
    /// Scalar keys of the depot entry (`depotfromapp`, `sharedinstall`, ...) and of its `config` block
    /// (`config/oslist`, `config/language`, ...).
    pub properties: BTreeMap<String, String>,
}

impl Depot {
    pub fn new(depot_id: u32) -> Self {
        Self {
            depot_id,
            manifests: Vec::new(),
            properties: BTreeMap::new(),
        }
    }

    pub fn property(&self, key: &str) -> Option<&str> {
        self.properties.get(key).map(String::as_str)
    }

    fn parse_manifests(&mut self, value: &[Value<'_>], r#type: &str) -> Result<(), Error> {
        if let Some(manifests_map) = value
            .first()
            .ok_or(Error::NoneOption)?
            .get_obj()
            .ok_or(Error::NoneOption)?
            .get(r#type)
        {
            for (key, value) in &manifests_map
                .first()
                .ok_or(Error::NoneOption)?
                .get_obj()
                .ok_or(Error::NoneOption)?
                .0
            {
                let data = value
                    .first()
                    .ok_or(Error::NoneOption)?
                    .get_obj()
                    .ok_or(Error::NoneOption)?;
                self.manifests.push(Manifest {
                    branch: key.to_string(),
                    gid: data
                        .get("gid")
                        .and_then(|v| v[0].get_str())
                        .unwrap_or_default()
                        .to_string(),
                    size: data
                        .get("size")
                        .and_then(|v| v[0].get_str())
                        .unwrap_or_default()
                        .to_string(),
                    download: data
                        .get("download")
                        .and_then(|v| v[0].get_str())
                        .unwrap_or_default()
                        .to_string(),
                    encrypted: r#type.starts_with("encrypted"),
                })
            }
        }
        Ok(())
    }

    pub fn vdf_parse(&mut self, value: &[Value<'_>]) -> Result<(), Error> {
        if let Some(obj) = value.first().and_then(Value::get_obj) {
            scalars(obj, "", &mut self.properties);
            if let Some(config) = obj.get("config").and_then(|v| v.first()).and_then(Value::get_obj) {
                scalars(config, "config/", &mut self.properties);
            }
        }
        self.parse_manifests(value, "manifests")?;
        self.parse_manifests(value, "encryptedmanifests")?;
        Ok(())
    }
}

fn scalars(obj: &Obj<'_>, prefix: &str, out: &mut BTreeMap<String, String>) {
    for (key, values) in obj.iter() {
        if let Some(text) = values.first().and_then(Value::get_str) {
            out.insert(format!("{prefix}{key}"), text.to_string());
        }
    }
}

#[derive(Debug)]
pub struct AppDepots {
    pub app_id: u32,
    pub app_name: Option<String>,
    pub depots: Vec<Depot>,
    pub branches: Vec<Branch>,
}

impl AppDepots {
    pub fn new(app_id: u32) -> Self {
        Self {
            app_id,
            app_name: None,
            depots: Vec::new(),
            branches: Vec::new(),
        }
    }

    pub fn vdf_parse(&mut self, buffer: &[u8]) -> Result<(), Error> {
        if let Ok(vdf) = str::from_utf8(buffer) {
            let kv = keyvalues_parser::parse(vdf).map(Vdf::from)?;
            let appinfo = kv
                .value
                .get_obj()
                .ok_or(Error::Unexpected("failed to get appinfo value".to_string()))?;
            self.app_name = appinfo
                .get("common")
                .ok_or(Error::Unexpected("no appinfo.common key".to_string()))?
                .first()
                .ok_or(Error::Unexpected(
                    "no first entry of appinfo.common".to_string(),
                ))?
                .get_obj()
                .ok_or(Error::Unexpected(
                    "failed to get appinfo.common body".to_string(),
                ))?
                .get("name")
                .ok_or(Error::Unexpected("no appinfo.common.name key".to_string()))?
                .first()
                .map(|s| s.to_string());
            let depots_map = &appinfo
                .get("depots")
                .ok_or(Error::Unexpected("no depots key".to_string()))?
                .first()
                .ok_or(Error::Unexpected(
                    "no first entry of depots object".to_string(),
                ))?
                .get_obj()
                .ok_or(Error::Unexpected(
                    "failed to get depots body object".to_string(),
                ))?
                .0;
            for (key, value) in depots_map {
                if let Ok(depot_id) = key.parse::<u32>() {
                    let mut depot = Depot::new(depot_id);
                    depot.vdf_parse(value)?;
                    self.depots.push(depot);
                } else if key == "branches" {
                    let branches = value.first().and_then(Value::get_obj).ok_or(Error::NoneOption)?;
                    for (name, value) in branches.iter() {
                        let Some(branch) = value.first().and_then(Value::get_obj) else { continue };
                        let text = |key: &str| branch.get(key).and_then(|v| v.first()).and_then(Value::get_str);
                        self.branches.push(Branch {
                            name: name.to_string(),
                            description: text("description").map(str::to_string),
                            build_id: text("buildid").and_then(|v| v.parse().ok()).unwrap_or_default(),
                            time_updated: text("timeupdated").and_then(|v| v.parse().ok()),
                        });
                    }
                }
            }
        }

        Ok(())
    }
}
