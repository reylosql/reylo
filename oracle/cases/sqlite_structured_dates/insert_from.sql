insert into events (at, day, uid) select r.at, r.day, r.uid from :rows::rows(at timestamptz not null, day date not null, uid uuid not null) as r
