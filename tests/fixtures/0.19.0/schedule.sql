PRAGMA foreign_keys=OFF;
BEGIN TRANSACTION;
CREATE TABLE jobs(id TEXT PRIMARY KEY,period INTEGER,due INTEGER,spec TEXT,result TEXT);
INSERT INTO jobs VALUES('ce7cc47a2559',300000,1798391684828,'{"backend":"codex","effort":"medium","model":"fixture-model","name":"cron-ce7cc47a2559","task":"fixture scheduled task"}',NULL);
COMMIT;
PRAGMA user_version=0;
