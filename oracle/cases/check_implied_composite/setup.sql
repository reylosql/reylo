-- A composite is IS NULL where every field is NULL, though the value itself is not NULL: `'(,)'`
-- passes `c IS NULL` and a strict test of `c` (`c = '(,)'`), and a literal written to `c`.
create type pt as (a int, b int);
create table cmp (id int primary key, c pt, x text, constraint cmp_x check (c is null or x is not null));
insert into cmp values (1, '(,)', null), (2, '(1,2)', 'y'), (3, null, null), (4, '(1,)', 'z');
create domain dpt as pt;
create table cmpd (id int primary key, c dpt, x text, check (c is null or x is not null));
insert into cmpd values (1, '(,)', null), (2, '(3,4)', 'w');
create table cmp2 (id int primary key, kind text not null, c pt, x text, check (kind <> 'k' or c is null or x is not null));
insert into cmp2 values (1, 'k', '(,)', null), (2, 'k', null, null), (3, 'k', '(1,1)', 'v');
