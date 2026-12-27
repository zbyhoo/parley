PRAGMA foreign_keys=OFF;
BEGIN TRANSACTION;
CREATE TABLE mail(id INTEGER PRIMARY KEY AUTOINCREMENT, dst TEXT, created INTEGER, data TEXT);
INSERT INTO mail VALUES(1,'compatteam',1798391384972,'{"from":"fixturepeer","message":"fixture note","ts_ms":1798391384972}');
DELETE FROM sqlite_sequence;
INSERT INTO sqlite_sequence VALUES('mail',1);
COMMIT;
PRAGMA user_version=0;
