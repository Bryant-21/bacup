//! Publishing a release zip to Nexus Mods with the v3 API (https://api.nexusmods.com/openapi.yaml): a new version of the
//! mod's main file (the old one archived) and the version's changelog.

use base64::Engine as _;
use md5::{Digest, Md5};
use serde_json::{Value, json};
use std::fmt::Write as _;
use std::fs;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;
use std::time::{Duration, Instant};

const API: &str = "https://api.nexusmods.com/v3";
const SINGLE_PART_LIMIT: u64 = 100 * 1024 * 1024;

pub type Emit<'a> = &'a mut dyn FnMut(&str);

#[derive(Debug)]
pub struct NexusMod {
    pub folder: &'static str,
    /// The v3 mod id (`GET /team-mods` lists them).
    pub mod_uid: &'static str,
    /// The id in the page's URL, nexusmods.com/fallout4/mods/<id>.
    pub game_scoped_id: &'static str,
    /// `<notes>/<notes>.md` holds the version's changelog.
    pub notes: &'static str,
    /// The name each new version of the main file gets.
    pub file_name: &'static str,
}

// Patch collections (B21_VehiclesPatches) are not here: their page holds one file per patch, not one main file.
pub const MODS: &[NexusMod] = &[
    NexusMod { folder: "fusion-framework-fo4", mod_uid: "4943507469095", game_scoped_id: "111399", notes: "FusionFramework", file_name: "Fusion Framework" },
    NexusMod { folder: "fusion-hud-fo4", mod_uid: "4943507469825", game_scoped_id: "112129", notes: "FusionHUD", file_name: "Fusion Hud" },
    NexusMod { folder: "fusion-map-fo4", mod_uid: "4943507469832", game_scoped_id: "112136", notes: "FusionMap", file_name: "Fusion Map" },
    NexusMod { folder: "fusion-tools-fo4", mod_uid: "4943507469711", game_scoped_id: "112015", notes: "FusionTools", file_name: "Fusion Tools" },
    NexusMod { folder: "B21_Vehicles", mod_uid: "4943507469826", game_scoped_id: "112130", notes: "B21_Vehicles", file_name: "Fusion Vehicles" },
    NexusMod { folder: "B21_DestructibleWorld", mod_uid: "4943507470215", game_scoped_id: "112519", notes: "B21_DestructibleWorld", file_name: "Destructible World" },
    NexusMod { folder: "B21_DualWield", mod_uid: "4943507469827", game_scoped_id: "112131", notes: "B21_DualWield", file_name: "Dual Wielding" },
    NexusMod { folder: "B21_CND", mod_uid: "4943507470424", game_scoped_id: "112728", notes: "B21_CND", file_name: "Fusion Condition" },
    NexusMod { folder: "B21_Challenges", mod_uid: "4943507470422", game_scoped_id: "112726", notes: "B21_Challenges", file_name: "Fusion Challenges" },
    NexusMod { folder: "B21_Teams", mod_uid: "4943507470349", game_scoped_id: "112653", notes: "B21_Teams", file_name: "Fusion Teams" },
    NexusMod { folder: "B21_Holsters", mod_uid: "4943507470423", game_scoped_id: "112727", notes: "B21_Holsters", file_name: "Fusion Holsters" },
    NexusMod { folder: "B21_FoodSpoilage", mod_uid: "4943507470483", game_scoped_id: "112787", notes: "B21_FoodSpoilage", file_name: "Food Spoilage" },
    NexusMod { folder: "B21_TheBank", mod_uid: "4943507462351", game_scoped_id: "104655", notes: "B21_TheBank", file_name: "The Bank" },
    NexusMod { folder: "B21_Transmog", mod_uid: "4943507470482", game_scoped_id: "112786", notes: "B21_Transmog", file_name: "Fusion Transmog" },
    NexusMod { folder: "B21_Respawn", mod_uid: "4943507470484", game_scoped_id: "112788", notes: "B21_Respawn", file_name: "Death and Respawning" },
    NexusMod { folder: "B21_Legendary", mod_uid: "4943507470485", game_scoped_id: "112789", notes: "B21_Legendary", file_name: "Multi Star Legendaries" },
    NexusMod { folder: "B21_ItemLevels", mod_uid: "4943507470481", game_scoped_id: "112785", notes: "B21_ItemLevels", file_name: "Item Levels" },
    NexusMod { folder: "B21_TalesFromAppalachia", mod_uid: "4943507469824", game_scoped_id: "112128", notes: "B21_TalesFromAppalachia", file_name: "Tales from Appalachia" },
    NexusMod { folder: "fusion-papyrus-fo4", mod_uid: "4943507469828", game_scoped_id: "112132", notes: "FusionPapyrus", file_name: "Fusion Papyrus" },
    NexusMod { folder: "B21_LegendsOfTheWasteland", mod_uid: "4943507469829", game_scoped_id: "112133", notes: "B21_LegendsOfTheWasteland", file_name: "Legends of the Wasteland" },
    NexusMod { folder: "B21_NorthernFables", mod_uid: "4943507469831", game_scoped_id: "112135", notes: "B21_NorthernFables", file_name: "Northern Fables" },
    NexusMod { folder: "B21_ToTheStars", mod_uid: "4943507469830", game_scoped_id: "112134", notes: "B21_ToTheStars", file_name: "To The Stars" },
    NexusMod { folder: "B21_LondonImmigration", mod_uid: "4943507469834", game_scoped_id: "112138", notes: "B21_LondonImmigration", file_name: "London Immigration" },
    NexusMod { folder: "B21_VertibirdTravel", mod_uid: "4943507470951", game_scoped_id: "113255", notes: "B21_VertibirdTravel", file_name: "Vertibird Travel" },
];

