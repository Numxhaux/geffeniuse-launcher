use crate::*;

#[derive(Serialize)]
pub(crate) struct ImportResult {
    pub(crate) instance: Instance,
    pub(crate) manual: Vec<core::packs::ManualFile>,
}

#[tauri::command]
pub(crate) async fn import_pack_file(app: State<'_, App>, handle: AppHandle, path: String) -> R<ImportResult> {
    cancellable(&app, |cancel| import_pack_file_inner(&app, handle, path, cancel)).await
}

pub(crate) async fn import_pack_file_inner(app: &App, handle: AppHandle, path: String, cancel: core::packs::Cancel) -> R<ImportResult> {
    emit_progress(&handle, "prepare", Progress { done: 0, total: 0 });
    let p = std::path::PathBuf::from(path);
    let settings = app.settings.lock().await.clone();
    let conc = settings.parallel_downloads as usize;
    let pc = p.clone();
    let kind = tokio::task::spawn_blocking(move || core::packs::detect(&pc)).await.map_err(err)?.map_err(err)?;
    if cancel.is_cancelled() {
        return Err("cancelled".into());
    }
    let h = handle.clone();
    let prog = move |stage: &str, pr: Progress| emit_progress(&h, stage, pr);
    if kind == "mrpack" {
        let instance = core::packs::import_mrpack(&app.dirs, &app.http, &p, conc, cancel.clone(), prog).await.map_err(err)?;
        emit_progress(&handle, "identify", Progress { done: 0, total: 0 });
        if cancel.run(core::mods::identify(&app.dirs, &app.http, &instance.id)).await.is_err() && cancel.is_cancelled() {
            let _ = core::instance::delete(&app.dirs, &instance.id).await;
            return Err("cancelled".into());
        }
        Ok(ImportResult { instance, manual: vec![] })
    } else {
        let cf = cf_client(&settings)?;
        let r = core::packs::import_curseforge_zip(&app.dirs, &app.http, &cf, &p, conc, cancel, prog).await.map_err(err)?;
        Ok(ImportResult { instance: r.instance, manual: r.manual })
    }
}
