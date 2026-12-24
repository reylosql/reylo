-- A system catalog's row type is a composite of an oid below FirstNormalObjectId: `IS NULL` of it
-- is true of a row of NULL fields, which is a value all the same.
create table sc (id int primary key, c pg_am, x text, constraint sc_x check (c is null or x is not null));
insert into sc values (1, '(,,,)', null), (2, null, null);
create domain dam as pg_am;
create table sd (id int primary key, c dam, x text, constraint sd_x check (c is null or x is not null));
insert into sd values (1, '(,,,)', null);
-- A view's row type, from information_schema, is one too.
create table si (id int primary key, c information_schema.sql_sizing, x text, constraint si_x check (c is null or x is not null));
insert into si values (1, '(,,,)', null);
