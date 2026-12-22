-- A string written to a varchar(n) loses the spaces past n: 'ser   ' is stored as 'ser', which
-- the CHECK's `(kind)::text <> 'ser   '::text` lets through with name NULL.
create table vt (id int primary key, kind varchar(3) not null, name text, constraint vt_name check (kind <> 'ser   ' or name is not null));
insert into vt values (1, 'abc', 'n'), (3, 'zzz', null);
insert into vt (id, kind, name) values (2, 'ser   ', null);
