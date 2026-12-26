//! 使用者資料夾的位置。
use std::path::{Path, PathBuf};

/// `%USERPROFILE%` 底下的使用者資料夾
pub fn locate(profile: &Path) -> PathBuf {
    profile.join(".chuanye")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_folder_is_chuanye_and_is_not_created_in_advance() {
        let profile = std::env::temp_dir().join(format!("chuanye-profile-{}", std::process::id()));
        assert_eq!(locate(&profile), profile.join(".chuanye"));
        assert!(!profile.join(".chuanye").exists());
    }
}
