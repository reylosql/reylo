drop index notes_k;
create table new_notes (id integer primary key, ext_id integer, body text);
create table new_refs (id integer primary key, n integer references new_notes (ext_id));
create unique index new_notes_k on new_notes (ext_id);
insert into new_notes (id, ext_id, body) select id, rowid, body from notes;
insert into new_refs (id, n) select id, n from refs;
drop table refs;
drop table notes;
alter table new_notes rename to notes;
alter table new_refs rename to refs;
drop index new_notes_k;
-- notes.rowid is renamed ext_id, keeping its rows. If they are two columns, drop the one and add the other instead.
-- the rebuild above fills ext_id from rowid: to keep them two columns, copy null into ext_id there instead
create unique index notes_k on notes (ext_id);
