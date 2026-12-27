use crate::{fs_watcher::is_video_file, state::AppState};
use std::{
    ffi::{c_char, c_void, CStr, CString, OsStr},
    path::{Path, PathBuf},
};
use tokio::sync::Semaphore;

extern "C" {
    fn pulse_copy_thumbnail(path: *const c_char) -> *mut c_char;
    fn free(ptr: *mut c_void);
}

pub(crate) fn clip_path(root: &Path, project_name: &str, filename: &str) -> Option<PathBuf> {
    for component in [project_name, filename] {
        if Path::new(component).file_name() != Some(OsStr::new(component))
            || component.contains('\\')
        {
            return None;
        }
    }
    let project = root.canonicalize().ok()?.join(project_name);
    let clip = project.join(filename);
    // symlink_metadata inspects each leaf itself rather than following a project or clip link.
    if !is_video_file(&clip)
        || !project.symlink_metadata().ok()?.is_dir()
        || !clip.symlink_metadata().ok()?.is_file()
    {
        return None;
    }
    Some(clip)
}

fn preview(file: &Path) -> Option<String> {
    let path = CString::new(file.to_str()?).ok()?;
    // The bridge borrows path only for the call and returns a strdup-owned base64 string.
    unsafe {
        let encoded = pulse_copy_thumbnail(path.as_ptr());
        if encoded.is_null() {
            return None;
        }
        let data = format!(
            "data:image/jpeg;base64,{}",
            CStr::from_ptr(encoded).to_string_lossy()
        );
        free(encoded.cast());
        Some(data)
    }
}

#[tauri::command]
pub async fn clip_thumbnail(
    state: tauri::State<'_, AppState>,
    project_name: String,
    filename: String,
) -> Result<Option<String>, ()> {
    // Opening a long timeline must not start one video decoder per clip at once.
    static DECODERS: Semaphore = Semaphore::const_new(2);
    let permit = DECODERS.acquire().await.map_err(|_| ())?;
    let root = state.output_folder.lock().map_err(|_| ())?.clone();
    tokio::task::spawn_blocking(move || {
        let _permit = permit;
        preview(&clip_path(&root, &project_name, &filename)?)
    })
    .await
    .map_err(|_| ())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, os::unix::fs::symlink};

    #[test]
    fn preview_is_limited_to_real_clip_files_inside_the_selected_project() {
        let root = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
        let project = root.join("Project");
        fs::create_dir_all(&project).unwrap();
        fs::write(project.join("sample.MP4"), b"unfinished").unwrap();
        fs::write(project.join("timeline.json"), b"{}").unwrap();
        symlink(&project, root.join("Alias")).unwrap();
        symlink(project.join("sample.MP4"), project.join("link.mp4")).unwrap();
        let clip = clip_path(&root, "Project", "sample.MP4").unwrap();
        assert!(preview(&clip).is_none());
        for (name, filename) in [
            ("Alias", "sample.MP4"),
            ("Project", "link.mp4"),
            ("Project", "timeline.json"),
            ("Project", "../Project/sample.MP4"),
            ("Project", "/sample.MP4"),
            ("../Project", "sample.MP4"),
        ] {
            assert!(clip_path(&root, name, filename).is_none());
        }
        fs::remove_dir_all(root).unwrap();
    }
}
