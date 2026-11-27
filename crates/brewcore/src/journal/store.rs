//! Phase 2e, hoisted in Va. One [`SyncStep`] becomes one transaction.
//!
//! 2d decides what a fetch means and touches nothing; this module is the only place
//! that writes what it decided. Everything below exists to defend a single sentence:
//! **the offset can never claim bytes whose rows did not land.**
//!
//! Three rules follow from it, and each is the difference between a gap you can see
//! and one you cannot:
//!
//! 1. **Readings, offset, header, `last_ts` and `last_error` share one transaction.**
//!    A crash mid-sync leaves the file at the state before the poll or the state
//!    after it, never at an offset past rows that were rolled back — which would be a
//!    permanent hole no later poll would ever refetch.
//! 2. **The in-memory [`SyncState`] is only updated after `commit()` returns.**
//!    [`SyncStep::apply_to`] folds onto a clone, so a rolled-back transaction leaves
//!    the caller's offset exactly where it was and the next poll retries the same
//!    bytes. Mutating in place first would move the offset past rows that no longer
//!    exist, which is rule 1 defeated from the other side.
//! 3. **A restart deletes the source's readings before refetching.** Otherwise
//!    `ON CONFLICT DO NOTHING` keeps whatever is already there, and a rebuild — the
//!    escape hatch for a parser bug — re-reads bytes it then ignores. A dialect may
//!    narrow this with [`Dialect::deletes_on_restart`], never widen it.
//!
//! The reading primitives themselves are in [`db::tier1`](crate::db::tier1) and know
//! nothing about logs. This module is the log-shaped half: byte offsets, header lines,
//! and rows whose meaning a [`Dialect`] supplies.

use rusqlite::{OptionalExtension, params};

use crate::{
    Result,
    db::{Db, tier1},
    journal::{Dialect, SyncState, SyncStep},
    units::Timestamp,
};

/// What one commit did. Phase 2g's `sync://status` event reports `rows_inserted`; the
/// rest is what makes a wrong number diagnosable without re-reading the log.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize)]
pub struct CommitReport {
    pub rows_inserted: usize,
    /// Already present, so skipped. Large and steady means the server is ignoring
    /// `Range` and re-sending the whole file every poll — correct, but worth seeing.
    pub rows_ignored: usize,
    pub streams_created: usize,
    /// Non-zero only on a restart.
    pub readings_deleted: usize,
    /// Annotations (Fermentrack's `beer_ann` / `fridge_ann` cells) that were not already
    /// stored. Phase 3d offers them as suggested `batch_event`s; they are not readings
    /// and are counted apart.
    pub annotations_inserted: usize,
}

/// Read a source's sync state back. `None` when the source has never been set up.
pub fn load_sync_state(db: &Db, source_id: i64) -> Result<Option<SyncState>> {
    db.read(|conn| {
        Ok(conn
            .query_row(
                "SELECT source_id, remote_path, byte_offset, header, last_ts, last_error, \
                 synced_at FROM sync_state WHERE source_id = ?",
                [source_id],
                |row| {
                    Ok(SyncState {
                        source_id: row.get(0)?,
                        remote_path: row.get(1)?,
                        // SQLite's INTEGER is signed and `rusqlite` maps no `u64`.
                        // A byte offset into a file never approaches `i64::MAX`, and
                        // the CHECK in `0001_tier1.sql` already refuses a negative
                        // one, so the cast is total in both directions.
                        byte_offset: row.get::<_, i64>(2)? as u64,
                        header: row.get(3)?,
                        last_ts: row.get(4)?,
                        last_error: row.get(5)?,
                        synced_at: row.get(6)?,
                    })
                },
            )
            .optional()?)
    })
}

/// Create the `sync_state` row for a source, or repoint an existing one at a new
/// `remote_path`.
///
/// A changed path resets the offset: a different path is a different file (Fermentrack
/// even puts the beer name in it), and byte 4 000 of one says nothing about
/// byte 4 000 of the other. `remote_path` is stored **decoded** — `log_url` does the
/// percent-encoding at the one boundary that builds a URL.
pub fn upsert_sync_state(db: &Db, source_id: i64, remote_path: &str) -> Result<()> {
    db.write(|conn| upsert_sync_state_in(conn, source_id, remote_path))
}

/// The same, inside a transaction the caller owns.
///
/// Fermentrack's `discovery::add_source` needs the
/// `source` row and its `sync_state` row to appear together: a `source` with no
/// `sync_state` would be listed in the UI and then fail every poll with
/// [`Error::MissingSyncState`](crate::Error::MissingSyncState).
pub(crate) fn upsert_sync_state_in(
    conn: &rusqlite::Connection,
    source_id: i64,
    remote_path: &str,
) -> Result<()> {
    conn.execute(
        "INSERT INTO sync_state \
               (source_id, remote_path, byte_offset, header, last_ts, last_error, synced_at) \
             VALUES (?, ?, 0, NULL, NULL, NULL, ?) \
             ON CONFLICT(source_id) DO UPDATE SET \
               remote_path = excluded.remote_path, \
               byte_offset = CASE WHEN sync_state.remote_path = excluded.remote_path \
                                  THEN sync_state.byte_offset ELSE 0 END, \
               header      = CASE WHEN sync_state.remote_path = excluded.remote_path \
                                  THEN sync_state.header ELSE NULL END",
        params![source_id, remote_path, Timestamp::now()],
    )?;
    Ok(())
}

