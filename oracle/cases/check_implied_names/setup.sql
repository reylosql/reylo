-- Names a statement gives its FROM items against the tables they read: `ta` has the CHECK and `tb`
-- has none, with the same columns, and each statement swaps or reuses the names; columns `Kind`
-- and `kind` are two columns; an alias's column list renames.
create table ta (id int primary key, kind text not null, name text, constraint ta_name check (kind <> 'service' or name is not null));
create table tb (id int primary key, kind text not null, name text);
insert into ta values (1, 'service', 'n'), (2, 'user', null);
insert into tb values (1, 'service', null), (2, 'service', null);
create table qc (id int primary key, "Kind" text not null, kind text not null, "Name" text, name text, constraint qc_name check (kind <> 'service' or name is not null));
insert into qc values (1, 'service', 'user', null, null), (2, 'user', 'service', null, 'n');
create table tr (id int primary key, kind text not null, name text, other text, constraint tr_name check (kind <> 'service' or name is not null));
insert into tr values (1, 'service', 'n', null);
create table bs (id int primary key, kind text not null, name text, constraint bs_name check (kind <> 'a\b' or name is not null));
insert into bs values (1, 'a\b', 'n'), (2, 'other', null);
