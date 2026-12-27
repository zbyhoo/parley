PRAGMA foreign_keys=OFF;
BEGIN TRANSACTION;
CREATE TABLE jobs(
            id TEXT PRIMARY KEY,team TEXT NOT NULL,status TEXT NOT NULL,updated INTEGER NOT NULL,
            project TEXT,task TEXT,request TEXT,spec TEXT,result TEXT,
            launch TEXT,turn TEXT,closed INTEGER DEFAULT 0,
            UNIQUE(project,task,request), UNIQUE(launch,turn));
INSERT INTO jobs VALUES('9bbcbb98086f','9bbcbb98086f','done',1798391384761,'demo','scan','fixture-key','["/fixture",{"agents":[{"backend":"codex","model":"fixture-model","name":"reader","task":"fixture service task"}],"mcp":"none"}]','[{"agent":"reader","answer":"fixture answer"}]',NULL,NULL,0);
CREATE TABLE events(
            seq INTEGER PRIMARY KEY AUTOINCREMENT,id TEXT NOT NULL,team TEXT NOT NULL,
            status TEXT NOT NULL,ms INTEGER NOT NULL);
INSERT INTO events VALUES(1,'9bbcbb98086f','9bbcbb98086f','queued',1798391384138);
INSERT INTO events VALUES(2,'9bbcbb98086f','9bbcbb98086f','launching',1798391384640);
INSERT INTO events VALUES(3,'9bbcbb98086f','9bbcbb98086f','running',1798391384645);
INSERT INTO events VALUES(4,'9bbcbb98086f','9bbcbb98086f','done',1798391384761);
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