/// Write one step, then move the caller's state onto it.
///
/// `at` is the clock as an argument so a test can compare whole [`SyncState`]s by
/// value — the same reason [`SyncStep::apply_to`] takes it.
///
/// [`SyncStep::Nothing`] still commits: `synced_at` is what the footer's "last
/// checked" reads, and a poll that found nothing is still a poll that happened.
pub fn commit<D: Dialect>(
    db: &Db,
    state: &mut SyncState,
    step: &SyncStep<D::Row>,
    at: Timestamp,
) -> Result<CommitReport> {
    // Folded before the transaction, discarded if it rolls back. See rule 2.
    let mut next = state.clone();
    step.apply_to(&mut next, at);

    let report = db.write(|conn| {
        let tx = conn.transaction()?;
        let mut report = CommitReport::default();

        match step {
            SyncStep::Nothing => {}
            SyncStep::Restart(restart) if D::deletes_on_restart(&restart.reason) => {
                report.readings_deleted = tier1::delete_readings_for_source(&tx, state.source_id)?;
                // Annotations are derived from the same bytes. A rebuild that
                // re-derived one and not the other would leave 3d's suggestions
                // quoting a file the readings no longer agree with.
                tier1::delete_annotations_for_source(&tx, state.source_id)?;
            }
            SyncStep::Restart(_) => {}
            SyncStep::Advance(advance) => {
                let (rows, streams_created) = fan_out::<D>(&tx, state.source_id, &advance.rows)?;
                report.streams_created = streams_created;
                report.rows_inserted = tier1::insert_readings(&tx, &rows)?;
                report.rows_ignored = rows.len() - report.rows_inserted;

                let annotations = annotations::<D>(&advance.rows);
                report.annotations_inserted =
                    tier1::insert_annotations(&tx, state.source_id, &annotations)?;
            }
        }

        let updated = tx.execute(
            "UPDATE sync_state SET byte_offset = ?, header = ?, last_ts = ?, last_error = ?, \
             synced_at = ? WHERE source_id = ?",
            params![
                next.byte_offset as i64,
                next.header,
                next.last_ts,
                next.last_error,
                next.synced_at,
                next.source_id,
            ],
        )?;
        // An `UPDATE` matching nothing is `Ok(0)`, not an error. Without this check a
        // source whose `sync_state` row went missing would commit readings under an
        // offset that is not stored anywhere — every poll would then refetch from 0,
        // and rule 1 would be defeated by the one statement written to uphold it.
        if updated == 0 {
            return Err(crate::Error::MissingSyncState {
                source_id: next.source_id,
            });
        }

        tx.commit()?;
        Ok(report)
    })?;

    // Only now. An offset that moved while the transaction rolled back is exactly the
    // corruption the single boundary exists to prevent.
    *state = next;

    if let Some(error) = &state.last_error {
        tracing::warn!(source_id = state.source_id, %error, "sync fault recorded");
    }
    tracing::debug!(
        source_id = state.source_id,
        byte_offset = state.byte_offset,
        rows_inserted = report.rows_inserted,
        rows_ignored = report.rows_ignored,
        "committed a sync step"
    );
    Ok(report)
}

/// The annotation cells of a chunk, as `annotation` rows.
///
/// Free text a human typed into the logger — in Fermentrack's case the only record of
/// what was done to a batch before this app existed — Phase 3d's
/// [`suggest_events_for_batch`](crate::db::timeline::suggest_events_for_batch) reads it
/// back through `batch_stream`. It is not a reading and does not go through
/// [`fan_out`]: there is no stream for it and no number in it.
fn annotations<D: Dialect>(rows: &[D::Row]) -> Vec<tier1::NewAnnotation<'_>> {
    let mut out = Vec::new();
    for row in rows {
        let ts = D::ts(row);
        out.extend(D::annotations(row).map(|(channel, text)| (ts, channel, text)));
    }
    out
}

/// One row to its `(stream_id, ts, value)` triples, creating any stream this source has
/// not carried before.
///
/// The stream map is loaded once for the whole chunk, not once per row, and a stream
/// is created only for a metric that actually carried a value — [`Dialect::readings`]
/// already skips the absent ones, so a fermenter with no room probe never grows an
/// empty series for the UI to draw.
///
/// A column with no stream of its own joins one that was moved to its metric: a probe
/// relabelled with `set_stream_metric` and then renamed on the device to match keeps
/// one series, instead of the new column starting a second stream for that metric.
fn fan_out<D: Dialect>(
    tx: &rusqlite::Transaction<'_>,
    source_id: i64,
    rows: &[D::Row],
) -> Result<(Vec<tier1::NewReading>, usize)> {
    let mut streams = tier1::ingest_stream_ids(tx, source_id)?;
    let by_metric = tier1::stream_ids_for(tx, source_id)?;
    let mut created = 0;
    let mut out = Vec::with_capacity(rows.len() * 4);

    for row in rows {
        let ts = D::ts(row);
        for (column, metric, value) in D::readings(row) {
            let stream_id = match streams.get(&metric) {
                Some(id) => *id,
                None => {
                    let id = match by_metric.get(&metric) {
                        Some(id) => *id,
                        None => {
                            created += 1;
                            tier1::create_stream(tx, source_id, column, metric)?
                        }
                    };
                    streams.insert(metric, id);
                    id
                }
            };
            out.push((stream_id, ts, value));
        }
    }

    Ok((out, created))
}
