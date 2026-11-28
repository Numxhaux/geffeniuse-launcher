use crate::instance;
use crate::paths::Dirs;
use anyhow::Result;
use serde::Serialize;

#[derive(Serialize, Clone, Debug)]
pub struct Shot {
    pub instance_id: String,
    pub instance_name: String,
    pub file: String,
    pub modified: u64,
    pub size: u64,
}

pub async fn list(dirs: &Dirs) -> Result<Vec<Shot>> {
    let instances = instance::list(dirs).await?;
    let dirs = dirs.clone();
    tokio::task::spawn_blocking(move || {
        let mut out = Vec::new();
        for inst in instances {
            let dir = instance::game_dir(&dirs, &inst.id).join("screenshots");
            let Ok(rd) = std::fs::read_dir(&dir) else { continue };
            for entry in rd.flatten() {
                let name = entry.file_name().to_string_lossy().into_owned();
                if !is_image(&name) {
                    continue;
                }
                let Ok(m) = entry.metadata() else { continue };
                let modified = m.modified().ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map_or(0, |d| d.as_secs());
                out.push(Shot {
                    instance_id: inst.id.clone(),
                    instance_name: inst.name.clone(),
                    file: name,
                    modified,
                    size: m.len(),
                });
            }
        }
        out.sort_by_key(|x| std::cmp::Reverse(x.modified));
        out
    })
    .await
    .map_err(anyhow::Error::from)
}

pub fn is_image(name: &str) -> bool {
    let l = name.to_ascii_lowercase();
    crate::paths::file_name_ok(name) && (l.ends_with(".png") || l.ends_with(".webp") || l.ends_with(".jpg"))
}

/// Resolve a screenshot to an on-disk path, rejecting anything that is not a plain file name.
pub fn path_of(dirs: &Dirs, instance_id: &str, file: &str) -> Result<std::path::PathBuf> {
    if !crate::paths::valid_id(instance_id) || !is_image(file) {
        anyhow::bail!("bad screenshot reference");
    }
    Ok(instance::game_dir(dirs, instance_id).join("screenshots").join(file))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names() {
        assert!(is_image("2026-10-28_10.00.00.png"));
        assert!(!is_image("../x.png"));
        assert!(!is_image("a/b.png"));
        assert!(!is_image("x.exe"));
    }

    #[tokio::test]
    async fn list_returns_renamed_instance_name() {
        let tmp = std::env::temp_dir().join(format!("gn-shots-{}", uuid::Uuid::new_v4()));
        let dirs = Dirs::new(&tmp);
        let inst = instance::create(&dirs, "Original Pack", "1.21.1", instance::Loader::Fabric, None, None).await.unwrap();
        let shot_dir = instance::game_dir(&dirs, &inst.id).join("screenshots");
        tokio::fs::create_dir_all(&shot_dir).await.unwrap();
        tokio::fs::write(shot_dir.join("2026-11-27_10.00.00.png"), b"\x89PNG\r\n\x1a\n").await.unwrap();
        instance::rename(&dirs, &inst.id, "Neuer Packname").await.unwrap();

        let shots = list(&dirs).await.unwrap();
        assert_eq!(shots.len(), 1);
        let json = serde_json::to_value(&shots[0]).unwrap();
        assert_eq!(json["instance_id"], inst.id);
        assert_eq!(json["instance_name"], "Neuer Packname");
        let _ = std::fs::remove_dir_all(tmp);
    }
}