/// The converter: no mod folder, so `modkit mod publish` leaves it out (`examples/publish_bacup.rs`).
pub const BACUP: NexusMod = NexusMod { folder: "bacup", mod_uid: "4943507469823", game_scoped_id: "112127", notes: "BACUP", file_name: "B.A.C.U.P." };

pub fn find(folder: &str) -> Option<&'static NexusMod> {
    MODS.iter().find(|m| m.folder.eq_ignore_ascii_case(folder))
}

/// The Nexus changelog of a release-notes file: one entry per line, the bullets of its New, Works with, Fixed and
/// Changed sections, each section after a `<title>:` line. A file without sections is one list, and every bullet
/// counts. A nested bullet keeps its `- `.
pub fn changelog_from_markdown(markdown: &str) -> String {
    const KEPT: [&str; 4] = ["new", "works with", "fixed", "changed"];
    let mut out = String::new();
    let section = |line: &str| -> Option<String> {
        let title = line.strip_prefix("**").and_then(|t| t.strip_suffix("**")).or_else(|| line.strip_prefix("## "))?;
        Some(title.to_string())
    };
    let mut keep = !markdown.lines().any(|line| section(line.trim()).is_some());
    for line in markdown.lines() {
        let trimmed = line.trim();
        if let Some(title) = section(trimmed) {
            let lower = title.trim().to_ascii_lowercase();
            keep = KEPT.iter().any(|k| lower == *k || lower.starts_with(&format!("{k} ")));
            if keep {
                let _ = writeln!(out, "{}:", title.trim());
            }
            continue;
        }
        // A file of several mods' notes: only the first mod's.
        if trimmed == "---" || (trimmed.starts_with("# ") && !out.is_empty()) {
            break;
        }
        let Some(item) = trimmed.strip_prefix("- ").or_else(|| trimmed.strip_prefix("* ")) else { continue };
        if keep {
            let nested = line.starts_with([' ', '\t']);
            let _ = writeln!(out, "{}{}", if nested { "- " } else { "" }, item.trim());
        }
    }
    out.trim_end().to_string()
}

pub struct Client {
    http: reqwest::blocking::Client,
    key: String,
}

#[derive(Debug, Clone)]
pub struct Plan {
    pub mod_uid: String,
    pub mod_name: String,
    pub version: String,
    pub file_name: String,
    /// The page's main file, `None` while the page has no file yet.
    pub file_id: Option<String>,
    /// The main file's newest version: `(name, version)`.
    pub live: (String, String),
    live_primary: bool,
    live_mod_managers: bool,
    pub uploaded: bool,
    pub changelog_posted: bool,
}

