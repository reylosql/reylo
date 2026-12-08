create table reylo_aside_notes as select _rowid_ as _rowid_, lookup as rowid, body from notes;
drop table notes;
create table notes (rowid integer, body text check ("notes".body <> ''));
insert into notes (_rowid_, rowid, body) select _rowid_, rowid, body from reylo_aside_notes;
drop table reylo_aside_notes;
-- notes.lookup is renamed rowid, keeping its rows. If they are two columns, drop the one and add the other instead.
-- the rebuild above fills rowid from lookup: to keep them two columns, copy null into rowid there instead
