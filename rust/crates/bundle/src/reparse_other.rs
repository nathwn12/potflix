use std::path::Path;

pub(super) fn dir_has_reparse_attribute(_path: &Path) -> bool {
    false
}
