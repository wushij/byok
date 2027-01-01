//! Persists Cursor request traces and artifacts.
use sqlx::{Row, Sqlite, Transaction};

use crate::{
    model::{CursorRunTraceArtifact, CursorRunTraceSummary, Usage},
    Result,
};

use super::{now_ms, BlobId, Store};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CursorTraceRecording {
    Active,
    SummaryOnly,
    Disabled,
}

#[derive(Clone, Debug)]
pub(crate) struct BufferedCursorTraceChunk {
    pub(crate) source: String,
    pub(crate) data: Vec<u8>,
}

impl BufferedCursorTraceChunk {
    pub(crate) fn new(source: &str, data: &[u8]) -> Self {
        Self {
            source: source.into(),
            data: data.to_vec(),
        }
    }
}

impl Store {
    pub async fn start_cursor_trace_if_detailed(
        &self,
        request_id: &str,
        conversation_id: Option<&str>,
        route: &str,
        model_id: Option<&str>,
    ) -> Result<bool> {
        Ok(self
            .ensure_cursor_trace(request_id, conversation_id, route, model_id)
            .await?
            != CursorTraceRecording::Disabled)
    }

    pub(crate) async fn ensure_cursor_trace(
        &self,
        request_id: &str,
        conversation_id: Option<&str>,
        route: &str,
        model_id: Option<&str>,
    ) -> Result<CursorTraceRecording> {
        let detailed = self.detailed_logging().await?;
        let target_mode = if detailed {
            CursorTraceRecording::Active
        } else if route == "cursor_official" {
            CursorTraceRecording::SummaryOnly
        } else {
            CursorTraceRecording::Disabled
        };
        if target_mode == CursorTraceRecording::Disabled {
            return Ok(if self.cursor_trace_exists(request_id).await? {
                CursorTraceRecording::SummaryOnly
            } else {
                CursorTraceRecording::Disabled
            });
        }
        let _write = self.writes.lock().await;
        sqlx::query(
            "INSERT OR IGNORE INTO cursor_run_traces(
                request_id, conversation_id, route, model_id, status, received_at_ms
             ) VALUES (?, ?, ?, ?, 'running', ?)",
        )
        .bind(request_id)
        .bind(conversation_id)
        .bind(route)
        .bind(model_id)
        .bind(now_ms())
        .execute(&self.pool)
        .await?;
        Ok(target_mode)
    }

    pub async fn cursor_trace_exists(&self, request_id: &str) -> Result<bool> {
        Ok(sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS(SELECT 1 FROM cursor_run_traces WHERE request_id = ?)",
        )
        .bind(request_id)
        .fetch_one(&self.pool)
        .await?)
    }

    pub async fn append_cursor_trace_request(
        &self,
        request_id: &str,
        artifact_type: &str,
        source: &str,
        data: &[u8],
        metadata: &serde_json::Value,
    ) -> Result<()> {
        let metadata_json = serde_json::to_string(metadata)?;
        let blob_id = BlobId::digest(data);
        let _write = self.writes.lock().await;
        let mut tx = self.pool.begin_with("BEGIN IMMEDIATE").await?;
        Self::put_blob_tx(&mut tx, &blob_id, data, &[]).await?;
        Self::link_cursor_trace_artifact_tx(
            &mut tx,
            request_id,
            artifact_type,
            source,
            &blob_id,
            &metadata_json,
            as_i64(data.len()),
        )
        .await?;
        sqlx::query(
            "UPDATE cursor_run_traces
             SET request_bytes = request_bytes + ? WHERE request_id = ?",
        )
        .bind(as_i64(data.len()))
        .bind(request_id)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(())
    }

    pub async fn append_cursor_trace_artifact(
        &self,
        request_id: &str,
        artifact_type: &str,
        source: &str,
        data: &[u8],
        metadata: &serde_json::Value,
    ) -> Result<()> {
        let metadata_json = serde_json::to_string(metadata)?;
        let blob_id = BlobId::digest(data);
        let _write = self.writes.lock().await;
        let mut tx = self.pool.begin_with("BEGIN IMMEDIATE").await?;
        Self::put_blob_tx(&mut tx, &blob_id, data, &[]).await?;
        Self::link_cursor_trace_artifact_tx(
            &mut tx,
            request_id,
            artifact_type,
            source,
            &blob_id,
            &metadata_json,
            as_i64(data.len()),
        )
        .await?;
        tx.commit().await?;
        Ok(())
    }

    pub async fn link_cursor_trace_artifact(
        &self,
        request_id: &str,
        artifact_type: &str,
        source: &str,
        blob_id: &BlobId,
        metadata: &serde_json::Value,
    ) -> Result<()> {
        let metadata_json = serde_json::to_string(metadata)?;
        let _write = self.writes.lock().await;
        let mut tx = self.pool.begin_with("BEGIN IMMEDIATE").await?;
        // 这条路径的内容块本来就在库里（不是这次写的），正文大小只能查出来：它进的是
        // 附件正文的估算（见 `statistics_storage`），缺了会让估算凭空变小。
        let byte_count: i64 =
            sqlx::query_scalar("SELECT COALESCE(LENGTH(data), 0) FROM blobs WHERE blob_id = ?")
                .bind(blob_id.as_bytes().as_slice())
                .fetch_optional(&mut *tx)
                .await?
                .unwrap_or(0);
        Self::link_cursor_trace_artifact_tx(
            &mut tx,
            request_id,
            artifact_type,
            source,
            blob_id,
            &metadata_json,
            byte_count,
        )
        .await?;
        tx.commit().await?;
        Ok(())
    }

    async fn link_cursor_trace_artifact_tx(
        tx: &mut Transaction<'_, Sqlite>,
        request_id: &str,
        artifact_type: &str,
        source: &str,
        blob_id: &BlobId,
        metadata_json: &str,
        byte_count: i64,
    ) -> Result<()> {
        let next: i64 = sqlx::query_scalar(
            "SELECT COALESCE(MAX(seq), -1) + 1
             FROM cursor_run_trace_artifacts WHERE request_id = ?",
        )
        .bind(request_id)
        .fetch_one(&mut **tx)
        .await?;
        sqlx::query(
            "INSERT INTO cursor_run_trace_artifacts(
                request_id, seq, artifact_type, source, blob_id, metadata_json, byte_count, created_at_ms
             ) VALUES (?, ?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(request_id)
        .bind(next)
        .bind(artifact_type)
        .bind(source)
        .bind(blob_id.as_bytes().as_slice())
        .bind(metadata_json)
        .bind(byte_count)
        .bind(now_ms())
        .execute(&mut **tx)
        .await?;
        Ok(())
    }

    pub async fn start_cursor_trace_response(&self, request_id: &str, status: u16) -> Result<()> {
        let now = now_ms();
        let _write = self.writes.lock().await;
        sqlx::query(
            "UPDATE cursor_run_traces
             SET status = 'running', http_status = ?,
                 first_response_at_ms = COALESCE(first_response_at_ms, ?),
                 finished_at_ms = NULL, error_message = NULL
             WHERE request_id = ?",
        )
        .bind(status as i64)
        .bind(now)
        .bind(request_id)
        .execute(&self.pool)
        .await?;
        crate::usage_events::notify_log_recorded();
        Ok(())
    }

    pub async fn add_cursor_trace_response_chunk(
        &self,
        request_id: &str,
        source: &str,
        data: &[u8],
    ) -> Result<()> {
        self.add_cursor_trace_response_chunks(
            request_id,
            &[BufferedCursorTraceChunk::new(source, data)],
        )
        .await
    }

    pub(crate) async fn add_cursor_trace_response_chunks(
        &self,
        request_id: &str,
        chunks: &[BufferedCursorTraceChunk],
    ) -> Result<()> {
        if chunks.is_empty() {
            return Ok(());
        }
        let response_bytes = chunks.iter().map(|chunk| chunk.data.len()).sum::<usize>();
        let _write = self.writes.lock().await;
        let mut tx = self.pool.begin_with("BEGIN IMMEDIATE").await?;
        for chunk in chunks {
            let metadata_json =
                serde_json::to_string(&serde_json::json!({"byte_count": chunk.data.len()}))?;
            let blob_id = BlobId::digest(&chunk.data);
            Self::put_blob_tx(&mut tx, &blob_id, &chunk.data, &[]).await?;
            Self::link_cursor_trace_artifact_tx(
                &mut tx,
                request_id,
                "run_sse_chunk",
                &chunk.source,
                &blob_id,
                &metadata_json,
                as_i64(chunk.data.len()),
            )
            .await?;
        }
        sqlx::query(
            "UPDATE cursor_run_traces
             SET response_bytes = response_bytes + ?,
                 response_event_count = response_event_count + ?,
                 first_response_at_ms = COALESCE(first_response_at_ms, ?)
             WHERE request_id = ?",
        )
        .bind(as_i64(response_bytes))
        .bind(chunks.len() as i64)
        .bind(now_ms())
        .bind(request_id)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(())
    }

    pub async fn finish_cursor_trace(
        &self,
        request_id: &str,
        error: Option<&str>,
        usage: Option<Usage>,
    ) -> Result<()> {
        let _write = self.writes.lock().await;
        sqlx::query(
            "UPDATE cursor_run_traces
             SET status = ?, finished_at_ms = ?, error_message = ?,
                 input_tokens = COALESCE(?, input_tokens),
                 output_tokens = COALESCE(?, output_tokens),
                 total_tokens = COALESCE(?, total_tokens),
                 cache_read_tokens = COALESCE(?, cache_read_tokens),
                 cache_write_tokens = COALESCE(?, cache_write_tokens),
                 reasoning_tokens = COALESCE(?, reasoning_tokens)
             WHERE request_id = ?",
        )
        .bind(if error.is_some() {
            "error"
        } else {
            "completed"
        })
        .bind(now_ms())
        .bind(error)
        .bind(usage.and_then(|value| value.input_tokens).map(u64_to_i64))
        .bind(usage.and_then(|value| value.output_tokens).map(u64_to_i64))
        .bind(usage.and_then(|value| value.total_tokens).map(u64_to_i64))
        .bind(
            usage
                .and_then(|value| value.cache_read_tokens)
                .map(u64_to_i64),
        )
        .bind(
            usage
                .and_then(|value| value.cache_write_tokens)
                .map(u64_to_i64),
        )
        .bind(
            usage
                .and_then(|value| value.reasoning_tokens)
                .map(u64_to_i64),
        )
        .bind(request_id)
        .execute(&self.pool)
        .await?;
        crate::usage_events::notify_log_recorded();
        Ok(())
    }

    pub async fn cursor_trace(&self, request_id: &str) -> Result<Option<CursorRunTraceSummary>> {
        sqlx::query(&format!(
            "SELECT {} FROM cursor_run_traces WHERE request_id = ?",
            TRACE_COLUMNS
        ))
        .bind(request_id)
        .fetch_optional(&self.pool)
        .await?
        .map(trace_from_row)
        .transpose()
    }

    pub async fn official_cursor_traces(&self, limit: i64) -> Result<Vec<CursorRunTraceSummary>> {
        let rows = sqlx::query(&format!(
            "SELECT {} FROM cursor_run_traces
             WHERE route = 'cursor_official'
             ORDER BY received_at_ms DESC LIMIT ?",
            TRACE_COLUMNS
        ))
        .bind(limit.clamp(1, 500))
        .fetch_all(&self.pool)
        .await?;
        rows.into_iter().map(trace_from_row).collect()
    }

    pub async fn cursor_trace_artifacts(
        &self,
        request_id: &str,
    ) -> Result<Vec<CursorRunTraceArtifact>> {
        let rows = sqlx::query(
            "SELECT a.seq, a.artifact_type, a.source, a.metadata_json,
                    a.created_at_ms, b.data
             FROM cursor_run_trace_artifacts a
             JOIN blobs b ON b.blob_id = a.blob_id
             WHERE a.request_id = ? ORDER BY a.seq",
        )
        .bind(request_id)
        .fetch_all(&self.pool)
        .await?;
        rows.into_iter()
            .map(|row| {
                Ok(CursorRunTraceArtifact {
                    seq: row.try_get("seq")?,
                    artifact_type: row.try_get("artifact_type")?,
                    source: row.try_get("source")?,
                    metadata: serde_json::from_str(row.try_get("metadata_json")?)?,
                    created_at_ms: row.try_get("created_at_ms")?,
                    data: row.try_get("data")?,
                })
            })
            .collect()
    }
}

