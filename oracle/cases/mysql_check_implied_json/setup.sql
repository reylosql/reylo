-- A JSON column taken as a truth value: the CHECK compares it with 0 as JSON (`0 <> j`), where a
-- WHERE's NOT may read the JSON as a number.
create table jt (id int primary key, j json not null, note varchar(10), note2 varchar(10), check (j or note is not null), check (not j or note2 is not null));
insert ignore into jt values (1, '"abc"', null, null);
insert ignore into jt values (2, 'true', null, null);
insert ignore into jt values (3, 'false', null, null);
insert ignore into jt values (4, '0', null, null);
insert ignore into jt values (5, '1', null, null);
insert ignore into jt values (6, '"0"', null, null);
insert ignore into jt values (7, '[]', null, null);
insert ignore into jt values (8, 'null', null, null);
insert ignore into jt values (9, '0.0', null, null);
insert ignore into jt values (10, '{}', null, null);
insert ignore into jt values (11, '"1"', null, null);
insert ignore into jt values (12, '[0]', null, null);
insert ignore into jt values (13, '"x"', 'a', 'b');
