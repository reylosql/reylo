-- loses data: tags._rowid_
create table new_tags (name text);
insert into new_tags (rowid, name) select rowid, name from tags;
drop table tags;
alter table new_tags rename to tags;
