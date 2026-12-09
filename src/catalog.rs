//! Presentation-only categories and filtering; source groups are never rewritten.
use std::path::PathBuf;
pub const CATEGORIES: [&str; 9] = [
    "Все категории",
    "Изображения",
    "Музыка и ноты",
    "Видео",
    "Документы и текст",
    "Таблицы и базы",
    "Архивы и образы",
    "Специальные форматы",
    "Смысловой поиск",
];
pub fn category(method: &str) -> usize {
    if method.starts_with("semantic-") {
        8
    } else if method.starts_with("image-") || method.starts_with("svg-") || method == "animation" {
        1
    } else if method.starts_with("audio-")
        || method.starts_with("midi-")
        || method.starts_with("musicxml-")
        || method.starts_with("playlist-")
    {
        2
    } else if method.starts_with("video-") {
        3
    } else if method.starts_with("table-") || method.starts_with("sqlite-") {
        5
    } else if method.starts_with("archive-") || method == "disk-tree" {
        6
    } else if method.starts_with("font-") || method.starts_with("mesh-") || method == "geo-route" {
        7
    } else {
        4
    }
}
pub fn visible_groups(groups: &[Vec<PathBuf>], filter: &str) -> Vec<usize> {
    let filter = filter.trim().to_lowercase();
    groups
        .iter()
        .enumerate()
        .filter(|(_, group)| {
            filter.is_empty()
                || group
                    .iter()
                    .any(|path| path.to_string_lossy().to_lowercase().contains(&filter))
        })
        .map(|(index, _)| index)
        .collect()
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn filtering_preserves_original_group_indices() {
        let groups = vec![
            vec![PathBuf::from("D:/Музыка/a.FLAC")],
            vec![PathBuf::from("E:/b.png")],
        ];
        assert_eq!(visible_groups(&groups, "flac"), vec![0]);
        assert_eq!(visible_groups(&groups, "МУЗЫКА"), vec![0]);
        assert_eq!(visible_groups(&groups, ""), vec![0, 1]);
        assert!(visible_groups(&groups, "missing").is_empty());
    }
    #[test]
    fn every_method_has_a_display_category() {
        for method in crate::content::methods() {
            assert!((1..CATEGORIES.len()).contains(&category(&method.id)));
        }
        assert_eq!(category("semantic-audio"), 8);
        assert_eq!(category("audio-fragment"), 2);
    }
}
