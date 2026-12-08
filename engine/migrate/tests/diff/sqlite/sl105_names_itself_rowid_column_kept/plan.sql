create table reylo_aside_notes as select _rowid_ as _rowid_, rowid, body from notes;
drop table notes;
create table notes (rowid integer, body text check ("notes".body <> '' and length("notes".body) < 100));
insert into notes (_rowid_, rowid, body) select _rowid_, rowid, body from reylo_aside_notes;
drop table reylo_aside_notes;
