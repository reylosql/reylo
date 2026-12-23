-- JSON each value of a CASE or a coalesce builds: one of their shapes, as the branch taken or the
-- first value that is not NULL builds it, NULL as SQL's NULL where that may be NULL. A value of JSON
-- the statement did not build, JSON's null among it, leaves the whole one value.
create table item (id int primary key, tag text not null, note text, cost numeric(30,12) not null, qty bigint, ok boolean, raw jsonb);
create table extra (id int primary key, item_id int references item (id), label text not null, size int);