/// `trace_from_row` 要读的列，写成一处供两条查询共用。
///
/// `SELECT *` 与 `database-schema` 技能的约定相反（表结构变化时会悄悄改变取回的列，
/// 读列名的地方出错要等到运行期才发现）。这里显式列清单就是 `trace_from_row` 的输入契约：
/// 少写一列它会在 `try_get` 上立刻报错。
const TRACE_COLUMNS: &str = "request_id, conversation_id, route, model_id, status, request_bytes,
     response_bytes, response_event_count, http_status, received_at_ms, first_response_at_ms,
     finished_at_ms, input_tokens, output_tokens, total_tokens, cache_read_tokens,
     cache_write_tokens, reasoning_tokens, error_message";

fn trace_from_row(row: sqlx::sqlite::SqliteRow) -> Result<CursorRunTraceSummary> {
    Ok(CursorRunTraceSummary {
        request_id: row.try_get("request_id")?,
        conversation_id: row.try_get("conversation_id")?,
        route: row.try_get("route")?,
        model_id: row.try_get("model_id")?,
        status: row.try_get("status")?,
        request_bytes: row.try_get("request_bytes")?,
        response_bytes: row.try_get("response_bytes")?,
        response_event_count: row.try_get("response_event_count")?,
        http_status: row.try_get("http_status")?,
        received_at_ms: row.try_get("received_at_ms")?,
        first_response_at_ms: row.try_get("first_response_at_ms")?,
        finished_at_ms: row.try_get("finished_at_ms")?,
        input_tokens: row.try_get("input_tokens")?,
        output_tokens: row.try_get("output_tokens")?,
        total_tokens: row.try_get("total_tokens")?,
        cache_read_tokens: row.try_get("cache_read_tokens")?,
        cache_write_tokens: row.try_get("cache_write_tokens")?,
        reasoning_tokens: row.try_get("reasoning_tokens")?,
        error_message: row.try_get("error_message")?,
    })
}

