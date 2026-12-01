-- A column that may hold NULL by its declaration may still refuse it through a CHECK. Until
-- 2026-10-21 a bare parameter written whole to such a column was typed nullable, and SQLite refused
-- the NULL ("CHECK constraint failed"). A bare parameter written whole takes the column's
-- nullability, read from its NOT NULL and its CHECKs, so each one here is a value but `note`'s; one
-- cast to `nullable(…)` may be null. The oracle fails a case whose NULL the database refuses.
create table accounts (id integer primary key, email text check (email is not null), nickname text check (nickname is not null), note text);
insert into accounts values (1, 'ada@example.com', 'ada', null);
-- A NOT NULL generated column refuses NULL in what it computes, so a column its expression is NULL
-- for wherever that column is NULL refuses it too, through the generated columns it reads in turn:
-- `nu` through `g`'s `nu + 1`, `ns` through `j`'s concatenation, `nw` through `k` into `kk`. `h`
-- reads `nv` through `coalesce`, which a NULL passes, so `nv` may be NULL.
create table measures (id integer primary key, nn integer not null, nu integer, g integer generated always as (nu + 1) stored not null, nv integer, h integer generated always as (coalesce(nv, 0)) virtual not null, ns text, j text generated always as ('x' || ns) virtual not null, nw integer, k integer generated always as (nw * 2) virtual, kk integer generated always as (k + 1) virtual not null);