impl Client {
    /// The key is `NEXUS_API_KEY` in the workspace `.env`.
    pub fn from_env(project_root: &Path) -> Result<Self, String> {
        let env = project_root.join(".env");
        let values = mk_core::env_sync::parse_env_file(&env).map_err(|e| format!("{}: {e}", env.display()))?;
        let key = mk_core::env_sync::env_value(&values, "NEXUS_API_KEY").map(str::trim).filter(|k| !k.is_empty());
        let key = key.ok_or_else(|| format!("NEXUS_API_KEY is not set in {}", env.display()))?;
        // Uploads of hundreds of MiB outlast reqwest's default 30 s.
        let http = reqwest::blocking::Client::builder().timeout(None).user_agent("modkit").build().map_err(|e| e.to_string())?;
        Ok(Self { http, key: key.to_string() })
    }

    fn call(&self, method: reqwest::Method, path: &str, body: Option<&Value>) -> Result<Value, String> {
        let mut request = self.http.request(method.clone(), format!("{API}{path}")).header("apikey", &self.key).header("accept", "application/json");
        if let Some(body) = body {
            request = request.header("content-type", "application/json").body(body.to_string());
        }
        let response = request.send().map_err(|e| format!("{method} {path}: {e}"))?;
        let status = response.status();
        let text = response.text().unwrap_or_default();
        if !status.is_success() {
            return Err(format!("{method} {path}: {status} {text}"));
        }
        if text.trim().is_empty() { Ok(Value::Null) } else { serde_json::from_str(&text).map_err(|e| format!("{method} {path}: {e}")) }
    }

    fn get(&self, path: &str) -> Result<Value, String> {
        self.call(reqwest::Method::GET, path, None)
    }

    fn post(&self, path: &str, body: &Value) -> Result<Value, String> {
        self.call(reqwest::Method::POST, path, Some(body))
    }

    /// GETs only.
    pub fn plan(&self, entry: &NexusMod, version: &str) -> Result<Plan, String> {
        let uid = entry.mod_uid;
        let mod_name = self.get(&format!("/mods/{uid}"))?["data"]["name"].as_str().unwrap_or_default().to_string();
        let files = self.get(&format!("/mods/{uid}/files"))?;
        let mut mains = Vec::new();
        for file in files["data"]["mod_files"].as_array().into_iter().flatten().filter(|f| f["is_active"] == true) {
            let id = file["id"].as_str().unwrap_or_default();
            let versions = self.get(&format!("/mod-files/{id}/versions"))?;
            let newest = versions["data"]["versions"].as_array().into_iter().flatten().max_by(|a, b| a["uploaded_at"].as_str().cmp(&b["uploaded_at"].as_str()));
            if let Some(newest) = newest.filter(|v| v["category"] == "main") {
                mains.push((id.to_string(), newest.clone()));
            }
        }
        let (file_id, newest) = match mains.as_slice() {
            [] => (None, Value::Null),
            [(id, newest)] => (Some(id.clone()), newest.clone()),
            _ => return Err(format!("{mod_name} ({uid}) has {} main files; expected one", mains.len())),
        };
        let text = |v: &Value| v.as_str().unwrap_or_default().to_string();
        let live = (text(&newest["name"]), text(&newest["version"]));
        Ok(Plan {
            mod_uid: uid.to_string(),
            mod_name,
            version: version.to_string(),
            file_name: entry.file_name.to_string(),
            live_primary: file_id.is_none() || newest["is_primary"] == true,
            // A mod manager takes BACUP for a mod and installs only part of the program.
            live_mod_managers: uid != BACUP.mod_uid && newest["supports_mod_managers"] != false,
            file_id,
            uploaded: live.1 == version,
            live,
            changelog_posted: self.changelog_versions(uid)?.iter().any(|v| v == version),
        })
    }

