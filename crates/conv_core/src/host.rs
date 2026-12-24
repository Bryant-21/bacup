//! What a rule may ask of the run that raw records cannot answer: the run mapper's EditorID resolution against the
//! target masters, and the translate lane's record codec (decode a source or master record, rewrite its FormKeys
//! through the mapper, encode it for the target). A world without a host answers `None` / an error. Before every call
//! the world hands the host the mappings and strings rules added since the last call; strings the host allocates in
//! the target come back through [`Host::take_strings`].

use crate::error::ConversionError;
use crate::mapper::NamedKey;
use crate::plugin::{Rec, Sig};
use crate::strings::TouchedString;

/// Where [`Host::converted_master_material_swap`] writes `replacement`: with the extension of the
/// master's `original` (a shape the master's conversion made an effect swaps BGEMs).
pub fn replacement_path(replacement: &str, original: &str) -> String {
    match (replacement.rsplit_once('.'), original.rsplit_once('.')) {
        (Some((stem, _)), Some((_, extension))) => format!("{stem}.{extension}"),
        _ => replacement.to_string(),
    }
}

pub trait Host: Send + Sync {
    fn sync(&mut self, mappings: &[(NamedKey, NamedKey)], strings: &[TouchedString]);

    fn take_strings(&mut self) -> Vec<TouchedString>;

    /// The vanilla record the run mapper's `allocate_or_resolve` would pick for `source` by EditorID, with
    /// its remap gates applied.
    fn vanilla_for(&self, source: &NamedKey, editor_id: &str, sig: Sig) -> Option<NamedKey>;

    /// The target-master record with this EditorID and signature, ignoring the remap gates.
    fn find_vanilla(&self, editor_id: &str, sig: Sig) -> Option<NamedKey>;

    /// The source record `source` as the translate lane writes it into the target as `target`.
    fn project_source_record(&mut self, source: &NamedKey, target: &NamedKey) -> Result<Rec, ConversionError>;

    fn source_form_keys(&mut self, source: &NamedKey) -> Result<Vec<NamedKey>, ConversionError>;

    /// The text the decoder reads from the first `sig` subrecord of the source record.
    fn source_text(&mut self, source: &NamedKey, sig: Sig) -> Result<Option<String>, ConversionError>;

    /// The target master's record as the translate lane writes an override of it.
    fn master_record_for_target(&mut self, target: &NamedKey) -> Result<Rec, ConversionError>;

    /// `rec` decoded through the target schema and string tables and encoded again.
    fn encode_target_record(&mut self, rec: Rec) -> Result<Rec, ConversionError>;

    /// `None` when the run has no target asset store or the store lacks the file.
    fn target_asset(&mut self, _relative: &str) -> Result<Option<std::path::PathBuf>, ConversionError> {
        Ok(None)
    }

    /// A user mod's alternate texture on a mesh its converted masters ship (base-game meshes the mod does not ship
    /// itself, so the run never converts them): writes the mod-owned replacement (at [`replacement_path`]) and returns
    /// the master's material of the shape at `index` among the source NIF's geometry, the one the swap names.
    /// `textures` are diffuse, normal, smooth-spec (`Textures\`-relative); material paths are `Materials\`-relative and
    /// `model` is `Meshes\`-relative. `None` when the run converts the mesh or no converted master gives the shape a
    /// material file.
    fn converted_master_material_swap(&mut self, _model: &str, _index: u32, _replacement: &str, _textures: [&str; 3]) -> Result<Option<String>, ConversionError> {
        Ok(None)
    }
}
