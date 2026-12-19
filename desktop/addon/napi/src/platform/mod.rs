pub mod windows_image_file;

pub(crate) fn valid_suffix(id: &str) -> bool {
    !cfg!(windows) || !id.ends_with('.')
}
