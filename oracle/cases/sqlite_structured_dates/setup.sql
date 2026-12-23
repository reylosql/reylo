-- A structured parameter's date, time or UUID member is read as text, as a parameter cast to one
-- is: SQLite's CAST to a date reads '2026-10-12' as 2026, and to a uuid '019a…' as 19.
create table events (id integer primary key, at timestamptz not null, day date not null, uid uuid not null);
insert into events values (1, '2026-10-12T10:00:00Z', '2026-10-12', '019a0b1c-2d3e-7f40-8a9b-acbdcedfe0f1');