fn as_i64(value: usize) -> i64 {
    value.min(i64::MAX as usize) as i64
}

fn u64_to_i64(value: u64) -> i64 {
    value.min(i64::MAX as u64) as i64
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn finish_cursor_trace_persists_usage_and_round_trips() {
        let directory = tempfile::tempdir().unwrap();
        let store = Store::connect(&format!(
            "sqlite://{}",
            directory.path().join("trace-usage.db").display()
        ))
        .await
        .unwrap();
        store.set_detailed_logging(true).await.unwrap();
        assert!(store
            .start_cursor_trace_if_detailed(
                "req-usage",
                Some("conv"),
                "cursor_official",
                Some("grok-4.7")
            )
            .await
            .unwrap());

        store
            .finish_cursor_trace(
                "req-usage",
                None,
                Some(Usage {
                    input_tokens: Some(12_000),
                    context_input_tokens: None,
                    output_tokens: Some(350),
                    total_tokens: Some(12_350),
                    cache_read_tokens: Some(9_000),
                    cache_write_tokens: Some(0),
                    reasoning_tokens: Some(40),
                }),
            )
            .await
            .unwrap();

        let trace = store.cursor_trace("req-usage").await.unwrap().unwrap();
        assert_eq!(trace.status, "completed");
        assert_eq!(trace.input_tokens, Some(12_000));
        assert_eq!(trace.output_tokens, Some(350));
        assert_eq!(trace.total_tokens, Some(12_350));
        assert_eq!(trace.cache_read_tokens, Some(9_000));
        assert_eq!(trace.cache_write_tokens, Some(0));
        assert_eq!(trace.reasoning_tokens, Some(40));

        let listed = store.official_cursor_traces(10).await.unwrap();
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].total_tokens, Some(12_350));
    }

    #[tokio::test]
    async fn official_cursor_traces_still_record_summary_when_detailed_logging_is_off() {
        let directory = tempfile::tempdir().unwrap();
        let store = Store::connect(&format!(
            "sqlite://{}",
            directory.path().join("trace-summary-only.db").display()
        ))
        .await
        .unwrap();
        store.set_detailed_logging(false).await.unwrap();

        assert_eq!(
            store
                .ensure_cursor_trace("local-req", Some("conv"), "local_byok", Some("auto"))
                .await
                .unwrap(),
            CursorTraceRecording::Disabled
        );
        assert!(store.cursor_trace("local-req").await.unwrap().is_none());

        assert_eq!(
            store
                .ensure_cursor_trace(
                    "official-req",
                    Some("conv"),
                    "cursor_official",
                    Some("default")
                )
                .await
                .unwrap(),
            CursorTraceRecording::SummaryOnly
        );
        store
            .finish_cursor_trace(
                "official-req",
                None,
                Some(Usage {
                    input_tokens: Some(4_000),
                    context_input_tokens: None,
                    output_tokens: Some(120),
                    total_tokens: Some(4_120),
                    cache_read_tokens: Some(1_000),
                    cache_write_tokens: Some(0),
                    reasoning_tokens: None,
                }),
            )
            .await
            .unwrap();

        let trace = store.cursor_trace("official-req").await.unwrap().unwrap();
        assert_eq!(trace.route, "cursor_official");
        assert_eq!(trace.status, "completed");
        assert_eq!(trace.input_tokens, Some(4_000));
        assert_eq!(trace.output_tokens, Some(120));
    }
}
