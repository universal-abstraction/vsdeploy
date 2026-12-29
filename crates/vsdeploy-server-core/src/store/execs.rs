//! Commands run inside services: who ran one where, when it started and how it
//! ended. The command itself is never stored. No operation wrote them, so they
//! are no part of the change stream.
use super::{StoreError, Tx, encoding};
use rusqlite::{Connection, Row};
use vsdeploy_domain::{
    ExecId, InstallationId,
    exec::{Caller, Ended, Exec},
};

const RECORD: &str = "exec";

/// How many ended commands an Installation keeps; the oldest go first.
pub(crate) const KEPT: u16 = 1000;

/// Record a command that is about to start.
pub(crate) fn insert(tx: &mut Tx<'_>, exec: &Exec) -> Result<(), StoreError> {
    let installation = exec.installation.to_string();
    tx.execute(
        "INSERT INTO execs (id, installation_id, service, caller, terminal, started_at) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        (
            exec.id.to_string(),
            &installation,
            exec.service.as_str(),
            encoding::to_json(RECORD, &exec.caller)?,
            exec.terminal,
            encoding::time(RECORD, exec.started_at)?,
        ),
    )?;
    tx.execute(
        "DELETE FROM execs WHERE ended IS NOT NULL AND position IN \
         (SELECT position FROM execs WHERE installation_id = ?1 \
          ORDER BY position DESC LIMIT -1 OFFSET ?2)",
        (&installation, KEPT),
    )?;
    Ok(())
}

/// Record how a command ended; the first answer stays.
pub(crate) fn end(tx: &mut Tx<'_>, id: ExecId, ended: Ended) -> Result<(), StoreError> {
    tx.execute(
        "UPDATE execs SET ended = ?2 WHERE id = ?1 AND ended IS NULL",
        (id.to_string(), encoding::to_json(RECORD, &ended)?),
    )?;
    Ok(())
}

/// The commands without an end.
pub(crate) fn unfinished(db: &Connection) -> Result<Vec<ExecId>, StoreError> {
    let mut statement = db.prepare_cached("SELECT id FROM execs WHERE ended IS NULL")?;
    let rows = statement.query_map((), |row| row.get::<_, String>(0))?;
    rows.map(|row| encoding::parse(RECORD, &row?)).collect()
}

/// The newest commands of an Installation, newest first.
pub(crate) fn newest(
    db: &Connection,
    installation: InstallationId,
    limit: u16,
) -> Result<Vec<Exec>, StoreError> {
    let mut statement = db.prepare_cached(
        "SELECT id, service, caller, terminal, started_at, ended FROM execs \
         WHERE installation_id = ?1 ORDER BY position DESC LIMIT ?2",
    )?;
    let rows = statement.query_map((installation.to_string(), limit), Stored::read)?;
    rows.map(|row| row?.restore(installation)).collect()
}

/// One row as read, before it is checked.
struct Stored {
    id: String,
    service: String,
    caller: String,
    terminal: bool,
    started_at: i64,
    ended: Option<String>,
}
impl Stored {
    fn read(row: &Row<'_>) -> rusqlite::Result<Self> {
        Ok(Self {
            id: row.get(0)?,
            service: row.get(1)?,
            caller: row.get(2)?,
            terminal: row.get(3)?,
            started_at: row.get(4)?,
            ended: row.get(5)?,
        })
    }

    fn restore(self, installation: InstallationId) -> Result<Exec, StoreError> {
        let ended = self.ended.as_deref();
        Ok(Exec {
            id: encoding::parse(RECORD, &self.id)?,
            installation,
            service: encoding::parse(RECORD, &self.service)?,
            caller: encoding::from_json::<Caller>(RECORD, &self.caller)?,
            terminal: self.terminal,
            started_at: encoding::from_time(RECORD, self.started_at)?,
            ended: ended
                .map(|ended| encoding::from_json(RECORD, ended))
                .transpose()?,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::{
        Store,
        testing::{Fixture, at, installed},
    };
    use vsdeploy_domain::exec::ExecEnd;

    fn record(store: &mut Store, installation: InstallationId) -> Exec {
        let exec = Exec {
            id: ExecId::generate(),
            installation,
            service: "app".parse().unwrap(),
            caller: Caller::new("deploy", Some("anna@box")),
            terminal: true,
            started_at: at(5),
            ended: None,
        };
        let mut tx = store.write().unwrap();
        insert(&mut tx, &exec).unwrap();
        tx.commit().unwrap();
        exec
    }

    fn finish(store: &mut Store, id: ExecId, how: ExecEnd) {
        let mut tx = store.write().unwrap();
        end(&mut tx, id, Ended { at: at(6), how }).unwrap();
        tx.commit().unwrap();
    }

    #[test]
    fn a_command_is_kept_with_its_first_end() {
        let mut fixture = Fixture::new();
        let mine = installed(&mut fixture, "main");
        let other = installed(&mut fixture, "other");
        let store = &mut fixture.store;
        let first = record(store, mine);
        let second = record(store, mine);
        record(store, other);
        finish(store, first.id, ExecEnd::Exited(3));
        finish(store, first.id, ExecEnd::ServerGone);
        let db = store.read().unwrap();
        let kept = newest(&db, mine, 10).unwrap();
        let ended = Ended {
            at: at(6),
            how: ExecEnd::Exited(3),
        };
        let first = Exec {
            ended: Some(ended),
            ..first
        };
        assert_eq!(kept, [second.clone(), first]);
        assert_eq!(newest(&db, mine, 1).unwrap(), std::slice::from_ref(&second));
        assert!(unfinished(&db).unwrap().contains(&second.id));
        assert_eq!(unfinished(&db).unwrap().len(), 2);
    }

    /// The oldest go first, and never one that still runs: the next session
    /// has to end it.
    #[test]
    fn an_installation_keeps_so_many_ended_commands() {
        let mut fixture = Fixture::new();
        let installation = installed(&mut fixture, "main");
        let store = &mut fixture.store;
        let running = record(store, installation);
        for _ in 0..KEPT + 2 {
            let exec = record(store, installation);
            finish(store, exec.id, ExecEnd::Exited(0));
        }
        let db = store.read().unwrap();
        let count = |db: &Connection| -> u16 {
            let sql = "SELECT count(*) FROM execs";
            db.query_row(sql, (), |row| row.get(0)).unwrap()
        };
        assert_eq!(count(&db), KEPT + 1);
        assert_eq!(unfinished(&db).unwrap(), [running.id]);
    }
}
