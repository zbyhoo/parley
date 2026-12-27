PRAGMA foreign_keys=OFF;
BEGIN TRANSACTION;
CREATE TABLE jobs(
            id TEXT PRIMARY KEY,team TEXT NOT NULL,status TEXT NOT NULL,updated INTEGER NOT NULL,
            project TEXT,task TEXT,request TEXT,spec TEXT,result TEXT,
            launch TEXT,turn TEXT,closed INTEGER DEFAULT 0,
            UNIQUE(project,task,request), UNIQUE(launch,turn));
INSERT INTO jobs VALUES('529b8aeda355','529b8aeda355','done',1798391385793,'demo','scan','fixture-key','["/fixture",{"agents":[{"backend":"codex","effort":"medium","model":"fixture-model","name":"reader","task":"fixture service task"}],"mcp":"none"}]','[{"agent":"reader","answer":"fixture answer","effort":"medium","model":"fixture-model","turn_usage":{"cached":10,"input":100,"output":22,"total":122},"usage":{"cached":10,"input":100,"output":22,"total":122}}]',NULL,NULL,0);
CREATE TABLE events(
            seq INTEGER PRIMARY KEY AUTOINCREMENT,id TEXT NOT NULL,team TEXT NOT NULL,
            status TEXT NOT NULL,ms INTEGER NOT NULL);
INSERT INTO events VALUES(1,'529b8aeda355','529b8aeda355','queued',1798391385172);
INSERT INTO events VALUES(2,'529b8aeda355','529b8aeda355','launching',1798391385674);
INSERT INTO events VALUES(3,'529b8aeda355','529b8aeda355','running',1798391385678);
INSERT INTO events VALUES(4,'529b8aeda355','529b8aeda355','done',1798391385793);
CREATE TABLE launches(
            token TEXT PRIMARY KEY,team TEXT,host TEXT,native TEXT,cwd TEXT,
            workers TEXT DEFAULT 'unknown');
CREATE TABLE consultations(
            id TEXT NOT NULL, server TEXT NOT NULL, state TEXT NOT NULL, PRIMARY KEY(id,server));
DELETE FROM sqlite_sequence;
INSERT INTO sqlite_sequence VALUES('events',4);
CREATE INDEX pending ON jobs(status);
CREATE INDEX by_session ON jobs(team);
CREATE INDEX by_task ON events(id,seq);
CREATE INDEX by_team ON events(team,seq);
COMMIT;
PRAGMA user_version=1;
