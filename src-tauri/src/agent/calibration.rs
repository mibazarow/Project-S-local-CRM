// Token-calibration ledger (B1.3): the local Cyrillic-aware estimate is a
// heuristic, so every provider response gives a (measured, estimated) pair.
// The ratio is kept per provider + model AND per request envelope: a ratio
// measured on a different system prompt / tool set is a different experiment
// and must not be applied. Samples outside [MIN_SCALE, MAX_SCALE] are noise
// (an attachment the estimate cannot see, a provider counting images
// differently), not a reason to shrink the window by a third.
use crate::error::Result;
use rusqlite::{params, Connection};

// Corridor and window from HARNES-S TokenCalibration.swift.
pub const MIN_SCALE: f64 = 0.75;
pub const MAX_SCALE: f64 = 1.6;
pub const WINDOW: usize = 20;

// One provider report: measured prompt tokens vs the local estimate for the
// exact request that was sent.
#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Sample {
    pub measured: u64,
    pub estimated: usize,
    pub envelope_hash: String,
}

// Appends the samples of one run. A zero estimate or measurement carries no
// ratio and is skipped; logging never fails a run.
pub fn record(
    conn: &Connection,
    provider: &str,
    model: &str,
    samples: &[Sample],
) -> Result<usize> {
    let mut written = 0usize;
    for sample in samples {
        if sample.measured == 0 || sample.estimated == 0 {
            continue;
        }
        conn.execute(
            "INSERT INTO token_calibration (provider_id, model, envelope_hash, measured, estimated, at)
             VALUES (?1, ?2, ?3, ?4, ?5, datetime('now','localtime'))",
            params![
                provider,
                model,
                sample.envelope_hash,
                sample.measured as i64,
                sample.estimated as i64
            ],
        )?;
        written += 1;
    }
    Ok(written)
}

// Ratios of the last WINDOW samples for this provider+model+envelope, newest
// first. Samples outside the corridor are dropped as noise.
fn ratios(conn: &Connection, provider: &str, model: &str, envelope: &str) -> Result<Vec<f64>> {
    let mut stmt = conn.prepare(
        "SELECT measured, estimated FROM token_calibration
         WHERE provider_id = ?1 AND model = ?2 AND envelope_hash = ?3
         ORDER BY id DESC LIMIT ?4",
    )?;
    let rows = stmt.query_map(params![provider, model, envelope, WINDOW as i64], |r| {
        Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?))
    })?;
    let mut out = Vec::new();
    for row in rows {
        let (measured, estimated) = row?;
        if measured <= 0 || estimated <= 0 {
            continue;
        }
        let ratio = measured as f64 / estimated as f64;
        if (MIN_SCALE..=MAX_SCALE).contains(&ratio) {
            out.push(ratio);
        }
    }
    Ok(out)
}

// The multiplier to apply to local estimates for this exact envelope: the
// mean of the last WINDOW clean ratios, clamped to the corridor. No samples
// means 1.0 — the estimator is used as-is until proven otherwise.
pub fn scale(conn: &Connection, provider: &str, model: &str, envelope: &str) -> Result<f64> {
    let ratios = ratios(conn, provider, model, envelope)?;
    if ratios.is_empty() {
        return Ok(1.0);
    }
    let mean = ratios.iter().sum::<f64>() / ratios.len() as f64;
    Ok(mean.clamp(MIN_SCALE, MAX_SCALE))
}

// How far the recent mean sits from 1.0 (any envelope, last WINDOW samples):
// a slow drift means the estimator is consistently off for this model.
pub fn drift(conn: &Connection, provider: &str, model: &str) -> Result<f64> {
    let mut stmt = conn.prepare(
        "SELECT measured, estimated FROM token_calibration
         WHERE provider_id = ?1 AND model = ?2
         ORDER BY id DESC LIMIT ?3",
    )?;
    let rows = stmt.query_map(params![provider, model, WINDOW as i64], |r| {
        Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?))
    })?;
    let mut ratios = Vec::new();
    for row in rows {
        let (measured, estimated) = row?;
        if measured > 0 && estimated > 0 {
            ratios.push(measured as f64 / estimated as f64);
        }
    }
    if ratios.is_empty() {
        return Ok(0.0);
    }
    let mean = ratios.iter().sum::<f64>() / ratios.len() as f64;
    Ok((mean - 1.0).abs())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::schema;

    fn conn() -> Connection {
        crate::db::ensure_vec_extension();
        let conn = Connection::open_in_memory().unwrap();
        schema::run_migrations(&conn).unwrap();
        conn
    }

    fn sample(measured: u64, estimated: usize, envelope: &str) -> Sample {
        Sample {
            measured,
            estimated,
            envelope_hash: envelope.into(),
        }
    }

    #[test]
    fn empty_table_means_one() {
        let conn = conn();
        assert_eq!(scale(&conn, "p", "m", "e").unwrap(), 1.0);
        assert_eq!(drift(&conn, "p", "m").unwrap(), 0.0);
    }

    #[test]
    fn clean_samples_move_the_scale_and_outliers_are_ignored() {
        let conn = conn();
        record(&conn, "p", "m", &[sample(1200, 1000, "e"), sample(1300, 1000, "e")]).unwrap();
        assert!((scale(&conn, "p", "m", "e").unwrap() - 1.25).abs() < 1e-9);
        // 5x outside the corridor: noise, the scale does not jump.
        record(&conn, "p", "m", &[sample(5000, 1000, "e")]).unwrap();
        assert!((scale(&conn, "p", "m", "e").unwrap() - 1.25).abs() < 1e-9);
        // Too-small ratio is ignored too.
        record(&conn, "p", "m", &[sample(100, 1000, "e")]).unwrap();
        assert!((scale(&conn, "p", "m", "e").unwrap() - 1.25).abs() < 1e-9);
        // Drift sees all samples, including the outlier.
        assert!(drift(&conn, "p", "m").unwrap() > 0.5);
    }

    #[test]
    fn another_envelope_or_model_does_not_influence_the_current_one() {
        let conn = conn();
        record(&conn, "p", "m", &[sample(1500, 1000, "other-envelope")]).unwrap();
        record(&conn, "p", "other-model", &[sample(1500, 1000, "e")]).unwrap();
        assert_eq!(scale(&conn, "p", "m", "e").unwrap(), 1.0);
        // Per provider too.
        record(&conn, "q", "m", &[sample(1500, 1000, "e")]).unwrap();
        assert_eq!(scale(&conn, "p", "m", "e").unwrap(), 1.0);
    }

    #[test]
    fn the_window_keeps_only_the_newest_samples() {
        let conn = conn();
        for _ in 0..WINDOW {
            record(&conn, "p", "m", &[sample(1000, 1000, "e")]).unwrap();
        }
        record(&conn, "p", "m", &[sample(1500, 1000, "e")]).unwrap();
        // 19 old 1.0 samples and one 1.5: mean ≈ 1.025, the window dropped
        // the oldest sample, not the newest.
        let scale = scale(&conn, "p", "m", "e").unwrap();
        assert!(scale > 1.02 && scale < 1.03, "got {scale}");
    }

    #[test]
    fn zero_values_are_not_recorded() {
        let conn = conn();
        assert_eq!(record(&conn, "p", "m", &[sample(0, 1000, "e"), sample(100, 0, "e")]).unwrap(), 0);
    }
}
