BEGIN TRANSACTION;
CREATE TABLE entries (id integer primary key, message text not null);
INSERT INTO "entries" VALUES(1,'synthetic compatibility row');
COMMIT;
PRAGMA user_version = 1;