    fn changelog_versions(&self, uid: &str) -> Result<Vec<String>, String> {
        let mut versions = Vec::new();
        for page in 1.. {
            let response = self.get(&format!("/mods/{uid}/changelogs?page={page}&page_size=50"))?;
            let data = response["data"].as_array().cloned().unwrap_or_default();
            versions.extend(data.iter().filter_map(|c| c["version"].as_str().map(str::to_string)));
            if data.is_empty() || versions.len() as u64 >= response["meta"]["total_count"].as_u64().unwrap_or(0) {
                break;
            }
        }
        Ok(versions)
    }

    /// Uploads `zip` as the main file's new version, or as a page's first file, unless it already is, then posts
    /// `changelog` unless the version has one. A rerun after a failure picks up at the step that failed.
    pub fn publish(&self, plan: &Plan, zip: &Path, changelog: &str, emit: Emit) -> Result<(), String> {
        if !plan.uploaded {
            let upload_id = self.upload(zip, emit).map_err(|e| format!("upload of {}: {e}", zip.display()))?;
            let mut body = json!({
                "upload_id": upload_id,
                "name": plan.file_name,
                "version": plan.version,
                "file_category": "main",
                "update_mod_version": true,
                "primary_mod_manager_download": plan.live_primary,
                "allow_mod_manager_download": plan.live_mod_managers,
            });
            match &plan.file_id {
                Some(id) => {
                    body["archive_existing_file"] = json!(true);
                    self.post(&format!("/mod-files/{id}/versions"), &body).map_err(|e| format!("new file version: {e}"))?;
                }
                None => {
                    body["mod_id"] = json!(plan.mod_uid);
                    self.post("/mod-files", &body).map_err(|e| format!("first file: {e}"))?;
                }
            }
            emit(&format!("{}: {} {} is the main file", plan.mod_name, plan.file_name, plan.version));
        }
        if !plan.changelog_posted && !changelog.trim().is_empty() {
            let body = json!({ "version": plan.version, "changelog": changelog.trim() });
            self.post(&format!("/mods/{}/changelogs", plan.mod_uid), &body).map_err(|e| format!("changelog: {e}"))?;
            emit(&format!("{}: changelog {} posted", plan.mod_name, plan.version));
        }
        Ok(())
    }

    fn upload(&self, zip: &Path, emit: Emit) -> Result<String, String> {
        let filename = zip.file_name().unwrap_or_default().to_string_lossy().into_owned();
        let size = fs::metadata(zip).map_err(|e| e.to_string())?.len();
        let id = if size > SINGLE_PART_LIMIT {
            self.upload_multipart(zip, &filename, size, emit)?
        } else {
            let bytes = fs::read(zip).map_err(|e| e.to_string())?;
            let digest = Md5::digest(&bytes);
            let hex: String = digest.iter().map(|b| format!("{b:02x}")).collect();
            let created = self.post("/uploads", &json!({ "size_bytes": size, "filename": filename, "md5": hex }))?;
            let url = created["data"]["presigned_url"].as_str().ok_or("no presigned_url")?;
            emit(&format!("Uploading {filename} ({size} bytes)..."));
            let response = self
                .http
                .put(url)
                // Part of the URL's signature, though the API description leaves it out.
                .header("Content-Type", "application/octet-stream")
                .header("Content-Disposition", format!("attachment; filename=\"{filename}\""))
                .header("Content-MD5", base64::engine::general_purpose::STANDARD.encode(digest))
                .body(bytes)
                .send()
                .map_err(|e| e.to_string())?;
            if !response.status().is_success() {
                return Err(format!("PUT: {} {}", response.status(), response.text().unwrap_or_default()));
            }
            id_of(&created)?
        };
        self.post(&format!("/uploads/{id}/finalise"), &json!({}))?;
        let start = Instant::now();
        while self.get(&format!("/uploads/{id}"))?["data"]["state"] != "available" {
            if start.elapsed() > Duration::from_secs(900) {
                return Err(format!("upload {id} not available after 15 minutes"));
            }
            std::thread::sleep(Duration::from_secs(3));
        }
        Ok(id)
    }

