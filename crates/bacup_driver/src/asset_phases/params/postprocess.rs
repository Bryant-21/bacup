use serde::Serialize;


#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct PostprocessParams {
    pub source_archive_dirs: Vec<String>,
}
