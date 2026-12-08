create table new_items (id integer primary key, legacy_id text not null, name text);
insert into new_items (id, legacy_id, name) select id, rowid, name from items;
drop table items;
alter table new_items rename to items;
-- items.rowid is renamed legacy_id, keeping its rows. If they are two columns, drop the one and add the other instead.
-- the rebuild above fills legacy_id from rowid: to keep them two columns, copy null into legacy_id there instead
