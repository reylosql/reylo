-- One of two objects that differ in the constant that names them, each with JSON the statement did not
-- build, from a column that may be NULL in the one and not in the other: that JSON may be null in both,
-- so they are one object.
create table event (id int primary key, kind varchar(20) not null, payload json not null, extra json, qty int not null);
insert into event values (1, 'a', '{"x": 1}', null, 1), (2, 'b', 'null', '[1]', 2), (3, 'a', 'null', 'null', 3), (4, 'c', '2', null, 4);
