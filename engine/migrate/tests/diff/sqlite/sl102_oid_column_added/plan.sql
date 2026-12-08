create table new_events (body text, oid integer);
insert into new_events (rowid, body) select rowid, body from events;
drop table events;
alter table new_events rename to events;
