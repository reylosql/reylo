create table new_notes (rowid integer, body text, check (body <> ''));
insert into new_notes (_rowid_, rowid, body) select _rowid_, lookup, body from notes;
drop table notes;
alter table new_notes rename to notes;
-- notes.lookup is renamed rowid, keeping its rows. If they are two columns, drop the one and add the other instead.
-- the rebuild above fills rowid from lookup: to keep them two columns, copy null into rowid there instead
insert into notes_fts (notes_fts) values ('rebuild');
