-- A column takes its table's CHECKs on that column alone and its own domain's: a CHECK of another
-- table on the same attribute number and a domain no column of the table is declared as never reach
-- it. The CHECKs of the domain under the column's own hold too, but only the column's own domain's
-- are read, so `d` takes none.
create domain mood as text check (value in ('ok', 'sad'));
create domain shade as text check (value in ('red', 'blue'));
create domain dim_shade as shade check (value <> 'red');
create domain unused as text check (value in ('never'));
create schema other;
create domain other.size as text check (value in ('s', 'm'));
create table neighbour (id int primary key, status text check (status in ('x', 'y')), m shade, z text check (z in ('n')));
create table accounts (id int primary key, status text check (status in ('active', 'banned')), m mood, s other.size, d dim_shade, plain text);
insert into neighbour values (1, 'x', 'red', 'n');
-- A column dropped before the CHECKed one: the attribute numbers after it are not positions.
create table moved (id int primary key, gone text check (gone in ('g')), kept text);
alter table moved drop column gone;
alter table moved add column code text check (code in ('a', 'b'));
insert into moved values (1, 'k', 'a');
-- A child holds a copy of each CHECK its parent passes down; a NO INHERIT one says nothing of a
-- parent a scan reads with its children, and holds on a table that has none.
create table parent (id int primary key, kind text check (kind in ('p', 'q')), tag text, constraint only_here check (tag in ('t')) no inherit);
create table child (extra text check (extra in ('e'))) inherits (parent);
create table lonely (id int primary key, tag text, constraint only_here check (tag in ('t')) no inherit);
insert into parent values (1, 'p', 't');
insert into child values (2, 'q', 'zzz', 'e');
insert into lonely values (1, 't');
