// Migrations v41+: per-chat working directory. A harness chat can be bound to
// a folder on disk; the agent's file tools then resolve relative paths against
// it and treat that folder as their territory. NULL keeps the previous
// behaviour (the app-wide working dir).
use crate::error::Result;
use rusqlite::Connection;

/// chats.working_dir — absolute path chosen in the chat header, NULL when the
/// chat uses the app-wide working dir. Guarded per column so a re-run after an
/// interrupted migration does not re-ALTER.
pub(super) fn migrate_v41(conn: &Connection) -> Result<()> {
    let has_working_dir: i64 = conn.query_row(
        "SELECT count(*) FROM pragma_table_info('chats') WHERE name = 'working_dir'",
        [],
        |r| r.get(0),
    )?;
    if has_working_dir == 0 {
        conn.execute("ALTER TABLE chats ADD COLUMN working_dir TEXT", [])?;
    }
    Ok(())
}

/// token_calibration (B1.3): one row per provider response — measured prompt
/// tokens vs the local estimate, tied to the request-envelope hash. Additive;
/// nothing else is touched.
pub(super) fn migrate_v42(conn: &Connection) -> Result<()> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS token_calibration (
            id INTEGER PRIMARY KEY,
            provider_id TEXT NOT NULL,
            model TEXT NOT NULL,
            envelope_hash TEXT NOT NULL,
            measured INTEGER NOT NULL,
            estimated INTEGER NOT NULL,
            at TEXT NOT NULL
        );
        CREATE INDEX IF NOT EXISTS idx_token_calibration_pair
            ON token_calibration (provider_id, model, id);",
    )?;
    Ok(())
}

/// memory provenance (B2.1): the verbatim user quote a record came from, the
/// message it was found in, and whether the server verified it. Additive:
/// old records keep quote_verified = 0 and simply have no provenance.
pub(super) fn migrate_v43(conn: &Connection) -> Result<()> {
    let has = |name: &str| -> Result<bool> {
        let n: i64 = conn.query_row(
            "SELECT count(*) FROM pragma_table_info('memory') WHERE name = ?1",
            [name],
            |r| r.get(0),
        )?;
        Ok(n > 0)
    };
    if !has("quote")? {
        conn.execute("ALTER TABLE memory ADD COLUMN quote TEXT", [])?;
    }
    if !has("quote_message_id")? {
        conn.execute("ALTER TABLE memory ADD COLUMN quote_message_id TEXT", [])?;
    }
    if !has("quote_verified")? {
        conn.execute(
            "ALTER TABLE memory ADD COLUMN quote_verified INTEGER NOT NULL DEFAULT 0",
            [],
        )?;
    }
    Ok(())
}

/// memory discipline (B2.2): kind/area, pinning, supersede chains, usage
/// counters and the dedupe hash. Additive; existing rows get the defaults.
pub(super) fn migrate_v44(conn: &Connection) -> Result<()> {
    let has = |name: &str| -> Result<bool> {
        let n: i64 = conn.query_row(
            "SELECT count(*) FROM pragma_table_info('memory') WHERE name = ?1",
            [name],
            |r| r.get(0),
        )?;
        Ok(n > 0)
    };
    let columns: [(&str, &str); 9] = [
        ("kind", "TEXT NOT NULL DEFAULT 'fact'"),
        ("area", "TEXT NOT NULL DEFAULT 'fact'"),
        ("pinned", "INTEGER NOT NULL DEFAULT 0"),
        ("supersedes_id", "INTEGER REFERENCES memory(id)"),
        ("importance", "INTEGER NOT NULL DEFAULT 1"),
        ("hits", "INTEGER NOT NULL DEFAULT 0"),
        ("last_used_at", "TEXT"),
        ("content_hash", "TEXT"),
        ("archived", "INTEGER NOT NULL DEFAULT 0"),
    ];
    for (name, decl) in columns {
        if !has(name)? {
            conn.execute(&format!("ALTER TABLE memory ADD COLUMN {name} {decl}"), [])?;
        }
    }
    conn.execute_batch(
        "CREATE INDEX IF NOT EXISTS idx_memory_pinned ON memory (pinned DESC, id);
         CREATE INDEX IF NOT EXISTS idx_memory_supersedes ON memory (supersedes_id);
         CREATE INDEX IF NOT EXISTS idx_memory_content_hash ON memory (content_hash);",
    )?;
    Ok(())
}
