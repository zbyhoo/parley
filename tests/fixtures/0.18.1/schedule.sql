PRAGMA foreign_keys=OFF;
BEGIN TRANSACTION;
CREATE TABLE jobs(id TEXT PRIMARY KEY,period INTEGER,due INTEGER,spec TEXT,result TEXT);
INSERT INTO jobs VALUES('325953aaa671',300000,1798391683813,'{"backend":"codex","model":"fixture-model","name":"cron-325953aaa671","task":"fixture scheduled task"}',NULL);
COMMIT;
PRAGMA user_version=0;
