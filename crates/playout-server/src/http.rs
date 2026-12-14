//! HTTP: upload dei media e miniature.

use std::fmt::Display;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use axum::Json;
use axum::body::Body;
use axum::extract::{Path as UrlPath, Query, State};
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};
use futures_util::StreamExt;
use playout_core::project;
use serde::Deserialize;
use tokio::io::AsyncWriteExt;

use crate::app::App;

type HttpResult<T> = Result<T, (StatusCode, String)>;

fn fail(code: StatusCode, e: impl Display) -> (StatusCode, String) {
    (code, format!("{e:#}"))
}

/// `GET /thumbs/<id media>.jpg`
pub(crate) async fn thumb(State(app): State<Arc<App>>, UrlPath(file): UrlPath<String>) -> Response {
    match file.strip_suffix(".jpg").filter(|id| is_id(id)) {
        Some(id) => jpeg(project::thumb_path(&app.dir, id)).await,
        None => StatusCode::NOT_FOUND.into_response(),
    }
}

/// `GET /pages/<id media>/<pagina>.jpg`: miniatura di una pagina di un deck, da 1.
pub(crate) async fn page(
    State(app): State<Arc<App>>,
    UrlPath((id, file)): UrlPath<(String, String)>,
) -> Response {
    let number = file
        .strip_suffix(".jpg")
        .and_then(|n| n.parse::<u32>().ok());
    match number.filter(|_| is_id(&id)) {
        Some(n) => jpeg(project::pages_dir(&app.dir, &id).join(format!("{n}.jpg"))).await,
        None => StatusCode::NOT_FOUND.into_response(),
    }
}

/// Solo lettere e cifre: l'id finisce in un percorso.
fn is_id(id: &str) -> bool {
    !id.is_empty() && id.bytes().all(|b| b.is_ascii_alphanumeric())
}

async fn jpeg(path: PathBuf) -> Response {
    match tokio::fs::read(path).await {
        Ok(jpeg) => (
            [
                (header::CONTENT_TYPE, "image/jpeg"),
                // La miniatura cambia se il media si rianalizza.
                (header::CACHE_CONTROL, "no-cache"),
            ],
            jpeg,
        )
            .into_response(),
        Err(_) => StatusCode::NOT_FOUND.into_response(),
    }
}

#[derive(Deserialize)]
pub(crate) struct UploadQuery {
    name: String,
}

/// `POST /media?name=clip.mp4` con il file come corpo. Risponde `{"media": "<id>"}`.
pub(crate) async fn upload(
    State(app): State<Arc<App>>,
    Query(q): Query<UploadQuery>,
    body: Body,
) -> HttpResult<Json<serde_json::Value>> {
    // Solo il nome, senza cartelle: il file finisce sempre in `media/`.
    let name = Path::new(&q.name)
        .file_name()
        .and_then(|n| n.to_str())
        .filter(|n| !n.starts_with('.'))
        .ok_or_else(|| fail(StatusCode::BAD_REQUEST, "nome del file non valido"))?
        .to_owned();
    let tmp = app.upload_path();
    if let Err(e) = receive(&tmp, body).await {
        let _ = tokio::fs::remove_file(&tmp).await;
        return Err(fail(
            StatusCode::BAD_REQUEST,
            format!("upload interrotto: {e}"),
        ));
    }
    let id = tokio::task::spawn_blocking(move || app.ingest_upload(&tmp, &name))
        .await
        .map_err(|e| fail(StatusCode::INTERNAL_SERVER_ERROR, e))?
        .map_err(|e| fail(StatusCode::UNPROCESSABLE_ENTITY, e))?;
    Ok(Json(serde_json::json!({ "media": id })))
}

/// Scrive il corpo su disco a pezzi: anche un file da molti GB non passa dalla memoria.
async fn receive(path: &Path, body: Body) -> anyhow::Result<()> {
    let mut file = tokio::fs::File::create(path).await?;
    let mut stream = body.into_data_stream();
    while let Some(chunk) = stream.next().await {
        file.write_all(&chunk?).await?;
    }
    file.flush().await?;
    Ok(())
}
