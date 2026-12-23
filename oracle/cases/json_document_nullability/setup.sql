-- Whether a JSON document a statement builds may be SQL NULL, where the statement's own analysis and
-- the document's shape are both read: each must hold wherever the other is looser.
create table m (id int primary key, x int not null, flag boolean not null, y int);
