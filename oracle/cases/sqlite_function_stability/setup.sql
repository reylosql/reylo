-- A call is one value wherever SQLite computes it only where its function is marked constant and is
-- not one of the clock's: SQLite reads the time again at each step, so a date or time function may
-- give each row another value, constant arguments or not. A one-row lookup joined to every event
-- keeps one row under DISTINCT only where the column's value is one, and a key equated to a call of
-- such a function is one value, a BLOB key read from hex text included. A clock in the WHERE of a
-- lookup by key, or in a column beside the one read, leaves the row it finds as it is. A grouped or
-- limited lookup, or one that holds an outer join, may find another row as the clock moves.
create table settings (id integer primary key, shift text, stamp text, banner text);
create table events (id integer primary key, note text);
create table bytes (id blob primary key not null) without rowid;
create table words (id text primary key not null) without rowid;
create view aged as select id, shift, julianday('now') - julianday(stamp) as age from settings;
create virtual table docs using fts5(body);
insert into settings values (1, '+1 minute', 'now', '74657874'), (2, '+2 minutes', '2020-04-02', '4E616D65'), (3, null, null, null);
with recursive c(n) as (select 1 union all select n + 1 from c where n < 40) insert into events select n, 'row ' || n from c;
insert into bytes values (X'74657874'), (X'4E616D65');
insert into words values ('now'), ('ok'), ('text'), ('Name');
insert into docs (rowid, body) values (1, 'red cat'), (2, 'blue cat');