    // shortcut: no crc64nvme check on the assembled file (optional in the API); add it if Nexus makes it required.
    fn upload_multipart(&self, zip: &Path, filename: &str, size: u64, emit: Emit) -> Result<String, String> {
        let created = self.post("/uploads/multipart", &json!({ "size_bytes": size, "filename": filename }))?;
        let data = &created["data"];
        let part_size = data["part_size_bytes"].as_u64().filter(|s| *s > 0).ok_or("no part_size_bytes")?;
        let urls: Vec<&str> = data["part_presigned_urls"].as_array().into_iter().flatten().filter_map(Value::as_str).collect();
        let complete = data["complete_presigned_url"].as_str().ok_or("no complete_presigned_url")?;
        let mut file = fs::File::open(zip).map_err(|e| e.to_string())?;
        let mut xml = String::from("<CompleteMultipartUpload>");
        for (index, url) in urls.iter().enumerate() {
            let mut part = Vec::new();
            file.seek(SeekFrom::Start(index as u64 * part_size)).map_err(|e| e.to_string())?;
            (&mut file).take(part_size).read_to_end(&mut part).map_err(|e| e.to_string())?;
            emit(&format!("Uploading {filename} part {}/{} ...", index + 1, urls.len()));
            let response = self.http.put(*url).body(part).send().map_err(|e| e.to_string())?;
            if !response.status().is_success() {
                return Err(format!("part {}: {} {}", index + 1, response.status(), response.text().unwrap_or_default()));
            }
            let etag = response.headers().get("ETag").and_then(|v| v.to_str().ok()).ok_or_else(|| format!("part {} has no ETag", index + 1))?;
            let _ = write!(xml, "<Part><PartNumber>{}</PartNumber><ETag>{etag}</ETag></Part>", index + 1);
        }
        xml.push_str("</CompleteMultipartUpload>");
        let response = self.http.post(complete).header("content-type", "application/xml").body(xml).send().map_err(|e| e.to_string())?;
        if !response.status().is_success() {
            return Err(format!("complete: {} {}", response.status(), response.text().unwrap_or_default()));
        }
        id_of(&created)
    }
}

fn id_of(created: &Value) -> Result<String, String> {
    created["data"]["id"].as_str().map(str::to_string).ok_or_else(|| "upload has no id".to_string())
}

impl Plan {
    pub fn describe(&self, zip: &Path, changelog: &str) -> String {
        let mut text = format!("{} (mod {})\n  zip: {}\n", self.mod_name, self.mod_uid, zip.display());
        let (name, version) = &self.live;
        let _ = match &self.file_id {
            None => writeln!(text, "  first file of this page: {} {}", self.file_name, self.version),
            Some(id) if self.uploaded => writeln!(text, "  file {id}: already {name} {version}, no upload"),
            Some(id) => writeln!(text, "  file {id}: {name} {version} -> {} {} (old version archived)", self.file_name, self.version),
        };
        if self.changelog_posted {
            let _ = writeln!(text, "  changelog {}: already posted, skipped", self.version);
        } else if changelog.trim().is_empty() {
            let _ = writeln!(text, "  changelog {}: none given, nothing posted", self.version);
        } else {
            let _ = writeln!(text, "  changelog {}:", self.version);
            for line in changelog.lines() {
                let _ = writeln!(text, "    | {line}");
            }
        }
        text
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn changelog_keeps_the_four_sections_as_lines() {
        let md = "# Fusion Map 2.2.0\n\n**New**\n- added fonts\n  - per element\n\n**For mod authors**\n- an API\n\n\
                  **Works with**\n- FallUI HUD\n\n**Fixed (2 bugs)**\n- fixed a crash\n* fixed a freeze\n\n**Changed**\n- needs Framework 2.2.0\n\n---\n\n# Other\n\n**New**\n- not this\n";
        assert_eq!(
            changelog_from_markdown(md),
            "New:\nadded fonts\n- per element\nWorks with:\nFallUI HUD\nFixed (2 bugs):\nfixed a crash\nfixed a freeze\nChanged:\nneeds Framework 2.2.0"
        );
        assert_eq!(changelog_from_markdown("# X\n\n**For converted games (BACUP)**\n- a\n"), "");
        assert_eq!(changelog_from_markdown("# Fusion Map 3.1.0\n\n- added fonts\n- 1 bug fixed\n\n---\n\n# Other\n- b\n"), "added fonts\n1 bug fixed");
    }
}
