use crate::{commands::ProjectTimeline, thumbnails::clip_path};
use std::{
    fs::File,
    io::BufReader,
    os::unix::fs::OpenOptionsExt,
    path::{Path, PathBuf},
};

/// A removed clip can still exist on disk. Only offer a current, visible timeline entry.
pub(crate) fn resolve(
    output_folder: &Path,
    project: &str,
    filename: &str,
) -> Result<PathBuf, String> {
    let clip = clip_path(output_folder, project, filename)
        .ok_or("The clip is unavailable. Refresh the project and try again.")?;
    let file = File::options()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(clip.with_file_name("timeline.json"))
        .ok()
        .filter(|file| file.metadata().is_ok_and(|meta| meta.is_file()))
        .ok_or("The project timeline is unavailable. Reopen the project and try again.")?;
    let timeline: ProjectTimeline = serde_json::from_reader(BufReader::new(file))
        .map_err(|_| "Could not read the project timeline. Refresh the project and try again.")?;
    if timeline.project_name != project
        || !timeline
            .entries
            .iter()
            .any(|entry| !entry.deleted && entry.filename == filename)
    {
        return Err(
            "The clip is no longer in this project. Refresh the project and try again.".into(),
        );
    }
    Ok(clip)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::{fs, os::unix::fs::symlink};

    #[test]
    fn only_live_recordings_from_the_requested_project_can_be_shared() {
        let root = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
        let project = root.join("Field notes");
        fs::create_dir_all(&project).unwrap();
        let clip = project.join("Take 01.MP4");
        let index = project.join("timeline.json");
        fs::write(&clip, b"take").unwrap();
        let resolve_take = || resolve(&root, "Field notes", "Take 01.MP4");
        assert!(resolve_take().is_err());
        let mut timeline = json!({
            "projectName": "Field notes", "createdAt": "", "lastModified": "",
            "metadata": { "totalVideos": 1, "totalDuration": 100 },
            "entries": [{
                "id": "1", "filename": "Take 01.MP4", "recordedAt": "", "durationMs": 100,
                "aspect_ratio": "9:16", "resolution": { "width": 360, "height": 640 },
                "mic_enabled": false
            }]
        });
        fs::write(&index, timeline.to_string()).unwrap();
        assert_eq!(resolve_take().unwrap(), clip.canonicalize().unwrap());
        fs::write(project.join("unlisted.mov"), b"other").unwrap();
        assert!(resolve(&root, "Field notes", "unlisted.mov").is_err());
        assert!(resolve(&root, "Field notes", "../Field notes/Take 01.MP4").is_err());
        symlink(&project, root.join("Alias")).unwrap();
        assert!(resolve(&root, "Alias", "Take 01.MP4").is_err());
        let other = root.join("other.json");
        fs::rename(&index, &other).unwrap();
        symlink(&other, &index).unwrap();
        assert!(resolve_take().is_err());
        fs::remove_file(&index).unwrap();
        timeline["projectName"] = json!("Other project");
        fs::write(&index, timeline.to_string()).unwrap();
        assert!(resolve_take().is_err());
        timeline["projectName"] = json!("Field notes");
        timeline["entries"][0]["deleted"] = json!(true);
        fs::write(&index, timeline.to_string()).unwrap();
        assert!(resolve_take().is_err());
        fs::remove_dir_all(root).unwrap();
    }
}
