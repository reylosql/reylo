-- One of two objects that differ in the constant that names them, each with JSON the statement did not
-- build, from a column that may be NULL in the one and not in the other: that JSON may be null in both,
-- so they are one object.
create table event (id integer primary key, kind text not null, payload text not null check (json_valid(payload)), extra text check (json_valid(extra)), qty integer not null);
insert into event values (1, 'a', '{"x": 1}', null, 1), (2, 'b', 'null', '[1]', 2), (3, 'a', 'null', 'null', 3), (4, 'c', '2', null, 4);
