-- Names a statement gives its FROM items against the tables they read: `ta` has the CHECK and `tb`
-- has none, with the same columns, and each statement swaps or reuses the names. With
-- lower_case_table_names 0, `Ta` is a third table, with no CHECK.
create table ta (id int primary key, kind varchar(10) not null, name varchar(10), check (kind <> 'service' or name is not null));
create table tb (id int primary key, kind varchar(10) not null, name varchar(10));
create table Ta (id int primary key, kind varchar(10) not null, name varchar(10));
insert into ta values (1, 'service', 'n'), (2, 'user', null);
insert into tb values (1, 'service', null), (2, 'service', null);
insert into Ta values (1, 'service', null), (2, 'service', null);
