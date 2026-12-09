create table new_t (oid text, _rowid_ integer);
insert into new_t (rowid, oid, _rowid_) select oid, rowid, _rowid_ from t;
drop table t;
alter table new_t rename to t;
-- t.rowid is renamed oid, keeping its rows. If they are two columns, drop the one and add the other instead.
-- the rebuild above fills oid from rowid: to keep them two columns, copy null into oid there instead
